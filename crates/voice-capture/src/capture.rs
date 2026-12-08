use std::{
    collections::HashMap,
    fs::{self, File},
    io::{self, BufWriter, Write},
    path::PathBuf,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use async_trait::async_trait;
use pcm_track::{BLOCK_ALIGN, CHANNELS, SAMPLE_RATE, Track, pcm_name};
use songbird::{
    Event, EventContext, EventHandler,
    constants::SILENT_FRAME,
    events::context_data::VoiceTick,
    id::{ChannelId, GuildId},
    packet::{
        Packet, PacketSize,
        rtp::{RtpExtensionPacket, RtpPacket},
    },
};
use tokio::sync::mpsc;

use crate::{CaptureEvent, People, heal::Speech};

const TURN_SILENCE: Duration = Duration::from_secs(1);
const DRIVER_RECONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const FRAME_SAMPLES: usize = SAMPLE_RATE as usize / 50 * CHANNELS as usize;

#[derive(Clone)]
pub(crate) struct Receiver {
    state: Arc<Mutex<State>>,
    generation: u64,
    guild: GuildId,
    channel: ChannelId,
    people: People,
    events: mpsc::UnboundedSender<CaptureEvent>,
}

#[derive(Default)]
struct State {
    generation: u64,
    closed: bool,
    reconnect_deadline: Option<Instant>,
    sources: HashMap<u32, Source>,
    audio: Option<Audio>,
}

struct Source {
    user_id: u64,
    speech: Speech,
}

impl Receiver {
    pub(crate) fn new(
        guild: GuildId,
        channel: ChannelId,
        people: People,
        events: mpsc::UnboundedSender<CaptureEvent>,
    ) -> Self {
        Self {
            state: Arc::default(),
            generation: 0,
            guild,
            channel,
            people,
            events,
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn active_state(&self) -> Option<MutexGuard<'_, State>> {
        let state = self.state();
        (!state.closed && self.generation == state.generation).then_some(state)
    }

    pub(crate) fn start(&self, meeting_id: i64, dir: PathBuf) -> io::Result<()> {
        let mut state = self.state();
        if state.closed {
            return Err(io::Error::new(
                io::ErrorKind::NotConnected,
                "voice capture stopped",
            ));
        }
        if state.audio.is_some() {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "voice capture already started",
            ));
        }
        fs::create_dir_all(&dir)?;
        state.audio = Some(Audio {
            meeting_id,
            dir,
            active: Vec::new(),
            finished: Vec::new(),
        });
        Ok(())
    }

    pub(crate) fn close(&self) {
        let mut state = self.state();
        state.closed = true;
        if let Some(audio) = &mut state.audio {
            audio.finish_all();
        }
    }

    pub(crate) fn finish(&self) -> Vec<Track> {
        self.close();
        self.state()
            .audio
            .take()
            .map_or_else(Vec::new, |audio| audio.finished)
    }

    pub(crate) fn reattach(&self) -> Self {
        let mut state = self.state();
        // Late events from the old call must never reach the new turns.
        state.generation += 1;
        state.reconnect_deadline = None;
        state.sources.clear();
        if let Some(audio) = &mut state.audio {
            audio.finish_all();
        }
        Self {
            generation: state.generation,
            ..self.clone()
        }
    }

    pub(crate) fn reconnect_deadline(&self) -> Option<Instant> {
        self.state().reconnect_deadline
    }

    pub(crate) fn driver_lost(&self, now: Instant) -> bool {
        self.state().driver_lost(now)
    }

    pub(crate) fn stalled_speaker(&self, now: Instant) -> Option<(i64, u64)> {
        let mut state = self.state();
        if state.closed {
            return None;
        }
        let audio = state.audio.as_mut()?;
        audio.expire(now);
        let meeting_id = audio.meeting_id;
        if state.reconnect_deadline.is_some() {
            return None;
        }
        state
            .sources
            .values()
            .find(|source| {
                source.speech.stalled(now) && self.display_name(source.user_id).is_some()
            })
            .map(|source| (meeting_id, source.user_id))
    }

    fn display_name(&self, user_id: u64) -> Option<String> {
        (self.people)(self.guild, self.channel, user_id)
    }

    fn tick(&self, state: &mut State, tick: &VoiceTick, now: Instant) {
        if let Some(audio) = &mut state.audio {
            audio.expire(now);
        }
        for (ssrc, data) in &tick.speaking {
            let samples = data
                .decoded_voice
                .as_deref()
                .filter(|samples| !samples.is_empty());
            let silent = data.packet.as_ref().is_some_and(|packet| {
                is_silence(&packet.rtp(), packet.payload_offset, packet.payload_end_pad)
            });
            self.frame(
                state,
                *ssrc,
                Frame {
                    samples,
                    has_packet: data.packet.is_some(),
                    silent,
                    now,
                    wall_time: SystemTime::now(),
                },
            );
        }
    }

    fn frame(&self, state: &mut State, ssrc: u32, frame: Frame<'_>) {
        let Some(source) = state.sources.get_mut(&ssrc) else {
            return;
        };
        // Concealment samples without a real packet are not evidence of receive health.
        if frame.has_packet && frame.samples.is_some() {
            source.speech.received_audio(frame.now);
        }
        if let Some(audio) = &mut state.audio {
            audio.frame(self, source.user_id, frame);
        }
    }
}

impl State {
    fn driver_disconnected(&mut self, now: Instant) {
        self.reconnect_deadline
            .get_or_insert(now + DRIVER_RECONNECT_TIMEOUT);
        for source in self.sources.values_mut() {
            source.speech.report(false, now);
        }
    }

    fn driver_connected(&mut self, now: Instant) {
        if !self.driver_lost(now) {
            self.reconnect_deadline = None;
        }
    }

    fn driver_lost(&self, now: Instant) -> bool {
        self.reconnect_deadline
            .is_some_and(|deadline| now >= deadline)
    }

    fn speaking(&mut self, ssrc: u32, user_id: Option<u64>, speaking: bool, now: Instant) {
        if let Some(user_id) = user_id.filter(|id| *id != 0)
            && self
                .sources
                .get(&ssrc)
                .is_none_or(|source| source.user_id != user_id)
        {
            let previous_ssrc = self
                .sources
                .iter()
                .find_map(|(&key, source)| (source.user_id == user_id).then_some(key));
            let speech = previous_ssrc
                .and_then(|key| self.sources.remove(&key))
                .map_or_else(Speech::default, |source| source.speech);
            self.sources.insert(ssrc, Source { user_id, speech });
        }
        let source = self.sources.get_mut(&ssrc);
        tracing::debug!(
            ssrc,
            user_id = ?source.as_ref().map(|source| source.user_id),
            speaking,
            ms_since_last_decoded_audio = ?source.as_ref()
                .and_then(|source| source.speech.time_since_decoded_audio(now))
                .map(|age| age.as_millis()),
            "voice speaking update"
        );
        if let Some(source) = source {
            source.speech.report(speaking, now);
        }
    }
}

#[async_trait]
impl EventHandler for Receiver {
    async fn act(&self, event: &EventContext<'_>) -> Option<Event> {
        let mut state = self.active_state()?;
        let now = Instant::now();
        match event {
            EventContext::SpeakingStateUpdate(update) => state.speaking(
                update.ssrc,
                update.user_id.map(|id| id.0),
                !update.speaking.is_empty(),
                now,
            ),
            EventContext::VoiceTick(tick) => self.tick(&mut state, tick, now),
            EventContext::ClientDisconnect(left) => {
                state
                    .sources
                    .retain(|_, source| source.user_id != left.user_id.0);
            }
            EventContext::DriverDisconnect(_) => state.driver_disconnected(now),
            EventContext::DriverReconnect(_) | EventContext::DriverConnect(_) => {
                state.driver_connected(now)
            }
            _ => {}
        }
        None
    }
}

#[cfg(test)]
#[path = "capture_tests.rs"]
mod tests;

fn is_silence(rtp: &RtpPacket<'_>, start: usize, end: usize) -> bool {
    // VoiceTick supplies a payload end index in Songbird 0.6.1.
    let Some(payload) = rtp.payload().get(start..end) else {
        return false;
    };
    let offset = if rtp.get_extension() != 0 {
        let Some(extension) = RtpExtensionPacket::new(payload) else {
            return false;
        };
        extension.packet_size()
    } else {
        0
    };
    payload.get(offset..) == Some(SILENT_FRAME.as_slice())
}

struct Frame<'a> {
    samples: Option<&'a [i16]>,
    has_packet: bool,
    silent: bool,
    now: Instant,
    wall_time: SystemTime,
}

struct Audio {
    meeting_id: i64,
    dir: PathBuf,
    // Open turns finish in insertion order when a single tick or finalize ends several.
    active: Vec<Turn>,
    finished: Vec<Track>,
}

impl Audio {
    fn frame(&mut self, receiver: &Receiver, user_id: u64, frame: Frame<'_>) {
        let index = self
            .active
            .iter()
            .position(|turn| turn.track.user_id == user_id);
        let samples = match (frame.has_packet, frame.samples) {
            (true, Some(samples)) => samples,
            (has_packet, samples) => {
                if let Some(turn) = index.map(|index| &mut self.active[index]) {
                    turn.packet_without_audio += u64::from(has_packet);
                    turn.audio_without_packet += u64::from(samples.is_some());
                }
                return;
            }
        };
        let index = match index {
            Some(index) => index,
            None if frame.silent => return,
            None => {
                let Some(display_name) = receiver.display_name(user_id) else {
                    return;
                };
                match self.begin(user_id, display_name, &frame) {
                    Ok(turn) => {
                        let _ = receiver.events.send(CaptureEvent::TrackStarted {
                            user_id,
                            display_name: turn.track.display_name.clone(),
                            start_ms: turn.track.start_ms,
                        });
                        self.active.push(turn);
                        self.active.len() - 1
                    }
                    Err(error) => {
                        tracing::warn!(meeting_id = self.meeting_id, user_id, %error, "turn start failed");
                        return;
                    }
                }
            }
        };
        let turn = &mut self.active[index];
        if !frame.silent {
            turn.last_voice = frame.now;
        }
        if let Err(error) = turn.write(samples) {
            tracing::warn!(meeting_id = self.meeting_id, user_id, %error, "turn write failed");
            let turn = self.active.remove(index);
            self.finished.push(turn.finish(self.meeting_id));
        } else {
            turn.frames_written += 1;
            turn.silent_frames += u64::from(frame.silent);
        }
    }

    fn begin(&self, user_id: u64, display_name: String, frame: &Frame<'_>) -> io::Result<Turn> {
        let elapsed = frame
            .wall_time
            .duration_since(UNIX_EPOCH)
            .map_err(io::Error::other)?;
        let start_ms = u64::try_from(elapsed.as_millis()).map_err(io::Error::other)?;
        let pcm_path = self.dir.join(pcm_name(&user_id.to_string(), start_ms));
        let file = File::create_new(&pcm_path)?;
        tracing::info!(
            meeting_id = self.meeting_id,
            user_id,
            start_ms,
            "turn start"
        );
        Ok(Turn {
            track: Track {
                user_id,
                display_name,
                start_ms,
                pcm_path,
            },
            file: BufWriter::new(file),
            last_voice: frame.now,
            frames_written: 0,
            silent_frames: 0,
            packet_without_audio: 0,
            audio_without_packet: 0,
        })
    }

    fn expire(&mut self, now: Instant) {
        self.finished.extend(
            self.active
                .extract_if(.., |turn| now - turn.last_voice >= TURN_SILENCE)
                .map(|turn| turn.finish(self.meeting_id)),
        );
    }

    fn finish_all(&mut self) {
        self.finished.extend(
            self.active
                .drain(..)
                .map(|turn| turn.finish(self.meeting_id)),
        );
    }
}

struct Turn {
    track: Track,
    file: BufWriter<File>,
    last_voice: Instant,
    frames_written: u64,
    silent_frames: u64,
    packet_without_audio: u64,
    audio_without_packet: u64,
}

impl Turn {
    fn write(&mut self, samples: &[i16]) -> io::Result<()> {
        let mut bytes = [0; FRAME_SAMPLES * BLOCK_ALIGN as usize];
        for frame in samples.chunks(FRAME_SAMPLES) {
            let (pairs, _) = bytes.as_chunks_mut::<2>();
            for (out, sample) in pairs.iter_mut().zip(frame) {
                *out = sample.to_le_bytes();
            }
            self.file
                .write_all(&bytes[..frame.len() * BLOCK_ALIGN as usize])?;
        }
        Ok(())
    }

    fn finish(mut self, meeting_id: i64) -> Track {
        let Track {
            user_id, start_ms, ..
        } = self.track;
        if let Err(error) = self.file.flush() {
            tracing::warn!(meeting_id, user_id, start_ms, %error, "turn flush failed");
        }
        tracing::info!(
            meeting_id,
            user_id,
            start_ms,
            frames_written = self.frames_written,
            silent_frames = self.silent_frames,
            packet_without_audio = self.packet_without_audio,
            audio_without_packet = self.audio_without_packet,
            "turn end"
        );
        self.track
    }
}

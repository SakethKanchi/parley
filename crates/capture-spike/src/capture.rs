use std::{
    collections::{HashMap, HashSet, hash_map::Entry},
    fs::{self, File},
    io::{BufWriter, Write},
    path::PathBuf,
    sync::{Arc, Mutex, PoisonError},
    time::{Instant, SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result};
use serenity::{
    all::{ChannelId, Guild, GuildId, Member, UserId},
    async_trait,
    cache::Cache,
};
use songbird::{
    Event, EventContext, EventHandler,
    constants::SILENT_FRAME,
    events::context_data::{RtpData, VoiceTick},
    packet::{Packet, PacketSize, rtp::RtpExtensionPacket},
};

use crate::{
    db::Db,
    heal::Speech,
    pcm::{Pcm16k, pcm_name, turn_ended},
};

pub fn counts_as_person(bot: bool, user: UserId, speaker_bots: &HashSet<UserId>) -> bool {
    !bot || speaker_bots.contains(&user)
}

pub fn person<'a>(
    guild: &'a Guild,
    user: UserId,
    channel: ChannelId,
    speaker_bots: &HashSet<UserId>,
) -> Option<&'a Member> {
    let state = guild.voice_states.get(&user)?;
    if state.channel_id != Some(channel) {
        return None;
    }
    let member = guild.members.get(&user).or(state.member.as_ref())?;
    counts_as_person(member.user.bot, user, speaker_bots).then_some(member)
}

#[derive(Clone)]
pub struct Receiver {
    inner: Arc<Mutex<ReceiveState>>,
    db: Arc<Db>,
    cache: Arc<Cache>,
    guild: GuildId,
    channel: ChannelId,
    speaker_bots: Arc<HashSet<UserId>>,
}

#[derive(Default)]
struct ReceiveState {
    sources: HashMap<u32, Source>,
    audio: Option<Audio>,
}

struct Source {
    user: UserId,
    speech: Speech,
}

impl Receiver {
    pub fn new(
        db: Arc<Db>,
        cache: Arc<Cache>,
        guild: GuildId,
        channel: ChannelId,
        speaker_bots: Arc<HashSet<UserId>>,
    ) -> Self {
        Self {
            inner: Arc::default(),
            db,
            cache,
            guild,
            channel,
            speaker_bots,
        }
    }

    pub fn start(&self, id: i64, dir: PathBuf) -> Result<()> {
        fs::create_dir_all(&dir).with_context(|| format!("create {}", dir.display()))?;
        self.inner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .audio = Some(Audio {
            id,
            dir,
            turns: HashMap::new(),
        });
        Ok(())
    }

    pub fn stop(&self) {
        let audio = self
            .inner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .audio
            .take();
        if let Some(mut audio) = audio {
            for (user, turn) in audio.turns.drain() {
                turn.finish(audio.id, user);
            }
        }
    }

    pub fn stalled_speaker(&self, now: Instant) -> Option<UserId> {
        let mut state = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(audio) = &mut state.audio {
            audio.turns.retain(|&user, turn| {
                if turn_ended(turn.last_voice, now) {
                    turn.flush(audio.id, user);
                    false
                } else {
                    true
                }
            });
        }
        state
            .sources
            .values()
            .find(|source| source.speech.stalled(now) && self.display_name(source.user).is_some())
            .map(|source| source.user)
    }

    fn display_name(&self, user: UserId) -> Option<String> {
        let guild = self.cache.guild(self.guild)?;
        person(&guild, user, self.channel, &self.speaker_bots).map(|m| m.display_name().to_owned())
    }

    fn tick(&self, state: &mut ReceiveState, tick: &VoiceTick, now: Instant) {
        for (ssrc, data) in &tick.speaking {
            // Concealment samples without a real packet are not evidence of receive health.
            let (Some(source), Some(packet), Some(samples)) = (
                state.sources.get_mut(ssrc),
                data.packet.as_ref(),
                data.decoded_voice
                    .as_deref()
                    .filter(|samples| !samples.is_empty()),
            ) else {
                continue;
            };
            let silent = is_silence(packet);
            source.speech.received_audio(silent, now);
            if let Some(audio) = &mut state.audio
                && let Err(error) = audio.frame(self, source.user, samples, silent, now)
            {
                tracing::warn!(meeting_id = audio.id, user_id = %source.user, %error, "capture frame failed");
            }
        }
    }
}

#[async_trait]
impl EventHandler for Receiver {
    async fn act(&self, event: &EventContext<'_>) -> Option<Event> {
        let mut state = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let now = Instant::now();
        match event {
            EventContext::SpeakingStateUpdate(update) => {
                if let Some(user) = update
                    .user_id
                    .filter(|id| id.0 != 0)
                    .map(|id| UserId::new(id.0))
                {
                    state
                        .sources
                        .retain(|&ssrc, source| ssrc == update.ssrc || source.user != user);
                    let source = state.sources.entry(update.ssrc).or_insert_with(|| Source {
                        user,
                        speech: Speech::default(),
                    });
                    if source.user != user {
                        *source = Source {
                            user,
                            speech: Speech::default(),
                        };
                    }
                }
                if let Some(source) = state.sources.get_mut(&update.ssrc) {
                    source.speech.report(!update.speaking.is_empty(), now);
                }
            }
            EventContext::VoiceTick(tick) => self.tick(&mut state, tick, now),
            EventContext::ClientDisconnect(left) => {
                state
                    .sources
                    .retain(|_, source| source.user.get() != left.user_id.0);
            }
            _ => {}
        }
        None
    }
}

fn is_silence(packet: &RtpData) -> bool {
    let rtp = packet.rtp();
    // VoiceTick's end field is a payload end index in Songbird 0.6.1.
    let Some(payload) = rtp
        .payload()
        .get(packet.payload_offset..packet.payload_end_pad)
    else {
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

struct Audio {
    id: i64,
    dir: PathBuf,
    turns: HashMap<UserId, Turn>,
}

impl Audio {
    fn frame(
        &mut self,
        receiver: &Receiver,
        user: UserId,
        stereo: &[i16],
        silent: bool,
        now: Instant,
    ) -> Result<()> {
        if self
            .turns
            .get(&user)
            .is_some_and(|turn| turn_ended(turn.last_voice, now))
            && let Some(turn) = self.turns.remove(&user)
        {
            turn.finish(self.id, user);
        }
        let turn = match self.turns.entry(user) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(_) if silent => return Ok(()),
            Entry::Vacant(entry) => {
                let Some(name) = receiver.display_name(user) else {
                    return Ok(());
                };
                let start_ms = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis();
                receiver.db.add_attendee(self.id, user, &name)?;
                let file = File::create_new(self.dir.join(pcm_name(user.get(), start_ms)))?;
                tracing::info!(meeting_id = self.id, user_id = %user, start_ms, "turn start");
                entry.insert(Turn {
                    file: BufWriter::new(file),
                    pcm: Pcm16k::default(),
                    last_voice: now,
                })
            }
        };
        if !silent {
            turn.last_voice = now;
        }
        turn.file.write_all(&turn.pcm.convert(stereo))?;
        Ok(())
    }
}

struct Turn {
    file: BufWriter<File>,
    pcm: Pcm16k,
    last_voice: Instant,
}

impl Turn {
    fn finish(mut self, id: i64, user: UserId) {
        self.flush(id, user);
    }

    fn flush(&mut self, id: i64, user: UserId) {
        if let Err(error) = self.file.flush() {
            tracing::warn!(meeting_id = id, user_id = %user, %error, "turn flush failed");
        }
        tracing::info!(meeting_id = id, user_id = %user, "turn end");
    }
}

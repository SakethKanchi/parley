use std::{
    num::NonZeroU64,
    sync::atomic::{AtomicU64, Ordering},
};

use super::*;

const ALICE: u64 = 123_456_789_012_345_678;
const BOB: u64 = 223_456_789_012_345_678;
const START_MS: u64 = 1_796_688_000_123;
const FIXTURE: &[u8] =
    include_bytes!("../../../test/fixtures/capture-spike/123456789012345678_1796688000123.pcm");
static NEXT_TEST: AtomicU64 = AtomicU64::new(0);

struct TestCapture {
    receiver: Receiver,
    events: mpsc::UnboundedReceiver<CaptureEvent>,
    dir: PathBuf,
    start: Instant,
}

impl TestCapture {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!(
            "parley-voice-capture-{}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
            NEXT_TEST.fetch_add(1, Ordering::Relaxed),
        ));
        let (tx, events) = mpsc::unbounded_channel();
        let receiver = Receiver::new(
            NonZeroU64::MIN.into(),
            NonZeroU64::MIN.into(),
            Arc::new(|_, _, user_id| match user_id {
                ALICE => Some("Alice".into()),
                BOB => Some("Bob".into()),
                _ => None,
            }),
            tx,
        );
        receiver.start(1, dir.clone()).unwrap();
        Self {
            receiver,
            events,
            dir,
            start: Instant::now(),
        }
    }

    fn path(&self, user_id: u64, after_ms: u64) -> PathBuf {
        self.dir
            .join(pcm_name(&user_id.to_string(), START_MS + after_ms))
    }

    fn send(&self, user_id: u64, after_ms: u64) {
        self.frame(&self.receiver, user_id, after_ms, true, Some(&[123]), false);
    }

    fn frame(
        &self,
        receiver: &Receiver,
        user_id: u64,
        after_ms: u64,
        has_packet: bool,
        samples: Option<&[i16]>,
        silent: bool,
    ) {
        let Some(mut state) = receiver.active_state() else {
            return;
        };
        let ssrc = if user_id == ALICE { 1 } else { 2 };
        let now = self.start + Duration::from_millis(after_ms);
        state.speaking(ssrc, Some(user_id), true, now);
        if let Some(audio) = &mut state.audio {
            audio.expire(now);
        }
        receiver.frame(
            &mut state,
            ssrc,
            Frame {
                samples,
                has_packet,
                silent,
                now,
                wall_time: UNIX_EPOCH + Duration::from_millis(START_MS + after_ms),
            },
        );
    }
}

impl Drop for TestCapture {
    fn drop(&mut self) {
        self.receiver.close();
        for entry in fs::read_dir(&self.dir).unwrap().flatten() {
            let _ = fs::remove_file(entry.path());
        }
        let _ = fs::remove_dir(&self.dir);
    }
}

// Node: TrackRegistry records and lists finished tracks
#[test]
fn track_registry_records_and_lists_finished_tracks() {
    let capture = TestCapture::new();
    capture.send(ALICE, 0);
    capture.send(BOB, 500);
    capture.send(ALICE, 800);
    capture
        .receiver
        .stalled_speaker(capture.start + Duration::from_millis(1500));
    assert_eq!(
        capture.receiver.finish(),
        [
            Track {
                user_id: BOB,
                display_name: "Bob".into(),
                start_ms: START_MS + 500,
                pcm_path: capture.path(BOB, 500)
            },
            Track {
                user_id: ALICE,
                display_name: "Alice".into(),
                start_ms: START_MS,
                pcm_path: capture.path(ALICE, 0)
            },
        ],
    );
    assert_eq!(fs::read(capture.path(ALICE, 0)).unwrap(), [123, 0, 123, 0]);
    assert_eq!(fs::read(capture.path(BOB, 500)).unwrap(), [123, 0]);
}

// Node: TrackRegistry isActive prevents duplicate begin
#[test]
fn track_registry_is_active_prevents_duplicate_begin() {
    let mut capture = TestCapture::new();
    capture.send(ALICE, 0);
    capture.send(ALICE, 20);
    let tracks = capture.receiver.finish();
    assert_eq!(tracks.len(), 1);
    assert_eq!(fs::read(&tracks[0].pcm_path).unwrap(), [123, 0, 123, 0]);
    assert!(matches!(
        capture.events.try_recv(),
        Ok(CaptureEvent::TrackStarted { .. })
    ));
    assert!(capture.events.try_recv().is_err());
    assert!(!capture.path(ALICE, 20).exists());
}

// Node: stopAll detaches the speaking listener so post-stop speech is ignored
#[test]
fn stop_all_detaches_the_speaking_listener_so_post_stop_speech_is_ignored() {
    let mut capture = TestCapture::new();
    capture.receiver.close();
    capture.send(ALICE, 0);
    assert!(capture.receiver.finish().is_empty());
    assert!(capture.events.try_recv().is_err());
    assert_eq!(fs::read_dir(&capture.dir).unwrap().count(), 0);
}

// Node: onSpeaker fires for a member who first speaks (latecomer attendee capture)
#[test]
fn on_speaker_fires_for_a_member_who_first_speaks() {
    let mut capture = TestCapture::new();
    capture.send(ALICE, 0);
    assert!(capture.events.try_recv().is_ok());
    capture.send(BOB, 500);
    assert_eq!(
        capture.events.try_recv(),
        Ok(CaptureEvent::TrackStarted {
            user_id: BOB,
            display_name: "Bob".into(),
            start_ms: START_MS + 500,
        }),
    );
}

// Node: a throwing track start is swallowed and does not crash the emitter
#[test]
fn a_throwing_track_start_is_swallowed_and_does_not_crash_the_emitter() {
    let mut capture = TestCapture::new();
    let existing = capture.path(ALICE, 20);
    fs::write(&existing, b"keep").unwrap();
    capture.send(BOB, 0);
    capture.send(ALICE, 20);
    capture.send(BOB, 40);
    let tracks = capture.receiver.finish();
    assert_eq!(tracks.len(), 1);
    assert_eq!(tracks[0].user_id, BOB);
    assert_eq!(fs::read(&tracks[0].pcm_path).unwrap(), [123, 0, 123, 0]);
    assert_eq!(fs::read(existing).unwrap(), b"keep");
    assert!(matches!(
        capture.events.try_recv(),
        Ok(CaptureEvent::TrackStarted { user_id: BOB, .. })
    ));
    assert!(capture.events.try_recv().is_err());
}

// Node: Node can parse and wrap a Rust capture-spike PCM turn
#[test]
fn node_can_parse_and_wrap_a_rust_capture_spike_pcm_turn() {
    let capture = TestCapture::new();
    let samples: Vec<_> = FIXTURE
        .as_chunks::<2>()
        .0
        .iter()
        .copied()
        .map(i16::from_le_bytes)
        .collect();
    assert_eq!(samples.len(), FRAME_SAMPLES);
    capture.frame(&capture.receiver, ALICE, 0, true, Some(&samples), false);
    let tracks = capture.receiver.finish();
    assert_eq!(
        tracks[0].pcm_path.file_name().unwrap(),
        "123456789012345678_1796688000123.pcm"
    );
    assert_eq!(fs::read(&tracks[0].pcm_path).unwrap(), FIXTURE);
}

#[test]
fn splits_a_turn_at_one_second_of_silence() {
    let capture = TestCapture::new();
    capture.send(ALICE, 0);
    capture.frame(&capture.receiver, ALICE, 999, true, Some(&[0]), true);
    capture.send(ALICE, 1000);
    let tracks = capture.receiver.finish();
    assert_eq!(tracks.len(), 2);
    assert_eq!(fs::read(&tracks[0].pcm_path).unwrap(), [123, 0, 0, 0]);
    assert_eq!(tracks[1].start_ms, START_MS + 1000);
}

#[test]
fn detects_opus_silence_with_or_without_rtp_extensions() {
    let header = [0x80, 0x78, 0, 1, 0, 0, 0, 2, 0, 0, 0, 3];
    let extension = [0xbe, 0xde, 0, 1, 0x10, 0x22, 0, 0];
    for extension in [&[][..], &extension[..]] {
        let mut bytes = header.to_vec();
        if !extension.is_empty() {
            bytes[0] |= 0x10;
        }
        bytes.extend_from_slice(extension);
        bytes.extend_from_slice(&SILENT_FRAME);
        let end = bytes.len() - header.len();
        bytes.extend_from_slice(&[0; 4]);
        assert!(is_silence(&RtpPacket::new(&bytes).unwrap(), 0, end));
        assert!(!is_silence(&RtpPacket::new(&bytes).unwrap(), 0, end - 1));
        bytes[header.len() + extension.len()] = 0;
        assert!(!is_silence(&RtpPacket::new(&bytes).unwrap(), 0, end));
    }
}

#[test]
fn counts_missing_packets_and_missing_decodes_without_padding_turns() {
    let capture = TestCapture::new();
    capture.send(ALICE, 0);
    capture.frame(&capture.receiver, ALICE, 20, false, Some(&[23]), false);
    capture.frame(&capture.receiver, ALICE, 40, true, None, false);
    capture.frame(&capture.receiver, ALICE, 60, true, Some(&[0]), true);
    {
        let state = capture.receiver.state();
        let turn = &state.audio.as_ref().unwrap().active[0];
        assert_eq!((turn.frames_written, turn.silent_frames), (2, 1));
        assert_eq!(
            (turn.audio_without_packet, turn.packet_without_audio),
            (1, 1)
        );
    }
    let tracks = capture.receiver.finish();
    assert_eq!(fs::read(&tracks[0].pcm_path).unwrap(), [123, 0, 0, 0]);
}

#[test]
fn a_completed_turn_stays_clear_when_a_new_speaker_never_decodes() {
    let capture = TestCapture::new();
    let after = |ms| capture.start + Duration::from_millis(ms);
    capture.send(ALICE, 0);
    capture.send(ALICE, 20);
    capture
        .receiver
        .state()
        .speaking(3, Some(ALICE), true, after(500));
    capture.frame(&capture.receiver, BOB, 1000, false, Some(&[0]), false);

    assert_eq!(capture.receiver.stalled_speaker(after(5999)), None);
    assert_eq!(
        capture.receiver.stalled_speaker(after(6000)),
        Some((1, BOB))
    );
    let tracks = capture.receiver.finish();
    assert_eq!(tracks.len(), 1);
    assert_eq!(tracks[0].user_id, ALICE);
    assert_eq!(fs::read(&tracks[0].pcm_path).unwrap(), [123, 0, 123, 0]);
}

#[test]
fn reattaching_keeps_finished_tracks_and_ignores_old_handlers() {
    let capture = TestCapture::new();
    capture.send(ALICE, 0);
    let new_receiver = capture.receiver.reattach();
    capture.send(ALICE, 50);
    capture.frame(&new_receiver, ALICE, 100, true, Some(&[12]), false);
    let tracks = capture.receiver.finish();
    assert_eq!(tracks.len(), 2);
    assert_eq!(fs::read(&tracks[0].pcm_path).unwrap(), [123, 0]);
    assert_eq!(fs::read(&tracks[1].pcm_path).unwrap(), [12, 0]);
    assert_eq!(tracks[1].start_ms, START_MS + 100);
}

#[test]
fn driver_disconnect_waits_five_seconds_for_recovery() {
    let start = Instant::now();
    let after = |ms| start + Duration::from_millis(ms);
    let mut state = State::default();

    state.driver_disconnected(start);
    assert!(!state.driver_lost(after(4999)));
    state.driver_connected(after(4999));
    assert!(!state.driver_lost(after(5000)));

    state.driver_disconnected(after(6000));
    state.driver_disconnected(after(8000));
    assert!(!state.driver_lost(after(10999)));
    assert!(state.driver_lost(after(11000)));
    state.driver_connected(after(11001));
    assert!(state.driver_lost(after(11001)));
}

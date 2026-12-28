use std::sync::atomic::{AtomicUsize, Ordering};

use serde_json::json;

use super::*;

const NOW: &str = "2026-06-04T10:00:00Z";
const ROOM: Room = (GuildId::new(10), ChannelId::new(20));

fn new_manager(
    finalize: impl Fn(MeetingSession, Vec<Track>) -> BoxFuture<'static, Result<()>>
    + Send
    + Sync
    + 'static,
) -> (Arc<Store>, MeetingManager) {
    let store = Arc::new(Store::open(":memory:").unwrap());
    let mut mgr = MeetingManager::new(Arc::clone(&store), finalize);
    mgr.now = || NOW.into();
    (store, mgr)
}

fn fixture() -> (Arc<Store>, MeetingManager) {
    new_manager(|_, _| async { Ok(()) }.boxed())
}

fn start(mgr: &MeetingManager, room: Room, name: &str) -> i64 {
    mgr.start(
        room,
        name.into(),
        vec![(UserId::new(30), "Alice".into())],
        |_| Ok(Box::new(|| async { Vec::new() }.boxed())),
    )
    .unwrap()
}

#[test]
fn start_creates_a_meeting_row_records_attendees_tracks_active_key() {
    let (store, mgr) = fixture();
    let id = start(&mgr, ROOM, "general");
    assert_eq!(store.get_meeting(id).unwrap().unwrap().status, "recording");
    let attendees = store.list_attendees(id).unwrap();
    assert_eq!(attendees.len(), 1);
    assert_eq!(attendees[0].display_name.as_deref(), Some("Alice"));
    assert!(mgr.is_active(ROOM));
}

#[test]
fn start_is_idempotent_per_guild_channel() {
    let (store, mgr) = fixture();
    let a = start(&mgr, ROOM, "x");
    let b = mgr
        .start(ROOM, "x".into(), Vec::new(), |_| {
            panic!("duplicate capture")
        })
        .unwrap();
    assert_eq!(a, b);
    assert_eq!(store.list_recent("10", None).unwrap().len(), 1);
}

#[test]
fn two_channels_record_concurrently() {
    let (store, mgr) = fixture();
    let other_guild = (GuildId::new(11), ChannelId::new(21));
    let a = start(&mgr, ROOM, "x");
    let b = start(&mgr, other_guild, "y");
    assert_ne!(a, b);
    assert!(mgr.is_active(ROOM));
    assert!(mgr.is_active(other_guild));
    for id in [a, b] {
        assert_eq!(store.get_meeting(id).unwrap().unwrap().status, "recording");
    }
}

#[test]
fn list_active_returns_plain_session_data_without_voice_handles() {
    let (_, mgr) = fixture();
    let id = start(&mgr, ROOM, "general");
    assert_eq!(
        json!(mgr.list_active()),
        json!([{
            "meetingId": id, "guildId": "10", "channelId": "20", "channelName": "general", "startedAt": NOW,
        }])
    );
}

#[tokio::test]
async fn shutdown_flushes_the_recording_and_boot_reconcile_keeps_its_audio() {
    use std::{
        fs,
        io::{BufWriter, Write},
    };

    let audio = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/discord-bot")
        .join(format!("shutdown-{}", std::process::id()));
    let (store, mgr) = new_manager(|_, _| panic!("shutdown launched the finalizer"));
    let id = mgr
        .start(ROOM, "general".into(), Vec::new(), |id| {
            let dir = audio.join(id.to_string());
            fs::create_dir_all(&dir)?;
            let file = fs::File::create(dir.join("30_0.pcm"))?;
            let mut writer = BufWriter::new(file);
            writer.write_all(&[0, 1, 2, 3])?;
            Ok(Box::new(|| {
                async move {
                    drop(writer);
                    Vec::new()
                }
                .boxed()
            }))
        })
        .unwrap();
    let path = audio.join(id.to_string()).join("30_0.pcm");
    assert_eq!(fs::metadata(&path).unwrap().len(), 0);
    mgr.flush_for_shutdown(ROOM).await;
    assert!(!mgr.is_active(ROOM));
    assert_eq!(fs::read(&path).unwrap(), [0, 1, 2, 3]);
    assert_eq!(store.get_meeting(id).unwrap().unwrap().status, "recording");

    let result = store::reconcile::reconcile_on_boot(&store, &audio).unwrap();
    assert_eq!(result.orphan_meetings, 1);
    assert_eq!(result.swept_dirs, 0);
    assert_eq!(
        store.get_meeting(id).unwrap().unwrap().status,
        "transcription_failed"
    );
    assert!(path.is_file());
}

#[tokio::test]
async fn stop_recovers_when_the_finalizer_returns_ok_and_leaves_processing() {
    let (store, mgr) = fixture();
    let id = start(&mgr, ROOM, "x");
    let stopped = mgr.stop(ROOM, None).await.unwrap().unwrap();
    stopped.done.await.unwrap().unwrap();
    assert_eq!(stopped.meeting_id, id);
    assert!(!mgr.is_active(ROOM));
    assert!(store.get_meeting(id).unwrap().is_some());
    assert_eq!(
        store.get_meeting(id).unwrap().unwrap().status,
        "transcription_failed"
    );
}

#[tokio::test]
async fn stop_twice_finalizes_once_and_is_a_no_op_the_second_time() {
    let called = Arc::new(AtomicUsize::new(0));
    let (store, mgr) = new_manager({
        let called = Arc::clone(&called);
        move |_, _| {
            let called = Arc::clone(&called);
            async move {
                called.fetch_add(1, Ordering::Relaxed);
                Ok(())
            }
            .boxed()
        }
    });
    let id = start(&mgr, ROOM, "x");
    let first = mgr.stop(ROOM, None).await.unwrap().unwrap();
    assert!(mgr.stop(ROOM, None).await.unwrap().is_none());
    assert_eq!(first.meeting_id, id);
    first.done.await.unwrap().unwrap();
    assert_eq!(called.load(Ordering::Relaxed), 1);
    assert_eq!(
        store.get_meeting(id).unwrap().unwrap().ended_at.as_deref(),
        Some(NOW)
    );
    assert!(!mgr.is_active(ROOM));
}

#[tokio::test]
async fn stop_flushes_via_stop_all_before_harvesting_tracks_and_finalizing() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/discord-bot");
    std::fs::create_dir_all(&dir).unwrap();
    let pcm_path = dir.join(format!("30_0-{}.pcm", std::process::id()));
    let (store, mgr) = new_manager({
        let pcm_path = pcm_path.clone();
        move |_, tracks| {
            let pcm_path = pcm_path.clone();
            async move {
                assert_eq!(tracks.len(), 1);
                assert_eq!(tracks[0].pcm_path, pcm_path);
                assert_eq!(tokio::fs::read(&pcm_path).await?, [0; 640]);
                Ok(())
            }
            .boxed()
        }
    });
    let id = mgr
        .start(ROOM, "x".into(), Vec::new(), |_| {
            Ok(Box::new(move || {
                async move {
                    tokio::fs::write(&pcm_path, [0; 640]).await.unwrap();
                    vec![Track {
                        user_id: 30,
                        start_ms: 0,
                        display_name: "Alice".into(),
                        pcm_path,
                    }]
                }
                .boxed()
            }))
        })
        .unwrap();
    mgr.stop(ROOM, None)
        .await
        .unwrap()
        .unwrap()
        .done
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        store.get_meeting(id).unwrap().unwrap().status,
        "transcription_failed"
    );
}

fn deferred_manager(fail: bool) -> (Arc<Store>, MeetingManager, tokio::sync::oneshot::Sender<()>) {
    let (release, gate) = tokio::sync::oneshot::channel();
    let gate = Mutex::new(Some(gate));
    let (store, mgr) = new_manager(move |_, _| {
        let gate = gate.lock().unwrap().take().unwrap();
        async move {
            gate.await?;
            anyhow::ensure!(!fail, "pipeline boom");
            Ok(())
        }
        .boxed()
    });
    (store, mgr, release)
}

#[tokio::test]
async fn stop_resolves_fast_before_finalize_settles_list_processing_shows_the_meeting_until_then() {
    let (store, mgr, release) = deferred_manager(false);
    let id = start(&mgr, ROOM, "standup");
    let stopped = tokio::time::timeout(std::time::Duration::from_secs(1), mgr.stop(ROOM, None))
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(stopped.meeting_id, id);
    assert!(!mgr.is_active(ROOM));
    let meeting = store.get_meeting(id).unwrap().unwrap();
    assert_eq!(meeting.status, "processing");
    assert_eq!(meeting.ended_at.as_deref(), Some(NOW));
    assert_eq!(
        json!(mgr.live()),
        json!([{
            "meetingId": id, "guildId": "10", "channelId": "20", "channelName": "standup",
            "startedAt": NOW, "stoppedAt": NOW, "phase": "processing",
        }])
    );
    release.send(()).unwrap();
    stopped.done.await.unwrap().unwrap();
    assert!(mgr.live().is_empty());
}

#[tokio::test]
async fn processing_entry_clears_when_finalize_fails() {
    let (store, mgr, release) = deferred_manager(true);
    let id = start(&mgr, ROOM, "x");
    let stopped = mgr.stop(ROOM, None).await.unwrap().unwrap();
    assert_eq!(mgr.live().len(), 1);
    release.send(()).unwrap();
    assert_eq!(
        stopped.done.await.unwrap().unwrap_err().to_string(),
        "pipeline boom"
    );
    assert!(mgr.live().is_empty());
    assert_eq!(
        store.get_meeting(id).unwrap().unwrap().status,
        "transcription_failed"
    );
}

#[tokio::test]
async fn ended_at_is_stamped_at_recording_stop_and_not_overwritten_at_done() {
    let store = Arc::new(Store::open(":memory:").unwrap());
    let mut mgr = MeetingManager::new(Arc::clone(&store), {
        let store = Arc::clone(&store);
        move |session, _| {
            let store = Arc::clone(&store);
            async move {
                store.set_meeting_status(
                    session.meeting_id,
                    "done",
                    Some("2026-06-04T10:45:00Z"),
                )?;
                Ok(())
            }
            .boxed()
        }
    });
    mgr.now = || NOW.into();
    let id = start(&mgr, ROOM, "x");
    mgr.stop(ROOM, None)
        .await
        .unwrap()
        .unwrap()
        .done
        .await
        .unwrap()
        .unwrap();
    let meeting = store.get_meeting(id).unwrap().unwrap();
    assert_eq!(meeting.status, "done");
    assert_eq!(meeting.ended_at.as_deref(), Some(NOW));
}

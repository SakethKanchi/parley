use axum::{
    Json, Router,
    extract::Path as RoutePath,
    http::StatusCode,
    routing::{get, post},
};
use store::config::set_guild_config;
use summarizers::ProviderConfig;
use tokio::sync::mpsc;

use super::*;
use crate::commands::tests::{LocalServer, test_secret};

const ROOM: Room = (GuildId::new(10), ChannelId::new(20));

#[test]
fn voice_updates_recheck_departed_channel_before_destination() {
    let a = ChannelId::new(20);
    let b = ChannelId::new(21);
    for (old, new, expected) in [
        (Some(a), Some(b), vec![a, b]),
        (None, Some(b), vec![b]),
        (Some(a), None, vec![a]),
        (Some(a), Some(a), vec![a]),
    ] {
        assert_eq!(
            voice_channels_to_check(old, new).collect::<Vec<_>>(),
            expected
        );
    }
}

fn test_bot(config: ReadConfig) -> Arc<Bot> {
    test_bot_with_models(config, PathBuf::new())
}

fn test_bot_with_models(config: ReadConfig, whisper_models_dir: PathBuf) -> Arc<Bot> {
    let http = discord_http(test_secret(), ApplicationId::new(2));
    test_bot_with_http(config, whisper_models_dir, http)
}

fn test_bot_with_http(
    config: ReadConfig,
    whisper_models_dir: PathBuf,
    http: Arc<Http>,
) -> Arc<Bot> {
    Bot::new(
        Arc::new(Store::open(":memory:").unwrap()),
        PathBuf::new(),
        config,
        Songbird::serenity_from_config(voice_capture::songbird_config()),
        GatewayConfig {
            speaker_bots: Arc::default(),
            debug_voice: false,
            lifecycle: Arc::new(Mutex::new(Lifecycle {
                state: "stopped",
                error: None,
                user: None,
                has_creds: false,
            })),
            http,
            whisper_models_dir,
        },
    )
}

#[cfg(feature = "whisper")]
#[test]
fn setup_requires_a_download_for_builtin_whisper() {
    let bot = test_bot(Arc::new(BotConfig::default));
    assert_eq!(
        bot.validate_setup(&json!({"sttProvider": "whisper"}))
            .unwrap_err(),
        "Cannot use whisper STT: download a Whisper model first."
    );
}

#[cfg(feature = "whisper")]
#[test]
fn builtin_whisper_setup_checks_the_model_transcription_will_use() {
    let dir = std::env::temp_dir().join(format!("parley-setup-whisper-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let tiny = stt_client::whisper::whisper_model("tiny").unwrap();
    std::fs::File::create(dir.join(tiny.file_name))
        .unwrap()
        .set_len(tiny.size_bytes)
        .unwrap();
    let bot = test_bot_with_models(Arc::new(BotConfig::default), dir.clone());

    // Only `tiny` is on disk, so the default model would fail at transcription time.
    assert_eq!(
        bot.validate_setup(&json!({"sttProvider": "whisper"}))
            .unwrap_err(),
        format!(
            "Cannot use whisper STT: download the Whisper model \"{}\" first.",
            stt_client::whisper::DEFAULT_WHISPER_MODEL
        )
    );
    // With the chosen model on disk, the save selects it.
    let patch = bot
        .validate_setup(&json!({"sttProvider": "whisper", "sttModel": "tiny"}))
        .unwrap();
    assert_eq!(patch["sttModel"], "tiny");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn setup_reads_a_key_changed_after_the_bot_is_built() {
    let env = Arc::new(std::sync::RwLock::new(summarizers::Env::default()));
    let bot = test_bot(Arc::new({
        let env = env.clone();
        move || BotConfig {
            summarizers: env.read().unwrap().clone(),
            ..BotConfig::default()
        }
    }));
    let input = json!({"provider": "openai"});
    assert!(
        bot.validate_setup(&input)
            .unwrap_err()
            .contains("OPENAI_API_KEY")
    );
    env.write().unwrap().openai.api_key = Some("fixture".into());
    assert_eq!(
        bot.validate_setup(&input).unwrap()["summarizerProvider"],
        "openai"
    );
}

#[test]
fn one_recording_per_guild_preserves_same_channel_duplicates() {
    let bot = test_bot(Arc::new(BotConfig::default));
    let pending = bot.reserve_join(ROOM).ok().unwrap();
    assert_eq!(
        bot.reserve_join(ROOM).err(),
        Some(JoinOutcome::StartedOrDuplicate)
    );
    let other_channel = (ROOM.0, ChannelId::new(21));
    assert_eq!(
        bot.reserve_join(other_channel).err(),
        Some(JoinOutcome::OtherChannel)
    );
    assert!(
        bot.reserve_join((GuildId::new(11), ChannelId::new(22)))
            .is_ok()
    );
    drop(pending);
    assert!(bot.reserve_join(other_channel).is_ok());

    bot.manager
        .start(ROOM, "Ops".into(), Vec::new(), |_| {
            Ok(Box::new(|| unreachable!()))
        })
        .unwrap();
    assert_eq!(
        bot.reserve_join(other_channel).err(),
        Some(JoinOutcome::OtherChannel)
    );
}

fn voice_state(user: u64, channel: Option<ChannelId>, muted: bool) -> VoiceState {
    serde_json::from_value(json!({
        "guild_id": ROOM.0, "channel_id": channel, "user_id": user.to_string(),
        "session_id": "s", "deaf": false, "mute": false, "self_deaf": false,
        "self_mute": muted, "self_video": false, "suppress": false,
        "member": {
            "user": {"id": user.to_string(), "username": format!("user{user}"), "discriminator": "0"},
            "roles": [], "deaf": false, "mute": false, "flags": 0,
        },
    }))
    .unwrap()
}

/// A bot in a server with auto-join on. It has no voice permissions, so an attempt to record
/// fails with the missing-permission reply before it reaches the network.
struct VoiceRoom {
    bot: Arc<Bot>,
    _server: LocalServer,
}

impl VoiceRoom {
    async fn new(people: &[u64]) -> Self {
        let server = LocalServer::new(Router::new()).await;
        let bot = test_bot_with_http(
            Arc::new(BotConfig::default),
            PathBuf::new(),
            Arc::new(server.discord_http()),
        );
        let cache = Arc::new(Cache::new());
        let channel = |id: ChannelId| json!({"id": id, "type": 2, "guild_id": ROOM.0, "name": "Ops", "position": 0});
        let mut created: serenity::all::GuildCreateEvent = serde_json::from_value(json!({
            "id": ROOM.0, "name": "Team", "owner_id": "1", "afk_timeout": 300,
            "verification_level": 0, "default_message_notifications": 0,
            "explicit_content_filter": 0, "roles": [], "emojis": [], "features": [],
            "mfa_level": 0, "system_channel_flags": 0, "premium_tier": 0,
            "preferred_locale": "en-US", "nsfw_level": 0, "stickers": [],
            "premium_progress_bar_enabled": false, "joined_at": "2026-06-04T10:00:00Z",
            "large": false, "member_count": 1, "voice_states": [], "members": [],
            "channels": [channel(ROOM.1), channel(ChannelId::new(21))], "threads": [],
            "presences": [], "stage_instances": [], "guild_scheduled_events": [],
        }))
        .unwrap();
        cache.update(&mut created);
        bot.set_cache(cache);
        set_guild_config(
            &bot.store,
            "10",
            json!({"autoJoin": true}).as_object().unwrap(),
        )
        .unwrap();
        let room = Self {
            bot,
            _server: server,
        };
        for &user in people {
            room.update_cache(user, Some(ROOM.1), false);
        }
        room
    }

    /// Serenity updates the cache before it spawns the event handler.
    fn update_cache(
        &self,
        user: u64,
        channel: Option<ChannelId>,
        muted: bool,
    ) -> (Option<VoiceState>, VoiceState) {
        let new = voice_state(user, channel, muted);
        let mut event: serenity::all::VoiceStateUpdateEvent =
            serde_json::from_value(serde_json::to_value(&new).unwrap()).unwrap();
        (self.bot.cache().update(&mut event), new)
    }

    /// Whether the event made the bot try to record.
    async fn event(&self, user: u64, channel: Option<ChannelId>, muted: bool) -> bool {
        let (old, new) = self.update_cache(user, channel, muted);
        tried_to_record(self.bot.voice_changed(old, new).await)
    }

    fn record(&self, by: By) -> i64 {
        self.bot
            .begin(ROOM, by, |_| Ok(Box::new(|| async { Vec::new() }.boxed())))
            .unwrap()
            .expect("recording started")
    }

    fn meetings(&self) -> usize {
        self.bot.store.list_recent("10", None).unwrap().len()
    }
}

fn tried_to_record<T>(result: Result<T>) -> bool {
    match result {
        Ok(_) => false,
        Err(error) => {
            assert_eq!(error.to_string(), replies::voice_permission("Connect"));
            true
        }
    }
}

#[tokio::test]
async fn a_deliberate_stop_holds_until_at_most_one_person_remains() {
    let room = VoiceRoom::new(&[30, 31, 32]).await;
    assert!(room.event(30, Some(ROOM.1), true).await);
    let id = room.record(By::Automatic);
    assert!(room.bot.stop(ROOM, Some(id)).await.unwrap().is_some());

    assert!(!room.event(30, Some(ROOM.1), false).await, "unmute");
    assert!(!room.event(33, Some(ROOM.1), false).await, "arrival");
    assert!(!room.event(33, None, false).await, "departure");
    let elsewhere = Some(ChannelId::new(21));
    assert!(!room.event(32, elsewhere, false).await, "move away");
    assert!(room.event(33, elsewhere, false).await, "other room");
    assert!(!room.event(30, Some(ROOM.1), true).await, "two remain");

    assert!(!room.event(31, None, false).await, "one remains");
    assert!(room.event(31, Some(ROOM.1), false).await, "next meeting");
}

#[tokio::test]
async fn events_from_the_disconnect_cannot_restart_a_stopped_recording() {
    let room = VoiceRoom::new(&[30, 31]).await;
    let (disconnecting, reached) = tokio::sync::oneshot::channel();
    let (release, disconnected) = tokio::sync::oneshot::channel::<()>();
    room.bot
        .begin(ROOM, By::Automatic, |_| {
            Ok(Box::new(|| {
                async move {
                    disconnecting.send(()).unwrap();
                    disconnected.await.unwrap();
                    Vec::new()
                }
                .boxed()
            }))
        })
        .unwrap()
        .unwrap();
    let bot = Arc::clone(&room.bot);
    let stop = tokio::spawn(async move { bot.stop(ROOM, None).await.unwrap().is_some() });
    reached.await.unwrap();
    assert!(!room.event(30, Some(ROOM.1), true).await);
    // An auto-join that connected before the stop must not start either.
    let late = room
        .bot
        .begin(ROOM, By::Automatic, |_| panic!("restarted"))
        .unwrap();
    assert_eq!(late, None);
    release.send(()).unwrap();
    assert!(stop.await.unwrap());
    assert!(!room.event(30, Some(ROOM.1), false).await);
    assert_eq!(room.meetings(), 1);
}

#[tokio::test]
async fn a_leave_that_races_a_lost_connection_still_holds() {
    let room = VoiceRoom::new(&[30, 31]).await;
    let id = room.record(By::Automatic);
    assert!(room.bot.auto_stop(ROOM, id).await.unwrap().is_some());
    assert!(room.bot.stop(ROOM, None).await.unwrap().is_none());
    assert!(!room.event(30, Some(ROOM.1), true).await);
}

#[tokio::test]
async fn explicit_join_works_during_a_hold_and_clears_it() {
    let room = VoiceRoom::new(&[30, 31]).await;
    room.record(By::Person);
    room.bot.stop(ROOM, None).await.unwrap().unwrap();
    assert!(!room.event(30, Some(ROOM.1), true).await);

    assert!(tried_to_record(room.bot.join(ROOM).await));
    let id = room.record(By::Person);
    room.bot.auto_stop(ROOM, id).await.unwrap().unwrap();
    assert!(room.event(30, Some(ROOM.1), false).await);
}

#[tokio::test]
async fn automatic_stops_do_not_hold_auto_join() {
    let room = VoiceRoom::new(&[30, 31]).await;
    let id = room.record(By::Automatic);
    room.bot.auto_stop(ROOM, id).await.unwrap().unwrap();
    assert!(room.event(30, Some(ROOM.1), true).await, "lost connection");

    room.record(By::Automatic);
    assert!(!room.event(31, None, false).await);
    assert!(!room.bot.manager.is_active(ROOM), "auto-leave");
    assert!(room.event(31, Some(ROOM.1), false).await);
}

#[tokio::test]
async fn a_stop_with_one_person_left_does_not_hold_the_next_meeting() {
    let room = VoiceRoom::new(&[30]).await;
    room.record(By::Person);
    room.bot.stop(ROOM, None).await.unwrap().unwrap();
    assert!(room.event(31, Some(ROOM.1), false).await);
}

#[tokio::test]
async fn a_stale_stop_neither_stops_nor_holds_the_current_recording() {
    let room = VoiceRoom::new(&[30, 31]).await;
    let old = room.record(By::Automatic);
    room.bot.auto_stop(ROOM, old).await.unwrap().unwrap();
    let current = room.record(By::Automatic);
    assert!(room.bot.stop(ROOM, Some(old)).await.unwrap().is_none());
    assert_eq!(room.bot.manager.list_active()[0].meeting_id, current);
    room.bot.auto_stop(ROOM, current).await.unwrap().unwrap();
    assert!(room.event(30, Some(ROOM.1), true).await);
}

#[tokio::test]
async fn auto_join_creates_no_meeting_when_its_conditions_end_while_connecting() {
    let room = VoiceRoom::new(&[30, 31]).await;
    let connected = || {
        room.bot
            .begin(ROOM, By::Automatic, |_| panic!("recorded a meeting"))
            .unwrap()
    };
    assert!(!room.event(31, None, false).await);
    assert_eq!(connected(), None);

    room.update_cache(31, Some(ROOM.1), false);
    let auto_join = |on: bool| {
        set_guild_config(
            &room.bot.store,
            "10",
            json!({"autoJoin": on}).as_object().unwrap(),
        )
        .unwrap();
    };
    auto_join(false);
    assert_eq!(connected(), None);
    assert_eq!(room.meetings(), 0);

    auto_join(true);
    room.update_cache(31, None, false);
    room.record(By::Person);
    assert_eq!(room.meetings(), 1);
}

#[tokio::test]
async fn a_departure_while_the_recording_starts_still_ends_it() {
    let room = VoiceRoom::new(&[30, 31]).await;
    let mut departure = None;
    room.bot
        .begin(ROOM, By::Automatic, |_| {
            // The count was already checked, and the room is not active yet.
            let (old, new) = room.update_cache(31, None, false);
            let bot = Arc::clone(&room.bot);
            let (done, handled) = std::sync::mpsc::channel();
            departure = Some(tokio::task::spawn_blocking(move || {
                let result =
                    tokio::runtime::Handle::current().block_on(bot.voice_changed(old, new));
                let _ = done.send(());
                result
            }));
            // The handler must wait for the room to become active, not finish while it is not.
            let _ = handled.recv_timeout(std::time::Duration::from_millis(200));
            Ok(Box::new(|| async { Vec::new() }.boxed()))
        })
        .unwrap()
        .unwrap();
    departure.unwrap().await.unwrap().unwrap();
    assert!(!room.bot.manager.is_active(ROOM));
}

#[tokio::test]
async fn explicit_join_waits_for_a_pending_auto_join_instead_of_trusting_it() {
    let room = VoiceRoom::new(&[30]).await;
    let pending = room.bot.reserve_join(ROOM).ok().unwrap();
    let mut join = std::pin::pin!(room.bot.join(ROOM));
    assert!(join.as_mut().now_or_never().is_none());
    drop(pending);
    let joined = tokio::time::timeout(std::time::Duration::from_secs(5), join)
        .await
        .unwrap();
    assert!(tried_to_record(joined));
}

struct Finalized {
    session: MeetingSession,
    store: Arc<Store>,
    pcm: PathBuf,
    notices: Vec<(String, Value)>,
}

async fn process_fixture(
    label: &str,
    stt_status: StatusCode,
    stt: Value,
    notes_channel_missing: bool,
) -> Finalized {
    let (sent, mut requests) = mpsc::unbounded_channel();
    let router = Router::new()
        .route(
            "/audio/transcriptions",
            post(move || async move { (stt_status, Json(stt)) }),
        )
        .route(
            "/api/v10/channels/{id}",
            get(move |RoutePath(id): RoutePath<String>| async move {
                let status = if notes_channel_missing && id == "21" {
                    StatusCode::NOT_FOUND
                } else {
                    StatusCode::OK
                };
                (
                    status,
                    Json(json!({"id": id, "type": 0, "guild_id": "10", "name": "fixture"})),
                )
            }),
        )
        .route(
            "/api/v10/channels/{id}/messages",
            post(
                move |RoutePath(id): RoutePath<String>, Json(body): Json<Value>| {
                    let sent = sent.clone();
                    async move {
                        sent.send((id, body)).unwrap();
                        (
                            StatusCode::FORBIDDEN,
                            Json(json!({"code": 50013, "message": "Missing Permissions"})),
                        )
                    }
                },
            ),
        );
    let server = LocalServer::new(router).await;
    let http = Arc::new(server.discord_http());
    let store = Arc::new(Store::open(":memory:").unwrap());
    set_guild_config(&store, "10", json!({
        "sttProvider": "openai", "summarizerProvider": "fake", "notesChannelId": "21", "useThread": false,
    }).as_object().unwrap()).unwrap();
    let config = BotConfig {
        summarizers: summarizers::Env {
            openai: ProviderConfig {
                base_url: server.base_url.clone(),
                api_key: Some(test_secret().into()),
            },
            ..Default::default()
        },
        ..Default::default()
    };
    let manager = MeetingManager::new(Arc::clone(&store), |_, _| unreachable!());
    let id = manager
        .start(
            ROOM,
            "Ops".into(),
            vec![(UserId::new(30), "Alice".into())],
            |_| Ok(Box::new(|| unreachable!())),
        )
        .unwrap();
    let audio_root = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!(
        "../../target/discord-bot/finalize-{}-{label}",
        std::process::id(),
    ));
    let directory = audio_root.join(id.to_string());
    tokio::fs::create_dir_all(&directory).await.unwrap();
    let pcm = directory.join("30_1000.pcm");
    tokio::fs::write(&pcm, [0; 640]).await.unwrap();
    let tracks = [Track {
        user_id: 30,
        start_ms: 1000,
        display_name: "Alice".into(),
        pcm_path: pcm.clone(),
    }];
    let session = manager.list_active().remove(0);
    finalize(
        &store,
        &config,
        &http,
        &audio_root,
        &audio_root.join("models").join("whisper"),
        session.clone(),
        &tracks,
    )
    .await
    .unwrap();
    let notices = std::iter::from_fn(|| requests.try_recv().ok()).collect();
    Finalized {
        session,
        store,
        pcm,
        notices,
    }
}

#[tokio::test]
async fn empty_meeting_deletes_its_row_and_audio() {
    let result = process_fixture("empty", StatusCode::OK, json!({"text": ""}), false).await;
    assert!(
        result
            .store
            .get_meeting(result.session.meeting_id)
            .unwrap()
            .is_none()
    );
    assert!(!result.pcm.exists());
    assert!(result.notices.is_empty());
}

#[tokio::test]
async fn transcription_failure_keeps_audio_and_notifies_the_notes_channel() {
    let result = process_fixture(
        "stt",
        StatusCode::SERVICE_UNAVAILABLE,
        json!({"error": "unavailable"}),
        false,
    )
    .await;
    let id = result.session.meeting_id;
    assert_eq!(
        result.store.get_meeting(id).unwrap().unwrap().status,
        "transcription_failed"
    );
    assert!(result.pcm.exists());
    let [(channel, notice)] = result.notices.as_slice() else {
        panic!("expected one notice")
    };
    assert_eq!(channel, "21");
    assert_eq!(
        notice["content"],
        format!(
            "⚠️ Meeting {id} failed: Transcription failed — the STT sidecar may be down or unreachable. (All 1 track(s) failed transcription)\n\
             An admin can retry it from the dashboard: open meeting #{id} and press Retry."
        )
    );
}

#[tokio::test]
async fn delivery_failure_keeps_the_summary_and_notifies_the_origin_channel() {
    let result = process_fixture(
        "delivery",
        StatusCode::OK,
        json!({"text": "Ship it."}),
        true,
    )
    .await;
    let id = result.session.meeting_id;
    assert_eq!(
        result.store.get_meeting(id).unwrap().unwrap().status,
        "done"
    );
    assert!(result.store.get_summary(id).unwrap().is_some());
    assert!(!result.pcm.exists());
    let [(channel, notice)] = result.notices.as_slice() else {
        panic!("expected one notice")
    };
    assert_eq!(channel, "20");
    assert_eq!(
        notice["content"],
        replies::delivery_failed(
            id,
            "Notes channel 21 is unreachable (deleted or missing access)."
        )
    );
}

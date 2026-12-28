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
            http: discord_http(test_secret(), ApplicationId::new(2)),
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

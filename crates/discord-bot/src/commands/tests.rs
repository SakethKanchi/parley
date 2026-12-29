use std::sync::{Arc, LazyLock};

use axum::Router;
use serde_json::json;
use serenity::all::{ChannelId, HttpBuilder};
use setup::validate_setup;
use stt_client::SttEnv;
use summarizers::Env;
use tokio::{net::TcpListener, task::JoinHandle};

use super::*;
use crate::meetings::MeetingManager;

pub(crate) fn test_secret() -> &'static str {
    static SECRET: LazyLock<String> = LazyLock::new(|| {
        let time = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        format!("{time:x}")
    });
    SECRET.as_str()
}

pub(super) fn node_golden(name: &str) -> Value {
    let bytes = match name {
        "commands" => include_str!("../../tests/fixtures/commands.json"),
        "replies" => include_str!("../../tests/fixtures/replies.json"),
        _ => panic!("unknown golden {name}"),
    };
    serde_json::from_str(bytes).unwrap()
}

pub(crate) struct LocalServer {
    pub(crate) base_url: String,
    task: JoinHandle<()>,
}

impl LocalServer {
    pub(crate) async fn new(router: Router) -> Self {
        let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let base_url = format!("http://{}", listener.local_addr().unwrap());
        let task = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        Self { base_url, task }
    }

    pub(crate) fn discord_http(&self) -> Http {
        HttpBuilder::new(test_secret())
            .ratelimiter_disabled(true)
            .proxy(&self.base_url)
            .build()
    }
}

impl Drop for LocalServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

pub(super) fn interaction(
    kind: u8,
    name: &str,
    guild: Option<&str>,
    options: Value,
) -> Interaction {
    serde_json::from_value(json!({
        "type": kind, "id": "1", "application_id": "2", "channel_id": "20",
        "guild_id": guild, "token": test_secret(), "version": 1, "locale": "en-US",
        "entitlements": [], "attachment_size_limit": 1_000_000,
        "data": { "id": "3", "name": name, "type": 1, "options": options },
    }))
    .unwrap()
}

#[test]
fn selected_meetings_and_status_are_scoped_to_the_guild() {
    let store = Arc::new(Store::open(":memory:").unwrap());
    let manager = MeetingManager::new(Arc::clone(&store), |_, _| unreachable!());
    let guild = GuildId::new(10);
    let start = |guild, channel| {
        manager
            .start((guild, channel), "Voice".into(), Vec::new(), |_| {
                Ok(Box::new(|| unreachable!()))
            })
            .unwrap()
    };
    let own = start(guild, ChannelId::new(20));
    let other = start(GuildId::new(11), ChannelId::new(21));
    assert_eq!(meeting_id(&store, "10", Some(own)).unwrap(), Some(own));
    assert_eq!(meeting_id(&store, "10", Some(other)).unwrap(), None);
    let active = status_recordings(&manager, guild);
    assert_eq!(active.len(), 1);
    assert_eq!(active[0].meeting_id, own);
}

#[test]
fn every_command_and_finalize_reply_matches_node_golden() {
    let golden = node_golden("replies");
    let store = Arc::new(Store::open(":memory:").unwrap());
    let started = "2026-06-04T10:00:00.000Z";
    let id = store
        .create_meeting(Some("10"), Some("20"), Some("Ops"), Some(started))
        .unwrap();
    store.add_attendee(id, Some("30"), Some("Alice")).unwrap();
    store
        .replace_utterances(
            id,
            &[store::UtteranceContent {
                user_id: Some("30".into()),
                display_name: Some("Alice".into()),
                start_ms: Some(1000),
                end_ms: Some(2000),
                text: Some("Ship the plan.".into()),
            }],
            true,
        )
        .unwrap();
    store.set_transcription_complete(id, None).unwrap();
    store.save_summary(id,
        &json!({"title": "Launch", "tldr": "Ready to ship.", "topics": [], "decisions": ["Ship"], "openQuestions": [], "actionItems": []}),
        &json!([{"displayName": "Alice", "ms": 1000, "words": 3, "pct": 100}]), Some("synthetic"), Some(started), None,
    ).unwrap();
    store.set_meeting_status(id, "done", Some(started)).unwrap();
    let meeting = store.get_meeting(id).unwrap().unwrap();
    let summary = store.get_summary(id).unwrap().unwrap();
    let recent = store.list_recent("10", Some(10)).unwrap();
    let notes = replies::summary(&meeting, &summary);
    let manager = MeetingManager::new(Arc::clone(&store), |_, _| unreachable!());
    manager
        .start(
            (GuildId::new(11), ChannelId::new(21)),
            "Other guild".into(),
            Vec::new(),
            |_| Ok(Box::new(|| unreachable!())),
        )
        .unwrap();
    let env = Env::default();
    let invalid =
        validate_setup(&json!({"provider": "invalid"}), &env, &SttEnv::default()).unwrap_err();
    let patch = validate_setup(
        &json!({"autoJoin": false, "language": "de"}),
        &env,
        &SttEnv::default(),
    )
    .unwrap();
    let cfg = set_guild_config(&store, "10", &patch).unwrap();
    let hits = store.search_utterances("10", "plan").unwrap();
    let actual = json!({
        "joinNoVoice": [replies::JOIN_VOICE_FIRST],
        "joinStarted": [replies::RECORDING_STARTED],
        "joinActive": [replies::ALREADY_RECORDING],
        "joinOtherChannel": [replies::OTHER_CHANNEL],
        "joinConnectMissing": [replies::interaction_error(&replies::voice_permission("Connect"))],
        "joinSpeakMissing": [replies::interaction_error(&replies::voice_permission("Speak"))],
        "joinTimeout": [replies::interaction_error(&replies::voice_connection_error(&voice_capture::JoinError::Timeout))],
        "leaveInactive": [replies::NOT_RECORDING_HERE],
        "leaveStopped": [replies::STOPPED],
        "summaryMissing": [replies::NO_SUMMARY],
        "summary": notes,
        "postMissing": [replies::NO_SUMMARY],
        "postThread": [replies::posted(id, Some(ChannelId::new(99)))],
        "postChannel": [replies::posted(id, None)],
        "postContents": notes,
        "statusIdle": [replies::status(&[], &recent)],
        "statusOtherGuild": [replies::status(&manager.list_active(), &recent)],
        "statusEmpty": [replies::status(&[], &[])],
        "history": [replies::history(&recent)],
        "historyEmpty": [replies::history(&[])],
        "raw": replies::raw(&store, &meeting).unwrap(),
        "rawMissing": [replies::NO_MEETING],
        "search": [replies::search("plan", &hits)],
        "searchMissing": [replies::search("missing", &[])],
        "setupInvalid": [replies::setup_invalid(&invalid)],
        "setupUpdated": [replies::setup_updated(&cfg).unwrap()],
        "deliveryFailed": [replies::delivery_failed(id, "Missing Permissions")],
        "meetingFailed": [replies::meeting_failed(id, "STT unavailable")],
    });
    assert_eq!(
        golden["meetingFailedNode"][0]
            .as_str()
            .unwrap()
            .lines()
            .next(),
        actual["meetingFailed"][0].as_str().unwrap().lines().next()
    );
    assert_ne!(golden["meetingFailedNode"], actual["meetingFailed"]);
    for (key, value) in actual.as_object().unwrap() {
        assert_eq!(*value, golden[key], "{key}");
    }
    assert_eq!(
        actual.as_object().unwrap().len() + 1,
        golden.as_object().unwrap().len()
    );
}

#[tokio::test]
async fn setup_saves_config_and_sends_no_fallback_if_its_reply_fails() {
    use axum::{Json, http::StatusCode, routing::post};
    use songbird::Songbird;

    let (sent, mut requests) = tokio::sync::mpsc::unbounded_channel();
    let router = Router::new().route(
        &format!("/api/v10/interactions/1/{}/callback", test_secret()),
        post(move |Json(body): Json<Value>| {
            let sent = sent.clone();
            async move {
                sent.send(body).unwrap();
                (
                    StatusCode::BAD_REQUEST,
                    Json(json!({"code": 50035, "message": "Invalid Form Body"})),
                )
            }
        }),
    );
    let server = LocalServer::new(router).await;
    let store = Arc::new(Store::open(":memory:").unwrap());
    let bot = Bot::new(
        Arc::clone(&store),
        std::path::PathBuf::new(),
        Arc::new(crate::BotConfig::default),
        Songbird::serenity_from_config(voice_capture::songbird_config()),
        crate::gateway::GatewayConfig {
            speaker_bots: Arc::default(),
            debug_voice: false,
            lifecycle: Arc::new(std::sync::Mutex::new(crate::controller::Lifecycle {
                state: "stopped",
                error: None,
                user: None,
                has_creds: false,
            })),
            http: Arc::new(server.discord_http()),
            whisper_models_dir: std::path::PathBuf::new(),
        },
    );
    handle(
        &bot,
        &server.discord_http(),
        interaction(
            2,
            "setup",
            Some("10"),
            json!([{"name": "autojoin", "type": 5, "value": false}]),
        ),
    )
    .await;
    assert_eq!(
        get_guild_config(&store, "10").unwrap().auto_join,
        Some(false)
    );
    let sent = requests.try_recv().unwrap();
    assert_eq!(sent["type"], 4);
    assert_eq!(sent["data"]["flags"], 64);
    assert!(
        sent["data"]["content"]
            .as_str()
            .unwrap()
            .starts_with("✅ Config updated:")
    );
    assert!(requests.try_recv().is_err());
}

/// Runs `/setup` with string options in guild 10 and returns the reply the admin sees.
async fn run_setup(
    store: &Arc<Store>,
    models_dir: std::path::PathBuf,
    options: &[(&str, &str)],
) -> String {
    use axum::{Json, http::StatusCode, routing::post};
    use songbird::Songbird;

    let (sent, mut requests) = tokio::sync::mpsc::unbounded_channel();
    let router = Router::new().route(
        &format!("/api/v10/interactions/1/{}/callback", test_secret()),
        post(move |Json(body): Json<Value>| {
            let sent = sent.clone();
            async move {
                sent.send(body).unwrap();
                StatusCode::NO_CONTENT
            }
        }),
    );
    let server = LocalServer::new(router).await;
    let bot = Bot::new(
        Arc::clone(store),
        std::path::PathBuf::new(),
        Arc::new(|| {
            let mut config = crate::BotConfig::default();
            config.summarizers.openai.api_key = Some(test_secret().into());
            config
        }),
        Songbird::serenity_from_config(voice_capture::songbird_config()),
        crate::gateway::GatewayConfig {
            speaker_bots: Arc::default(),
            debug_voice: false,
            lifecycle: Arc::new(std::sync::Mutex::new(crate::controller::Lifecycle {
                state: "stopped",
                error: None,
                user: None,
                has_creds: false,
            })),
            http: Arc::new(server.discord_http()),
            whisper_models_dir: models_dir,
        },
    );
    let options: Vec<_> = options
        .iter()
        .map(|(name, value)| json!({"name": name, "type": 3, "value": value}))
        .collect();
    handle(
        &bot,
        &server.discord_http(),
        interaction(2, "setup", Some("10"), options.into()),
    )
    .await;
    let reply = requests.try_recv().unwrap();
    reply["data"]["content"].as_str().unwrap().to_owned()
}

fn save_stt(store: &Store, provider: &str, model: &str) {
    let patch = json!({"sttProvider": provider, "sttModel": model});
    set_guild_config(store, "10", patch.as_object().unwrap()).unwrap();
}

#[tokio::test]
async fn setup_switching_stt_provider_drops_only_a_model_the_new_one_does_not_know() {
    let store = Arc::new(Store::open(":memory:").unwrap());
    for (provider, saved, expected) in [
        ("sidecar", "tiny", "whisper-1"),
        ("sidecar", "gpt-transcribe", "gpt-transcribe"),
        ("openai", "my-endpoint-model", "my-endpoint-model"),
    ] {
        save_stt(&store, provider, saved);
        let reply = run_setup(&store, Default::default(), &[("stt_provider", "openai")]).await;
        assert!(reply.starts_with("✅ Config updated:"), "{reply}");
        let config = get_guild_config(&store, "10").unwrap();
        assert_eq!(config.stt_model.as_deref(), Some(expected), "{provider}");
    }
}

#[cfg(feature = "whisper")]
#[tokio::test]
async fn setup_keeps_builtin_whisper_on_an_installed_model() {
    let dir = std::env::temp_dir().join(format!("parley-command-whisper-{}", test_secret()));
    std::fs::create_dir_all(&dir).unwrap();
    let tiny = stt_client::whisper::whisper_model("tiny").unwrap();
    std::fs::File::create(dir.join(tiny.file_name))
        .unwrap()
        .set_len(tiny.size_bytes)
        .unwrap();
    let store = Arc::new(Store::open(":memory:").unwrap());
    save_stt(&store, "whisper", "tiny");

    let reply = run_setup(&store, dir.clone(), &[("stt_model", "base")]).await;
    assert!(
        reply.contains("download the Whisper model \"base\" first"),
        "{reply}"
    );
    // Choosing the same provider again must not demand the default model.
    let reply = run_setup(&store, dir.clone(), &[("stt_provider", "whisper")]).await;
    assert!(reply.starts_with("✅ Config updated:"), "{reply}");
    let config = get_guild_config(&store, "10").unwrap();
    assert_eq!(config.stt_model.as_deref(), Some("tiny"));
    std::fs::remove_dir_all(dir).unwrap();
}

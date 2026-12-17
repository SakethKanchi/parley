use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use axum::{
    Json, Router,
    body::Bytes,
    http::{HeaderMap, StatusCode},
    response::Redirect,
    routing::post,
};
use serde_json::json;
use store::UtteranceContent;

use super::*;
use crate::commands::tests::{LocalServer, test_secret};

#[test]
fn truncates_context_on_a_character_boundary() {
    let mut text = "ééé".to_owned();
    assert!(truncate_chars(&mut text, 2));
    assert_eq!(text, "éé");
    assert!(!truncate_chars(&mut text, 2));
}

#[test]
fn signature_matches_an_independent_vector() {
    assert_eq!(
        signature("parley-test-key", "1700000000", br#"{"input":"standup"}"#),
        "sha256=207e75bd531fc1ea39927a3aa6dfe07ac3192ddaaa48177abbe81887301bcf52"
    );
}

fn invocation() -> Invocation<'static> {
    Invocation {
        guild: Identity {
            id: "123".into(),
            name: "Pixelforge",
        },
        channel_id: "456".into(),
        user: Identity {
            id: "789".into(),
            name: "Ada",
        },
        input: Some("What shipped?"),
    }
}

fn webhook_spec(server: &LocalServer) -> CommandSpec {
    CommandSpec {
        name: "standup-digest".into(),
        description: "Summarize the standup".into(),
        kind: CommandKind::Webhook,
        prompt: None,
        webhook_url: Some(format!("{}/command", server.base_url)),
        context: CommandContext::None,
        input_description: Some("Focus".into()),
        admin_only: false,
        private_reply: true,
    }
}

fn webhook_config() -> BotConfig {
    BotConfig {
        command_webhook_secret: test_secret().into(),
        ..Default::default()
    }
}

#[tokio::test]
async fn signed_webhook_sends_meeting_context_and_relays_json_content() {
    let store = Store::open(":memory:").unwrap();
    let started = "2026-06-04T10:00:00.000Z";
    let id = store
        .create_meeting(Some("123"), Some("456"), Some("Ops"), Some(started))
        .unwrap();
    store
        .set_meeting_status(id, "done", Some("2026-06-04T10:00:15.000Z"))
        .unwrap();
    store
        .replace_utterances(
            id,
            &[UtteranceContent {
                display_name: Some("Ada".into()),
                start_ms: Some(1000),
                text: Some("The café shipped.".into()),
                ..Default::default()
            }],
            true,
        )
        .unwrap();
    let notes = json!({"title": "Launch", "tldr": "Shipped.", "topics": [], "decisions": [], "openQuestions": [], "actionItems": []});
    store
        .save_summary(id, &notes, &json!([]), None, None, None)
        .unwrap();
    let server = LocalServer::new(Router::new().route("/command", post(move |headers: HeaderMap, body: Bytes| {
        let notes = notes.clone();
        async move {
            assert_eq!(headers["content-type"], "application/json");
            assert_eq!(headers["user-agent"], concat!("parley/", env!("CARGO_PKG_VERSION")));
            let timestamp = headers["x-parley-timestamp"].to_str().unwrap();
            assert!(chrono::Utc::now().timestamp().abs_diff(timestamp.parse().unwrap()) <= 30);
            let mut mac = Hmac::<Sha256>::new_from_slice(test_secret().as_bytes()).unwrap();
            mac.update(format!("{timestamp}.").as_bytes());
            mac.update(&body);
            assert_eq!(headers["x-parley-signature"], format!("sha256={:x}", mac.finalize().into_bytes()).as_str());
            assert_eq!(serde_json::from_slice::<Value>(&body).unwrap(), json!({
                "version": 1, "command": "standup-digest", "input": "What shipped?",
                "guild": { "id": "123", "name": "Pixelforge" }, "channelId": "456",
                "user": { "id": "789", "name": "Ada" }, "context": "meeting",
                "meeting": { "id": id, "title": "Launch", "channel": "Ops", "startedAt": started,
                    "durationMs": 15000, "notes": notes,
                    "transcript": [{ "speaker": "Ada", "startMs": 1000, "text": "The café shipped." }] },
                "actionItems": null
            }));
            Json(json!({"content": "Here is the digest."}))
        }
    }))).await;
    let mut spec = webhook_spec(&server);
    spec.context = CommandContext::Meeting;
    assert_eq!(
        answer(&store, &webhook_config(), &spec, &invocation(), None)
            .await
            .unwrap(),
        "Here is the digest."
    );
}

#[tokio::test]
async fn no_signing_secret_sends_nothing() {
    let hits = Arc::new(AtomicUsize::new(0));
    let server = LocalServer::new(Router::new().route(
        "/command",
        post({
            let hits = Arc::clone(&hits);
            move || async move {
                hits.fetch_add(1, Ordering::Relaxed);
                "unexpected"
            }
        }),
    ))
    .await;
    let store = Store::open(":memory:").unwrap();
    assert_eq!(
        answer(
            &store,
            &BotConfig::default(),
            &webhook_spec(&server),
            &invocation(),
            None
        )
        .await
        .unwrap(),
        "Set the webhook signing secret in Settings → Commands first."
    );
    assert_eq!(hits.load(Ordering::Relaxed), 0);
}

#[tokio::test]
async fn webhook_errors_hide_failed_bodies_and_refuse_redirects_and_large_replies() {
    let server = LocalServer::new(
        Router::new()
            .route(
                "/command",
                post(|| async { (StatusCode::INTERNAL_SERVER_ERROR, "sensitive error details") }),
            )
            .route(
                "/redirect",
                post(|| async { Redirect::temporary("/destination") }),
            )
            .route("/destination", post(|| async { "unexpected redirect" }))
            .route("/large", post(|| async { "a".repeat(64 * 1024 + 1) }))
            // Streamed without a content-length, so only the read loop can stop it.
            .route(
                "/streamed",
                post(|| async {
                    let chunk = || Ok::<_, std::io::Error>(Bytes::from(vec![b'a'; 40 * 1024]));
                    axum::body::Body::from_stream(futures_util::stream::iter([chunk(), chunk()]))
                }),
            )
            .route("/plain", post(|| async { "A plain text digest." })),
    )
    .await;
    let store = Store::open(":memory:").unwrap();
    for (path, expected) in [
        ("/command", "The webhook did not answer (HTTP 500)."),
        ("/redirect", "The webhook did not answer (HTTP 307)."),
        (
            "/large",
            "The webhook did not answer (response exceeds 64 KiB).",
        ),
        (
            "/streamed",
            "The webhook did not answer (response exceeds 64 KiB).",
        ),
        ("/plain", "A plain text digest."),
    ] {
        let mut spec = webhook_spec(&server);
        spec.webhook_url = Some(format!("{}{path}", server.base_url));
        assert_eq!(
            answer(&store, &webhook_config(), &spec, &invocation(), None)
                .await
                .unwrap(),
            expected
        );
    }
}

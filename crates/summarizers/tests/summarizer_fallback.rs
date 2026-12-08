mod common;

use common::{Reply, Server, chat, configure};
use serde_json::json;
use summarizers::{Config, Meta, get_summarizer};

fn with_fallback() -> Config {
    Config {
        summarizer_fallback_provider: Some("gemini".into()),
        summarizer_fallback_model: Some("gemini-2.5-flash".into()),
        ..configure("opencode", "glm-5.3")
    }
}

#[tokio::test]
async fn primary_success_never_needs_fallback_key() {
    let server = Server::start(|_, _| chat(r#"{"tldr":"primary"}"#)).await;
    let mut env = server.env();
    env.gemini.api_key = None;
    let adapter = get_summarizer(&with_fallback(), &env).unwrap();
    assert_eq!(
        adapter.summarize("t", &Meta::default()).await.unwrap().tldr,
        "primary"
    );
    assert_eq!(adapter.last_used().as_deref(), Some("opencode:glm-5.3"));
    assert_eq!(server.calls().len(), 1);
}

#[tokio::test]
async fn primary_failure_uses_fallback_and_updates_last_used() {
    let server = Server::start(|n, _| match n {
        1 => Reply::text(429, "quota"),
        2 => Reply::json(json!({"candidates":[{"finishReason":"STOP","content":{"parts":[{"text":"{\"tldr\":\"fallback\"}"}]}}]})),
        _ => chat("primary again"),
    }).await;
    let adapter = get_summarizer(&with_fallback(), &server.env()).unwrap();
    assert_eq!(
        adapter.summarize("t", &Meta::default()).await.unwrap().tldr,
        "fallback"
    );
    assert_eq!(
        adapter.last_used().as_deref(),
        Some("gemini:gemini-2.5-flash")
    );
    assert_eq!(adapter.ask("q").await.unwrap(), "primary again");
    assert_eq!(adapter.last_used().as_deref(), Some("opencode:glm-5.3"));
}

#[tokio::test]
async fn unavailable_fallback_keeps_primary_error() {
    let server = Server::start(|_, _| Reply::text(429, "fail 429")).await;
    let mut env = server.env();
    env.gemini.api_key = None;
    let adapter = get_summarizer(&with_fallback(), &env).unwrap();
    let error = adapter.summarize("t", &Meta::default()).await.unwrap_err();
    assert_eq!(error.status, Some(429));
    assert_eq!(error.message, "OpenCode HTTP 429: fail 429");
    let message = error.user_message.unwrap();
    assert!(message.contains("Quota or rate limit hit (429)"));
    assert!(message.ends_with(
        "Fallback gemini:gemini-2.5-flash is unavailable: GEMINI_API_KEY is not set in .env"
    ));
}

#[tokio::test]
async fn both_failures_keep_primary_and_describe_both() {
    let server = Server::start(|_, call| {
        if call.uri.path().starts_with("/zen") {
            Reply::text(429, "quota")
        } else {
            Reply::text(500, "down")
        }
    })
    .await;
    let adapter = get_summarizer(&with_fallback(), &server.env()).unwrap();
    let error = adapter.summarize("t", &Meta::default()).await.unwrap_err();
    assert_eq!(error.status, Some(500));
    assert_eq!(error.primary_error.unwrap().status, Some(429));
    let message = error.user_message.unwrap();
    assert!(message.starts_with("Both summarizers failed. opencode:glm-5.3 — Quota"));
    assert!(message.contains(
        "Then gemini:gemini-2.5-flash — gemini:gemini-2.5-flash is temporarily overloaded (500)."
    ));
    assert_eq!(server.calls().len(), 5);
}

#[tokio::test]
async fn no_fallback_leaves_last_used_unset() {
    let server = Server::start(|_, _| Reply::json(json!({}))).await;
    let adapter = get_summarizer(&configure("gemini", "gemini-2.5-flash"), &server.env()).unwrap();
    assert_eq!(adapter.last_used(), None);
}

#[tokio::test]
async fn configured_fallback_starts_with_primary_label() {
    let server = Server::start(|_, _| Reply::text(404, "unexpected")).await;
    let adapter = get_summarizer(&with_fallback(), &server.env()).unwrap();
    assert_eq!(adapter.last_used().as_deref(), Some("opencode:glm-5.3"));
    assert!(server.calls().is_empty());
}

#[tokio::test]
async fn identical_fallback_leaves_adapter_bare() {
    let server = Server::start(|_, _| Reply::text(429, "quota")).await;
    let cfg = Config {
        summarizer_fallback_provider: Some("opencode".into()),
        summarizer_fallback_model: Some("glm-5.3".into()),
        ..configure("opencode", "glm-5.3")
    };
    let adapter = get_summarizer(&cfg, &server.env()).unwrap();
    assert_eq!(adapter.last_used(), None);
    assert_eq!(adapter.ask("q").await.unwrap_err().status, Some(429));
    assert_eq!(server.calls().len(), 1);
}

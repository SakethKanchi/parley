mod common;

use common::{Reply, Server, chat};
use summarizers::{Error, Meta, OpenAi, Summarizer, describe_summarizer_error, is_retryable};

#[test]
fn errors_carry_status_when_available() {
    assert_eq!(Error::http("X", 503, "").status, Some(503));
    assert_eq!(Error::http("X", 429, "").status, Some(429));
    assert_eq!(Error::http("X", 500, "").status, Some(500));
    assert_eq!(Error::new("boom").status, None);
}

#[test]
fn retries_only_transient_statuses() {
    for status in [500, 502, 503, 504] {
        assert!(is_retryable(&Error::http("X", status, "")), "{status}");
    }
    for status in [400, 401, 403, 429, 501] {
        assert!(!is_retryable(&Error::http("X", status, "")), "{status}");
    }
}

#[test]
fn errors_give_actionable_messages() {
    let explain = |status| describe_summarizer_error(&Error::http("Gemini", status, ""), "gemini");
    assert!(explain(401).contains("Authentication failed"));
    assert!(explain(429).contains("credits"));
    assert!(explain(503).contains("overloaded"));
    assert_eq!(
        describe_summarizer_error(&Error::new("weird"), "gemini"),
        "weird"
    );
}

#[test]
fn http_excerpt_counts_utf16_without_splitting_characters() {
    let prefix = "x".repeat(198);
    assert_eq!(
        Error::http("X", 401, &format!("{prefix}🙂end")).message,
        format!("X HTTP 401: {prefix}🙂")
    );
    let prefix = "x".repeat(199);
    assert_eq!(
        Error::http("X", 401, &format!("{prefix}🙂end")).message,
        format!("X HTTP 401: {prefix}")
    );
}

#[tokio::test]
async fn retries_two_transient_failures_before_success() {
    let server = Server::start(|n, _| match n {
        1 => Reply::text(500, "error"),
        2 => Reply::text(502, "error"),
        _ => chat("ok"),
    })
    .await;
    let s = OpenAi::new(Some("gpt-x"), &server.env()).unwrap();
    assert_eq!(s.ask("q").await.unwrap(), "ok");
    assert_eq!(server.calls().len(), 3);
}

#[tokio::test]
async fn quota_error_fails_on_first_request() {
    let server = Server::start(|_, _| Reply::text(429, "quota")).await;
    let s = OpenAi::new(Some("gpt-x"), &server.env()).unwrap();
    let error = s.ask("q").await.unwrap_err();
    assert_eq!(error.message, "OpenAI HTTP 429: quota");
    assert_eq!(server.calls().len(), 1);
}

#[tokio::test]
async fn retries_stop_at_four_and_report_last_error() {
    let server = Server::start(|n, _| Reply::text(503, format!("overloaded {n}"))).await;
    let s = OpenAi::new(Some("gpt-x"), &server.env()).unwrap();
    let error = s.ask("q").await.unwrap_err();
    assert_eq!(error.status, Some(503));
    assert_eq!(error.message, "OpenAI HTTP 503: overloaded 4");
    assert_eq!(server.calls().len(), 4);
}

#[tokio::test]
async fn openai_retries_503_then_parses_notes() {
    let server = Server::start(|n, _| {
        if n == 1 {
            Reply::text(503, "overloaded")
        } else {
            chat(r#"{"tldr":"ok"}"#)
        }
    })
    .await;
    let s = OpenAi::new(Some("gpt-x"), &server.env()).unwrap();
    let notes = s.summarize("t", &Meta::default()).await.unwrap();
    assert_eq!(notes.tldr, "ok");
    assert_eq!(server.calls().len(), 2);
}

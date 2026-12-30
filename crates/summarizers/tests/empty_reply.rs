mod common;

use common::{Reply, Server, configure};
use serde_json::{Value, json};
use summarizers::{Meta, get_summarizer};

const PROVIDERS: [(&str, &str); 5] = [
    ("gemini", "Gemini"),
    ("ollama", "Ollama"),
    ("openai", "OpenAI"),
    ("opencode", "OpenCode"),
    ("openrouter", "OpenRouter"),
];

fn reply(provider: &str, content: &Value) -> Value {
    match provider {
        "gemini" => {
            json!({"candidates":[{"finishReason":"STOP","content":{"parts":[{"text":content}]}}]})
        }
        "ollama" => json!({"message":{"content":content}}),
        _ => json!({"choices":[{"message":{"content":content}}]}),
    }
}

async fn assert_empty(provider: &str, label: &str, body: Value, ask: bool) {
    let sent = body.clone();
    let server = Server::start(move |_, _| Reply::json(sent.clone())).await;
    let adapter = get_summarizer(&configure(provider, "model"), &server.env()).unwrap();
    let error = adapter
        .summarize("transcript", &Meta::default())
        .await
        .expect_err(&format!("{provider} saved notes from {body}"));
    assert_eq!(error.message, format!("{label} returned an empty reply."));
    if ask {
        let error = adapter.ask("Question").await.expect_err(provider);
        assert_eq!(error.message, format!("{label} returned an empty reply."));
    }
}

#[tokio::test]
async fn a_missing_or_blank_reply_is_an_error_for_every_provider() {
    for (provider, label) in PROVIDERS {
        for content in [Value::Null, json!(""), json!(" \n\t ")] {
            assert_empty(provider, label, reply(provider, &content), true).await;
        }
        assert_empty(provider, label, json!({}), true).await;
    }
}

#[tokio::test]
async fn notes_without_any_content_are_an_error() {
    for (provider, label) in PROVIDERS {
        for content in [
            "{}",
            r#"{"title":" ","tldr":" ","topics":[],"decisions":[],"openQuestions":[],"actionItems":[]}"#,
            "```json\n{\"tldr\":\"\"}\n```",
            r#"{"tldr":"","topics":[{"title":"","points":[" "]}],"decisions":[" "],"actionItems":[{}]}"#,
        ] {
            assert_empty(provider, label, reply(provider, &json!(content)), false).await;
        }
    }
}

#[tokio::test]
async fn notes_with_one_section_or_plain_text_are_kept() {
    for (content, tldr, decisions) in [
        (r#"{"decisions":["Ship"]}"#, "", 1),
        ("We agreed to ship.", "We agreed to ship.", 0),
    ] {
        let server = Server::start(move |_, _| Reply::json(reply("openai", &json!(content)))).await;
        let notes = get_summarizer(&configure("openai", "model"), &server.env())
            .unwrap()
            .summarize("transcript", &Meta::default())
            .await
            .unwrap();
        assert_eq!(
            (notes.tldr.as_str(), notes.decisions.len()),
            (tldr, decisions)
        );
    }
}

#[tokio::test]
async fn an_empty_primary_reply_runs_the_fallback() {
    let server = Server::start(|_, call| match call.uri.path() {
        "/api/chat" => Reply::json(reply("ollama", &json!(""))),
        _ => Reply::json(reply("openai", &json!(r#"{"tldr":"backup"}"#))),
    })
    .await;
    let mut config = configure("ollama", "model");
    config.summarizer_fallback_provider = Some("openai".into());
    config.summarizer_fallback_model = Some("backup".into());
    let adapter = get_summarizer(&config, &server.env()).unwrap();
    let notes = adapter
        .summarize("transcript", &Meta::default())
        .await
        .unwrap();
    assert_eq!(notes.tldr, "backup");
    assert_eq!(adapter.last_used().as_deref(), Some("openai:backup"));
}

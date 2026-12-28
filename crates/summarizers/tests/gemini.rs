mod common;

use common::{GEMINI_KEY, Reply, Server, chat, configure};
use serde_json::{Value, json};
use summarizers::{Config, Gemini, Meta, Summarizer, get_summarizer};

#[tokio::test]
async fn summary_posts_schema_to_plain_model_and_joins_first_candidate_parts() {
    let server = Server::start(|_, _| Reply::json(json!({"candidates":[
        {"finishReason":"STOP","content":{"parts":[{"text":"{\"title\":\"Launch\",\"tldr\":"},{"text":"\"joined\"}"}]}},
        {"finishReason":"STOP","content":{"parts":[{"text":"wrong candidate"}]}},
    ]}))).await;
    let adapter = Gemini::new(Some("gemini-test"), &server.env()).unwrap();
    let meta = Meta {
        channel_name: "launch".into(),
        date: "2026-12-07".into(),
        attendees: vec!["Alice".into(), "Bob".into()],
        summary_language: Some("de".into()),
        summary_prompt: Some("Custom notes.".into()),
    };
    let out = adapter.summarize("Alice: Ship it.", &meta).await.unwrap();
    assert_eq!(out.title, "Launch");
    assert_eq!(out.tldr, "joined");
    let calls = server.calls();
    assert_eq!(calls.len(), 1);
    let call = &calls[0];
    assert_eq!(call.method, "POST");
    assert_eq!(
        call.uri.path(),
        "/v1beta/models/gemini-test:generateContent"
    );
    assert_eq!(call.uri.query(), None);
    assert!(call.headers["x-goog-api-key"] == GEMINI_KEY.as_str());
    assert_eq!(
        call.body,
        json!({
            "generationConfig": {
                "responseMimeType": "application/json",
                "responseSchema": {
                    "type": "object",
                    "properties": {
                        "title": {"type": "string"},
                        "tldr": {"type": "string"},
                        "topics": {"type": "array", "items": {
                            "type": "object",
                            "properties": {
                                "title": {"type": "string"},
                                "points": {"type": "array", "items": {"type": "string"}}
                            },
                            "required": ["title", "points"]
                        }},
                        "decisions": {"type": "array", "items": {"type": "string"}},
                        "openQuestions": {"type": "array", "items": {"type": "string"}},
                        "actionItems": {"type": "array", "items": {
                            "type": "object",
                            "properties": {"assignee": {"type": "string"}, "task": {"type": "string"}},
                            "required": ["task"]
                        }}
                    },
                    "required": ["title", "tldr", "topics", "decisions", "openQuestions", "actionItems"]
                }
            },
            "safetySettings": [],
            "contents": [{"role":"user","parts":[{"text":
                "Custom notes.\n\nWrite the entire summary in German.\n\nMeeting: launch on 2026-12-07\nAttendees: Alice, Bob\n\nTranscript:\nAlice: Ship it."
            }]}],
        })
    );
}

#[tokio::test]
async fn ask_preserves_namespaced_model_and_allows_max_tokens() {
    let server = Server::start(|_, _| {
        Reply::json(json!({"candidates":[{
            "finishReason":"MAX_TOKENS","content":{"parts":[{"text":"an "},{"text":"answer"}]}
        }]}))
    })
    .await;
    let adapter = Gemini::new(Some("tunedModels/model-test"), &server.env()).unwrap();
    assert_eq!(adapter.ask("A question").await.unwrap(), "an answer");
    let calls = server.calls();
    let call = &calls[0];
    assert_eq!(
        call.uri.path(),
        "/v1beta/tunedModels/model-test:generateContent"
    );
    assert_eq!(call.uri.query(), None);
    assert!(call.headers["x-goog-api-key"] == GEMINI_KEY.as_str());
    assert_eq!(
        call.body,
        json!({
            "generationConfig": {}, "safetySettings": [],
            "contents": [{"role":"user","parts":[{"text":"A question"}]}],
        })
    );
}

async fn assert_falls_back(response: Value, summarize: bool, reason: &str) {
    let server = Server::start(move |_, call| {
        if call.uri.path().starts_with("/v1beta/") {
            Reply::json(response.clone())
        } else {
            chat(if summarize {
                r#"{"tldr":"fallback notes"}"#
            } else {
                "fallback answer"
            })
        }
    })
    .await;
    let env = server.env();
    let gemini = Gemini::new(Some("gemini-test"), &env).unwrap();
    let error = gemini.ask("q").await.unwrap_err();
    assert_eq!(error.status, None);
    assert!(error.message.contains(reason));

    let adapter = get_summarizer(
        &Config {
            summarizer_fallback_provider: Some("openai".into()),
            summarizer_fallback_model: Some("gpt-test".into()),
            ..configure("gemini", "gemini-test")
        },
        &env,
    )
    .unwrap();
    if summarize {
        assert_eq!(
            adapter.summarize("t", &Meta::default()).await.unwrap().tldr,
            "fallback notes"
        );
    } else {
        assert_eq!(adapter.ask("q").await.unwrap(), "fallback answer");
    }
    assert_eq!(adapter.last_used().as_deref(), Some("openai:gpt-test"));
    let calls = server.calls();
    assert_eq!(calls.len(), 3);
    assert_eq!(calls[2].uri.path(), "/openai/v1/chat/completions");
}

#[tokio::test]
async fn prompt_feedback_without_candidates_triggers_fallback() {
    assert_falls_back(json!({"candidates":[],"promptFeedback":{"blockReason":"SAFETY","blockReasonMessage":"fixture"}}), true, "Response was blocked due to SAFETY: fixture").await;
    assert_falls_back(json!({"promptFeedback":{}}), true, "Response was blocked").await;
}

#[tokio::test]
async fn bad_finish_reasons_trigger_fallback_even_with_text() {
    for reason in ["SAFETY", "RECITATION", "LANGUAGE", "OTHER"] {
        assert_falls_back(json!({"candidates":[{
            "finishReason":reason,"finishMessage":"fixture","content":{"parts":[{"text":"blocked"}]}
        }]}), false, &format!("Candidate was blocked due to {reason}: fixture")).await;
    }
}

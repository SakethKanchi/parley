mod common;

use common::{OPENAI_KEY, OPENCODE_KEY, OPENROUTER_KEY, Reply, Server, chat, configure};
use serde_json::json;
use summarizers::{
    DEFAULT_MODELS, Env, Meta, Ollama, OpenAi, OpenCode, OpenRouter, SUMMARY_PROMPT, Summarizer,
    get_summarizer,
};

#[tokio::test]
async fn ollama_posts_non_streaming_chat() {
    let server = Server::start(|_, _| {
        Reply::json(json!({"message":{"content":"{\"tldr\":\"o\",\"actionItems\":[]}"}}))
    })
    .await;
    let out = Ollama::new(Some("qwen"), &server.env())
        .summarize("t", &Meta::default())
        .await
        .unwrap();
    assert_eq!(out.tldr, "o");
    let calls = server.calls();
    assert_eq!(calls[0].method, "POST");
    assert_eq!(calls[0].uri.path(), "/api/chat");
    assert!(!calls[0].headers.contains_key("authorization"));
    assert_eq!(calls[0].headers["content-type"], "application/json");
    assert_eq!(
        calls[0].body,
        json!({
            "model": "qwen", "stream": false, "messages": [{"role": "user", "content":
                format!("{SUMMARY_PROMPT}\n\nWrite the entire summary in the same language as the transcript.\n\nAttendees: \n\nTranscript:\nt")}],
        })
    );
}

#[tokio::test]
async fn openai_parses_first_choice() {
    let server = Server::start(|_, _| chat(r#"{"tldr":"oa","actionItems":[]}"#)).await;
    let out = OpenAi::new(Some("gpt-x"), &server.env())
        .unwrap()
        .summarize("t", &Meta::default())
        .await
        .unwrap();
    assert_eq!(out.tldr, "oa");
    let calls = server.calls();
    assert_eq!(calls[0].uri.path(), "/openai/v1/chat/completions");
    assert!(calls[0].headers["authorization"] == format!("Bearer {}", OPENAI_KEY.as_str()));
}

#[tokio::test]
async fn opencode_posts_to_zen_gateway() {
    let server = Server::start(|_, _| chat(r#"{"tldr":"oc","actionItems":[]}"#)).await;
    let out = OpenCode::new(Some("minimax-m3"), &server.env())
        .unwrap()
        .summarize("t", &Meta::default())
        .await
        .unwrap();
    assert_eq!(out.tldr, "oc");
    let calls = server.calls();
    assert_eq!(calls[0].uri.path(), "/zen/go/v1/chat/completions");
    assert!(calls[0].headers["authorization"] == format!("Bearer {}", OPENCODE_KEY.as_str()));
}

#[test]
fn opencode_explains_missing_key() {
    assert_eq!(
        OpenCode::new(Some("gpt-5.5"), &Env::default())
            .unwrap_err()
            .message,
        "OPENCODE_API_KEY is not set in .env"
    );
}

#[tokio::test]
async fn openrouter_posts_with_attribution() {
    let server = Server::start(|_, _| chat(r#"{"tldr":"or","actionItems":[]}"#)).await;
    let out = OpenRouter::new(Some("openai/gpt-4o-mini"), &server.env())
        .unwrap()
        .summarize("t", &Meta::default())
        .await
        .unwrap();
    assert_eq!(out.tldr, "or");
    let calls = server.calls();
    assert_eq!(calls[0].uri.path(), "/api/v1/chat/completions");
    assert!(calls[0].headers["authorization"] == format!("Bearer {}", OPENROUTER_KEY.as_str()));
    assert_eq!(
        calls[0].headers["HTTP-Referer"],
        "https://github.com/SakethKanchi/parley"
    );
    assert_eq!(calls[0].headers["X-Title"], "Parley");
}

#[test]
fn openrouter_explains_missing_key() {
    assert_eq!(
        OpenRouter::new(Some("openai/gpt-4o-mini"), &Env::default())
            .unwrap_err()
            .message,
        "OPENROUTER_API_KEY is not set in .env"
    );
}

#[tokio::test]
async fn chat_requests_strip_trailing_slashes_from_the_base_url() {
    let server = Server::start(|_, _| chat("answer")).await;
    let mut env = server.env();
    env.openai.base_url.push('/');
    let adapter = OpenAi::new(None, &env).unwrap();
    assert_eq!(adapter.ask("Question").await.unwrap(), "answer");
    assert_eq!(server.calls()[0].uri.path(), "/openai/v1/chat/completions");
}

#[tokio::test]
async fn factory_dispatches_ollama_and_openai_compatible_providers() {
    let server = Server::start(|_, call| match call.uri.path() {
        "/api/chat" => Reply::json(json!({"message":{"content":"ollama"}})),
        "/openai/v1/chat/completions" => chat("openai"),
        "/zen/go/v1/chat/completions" => chat("opencode"),
        "/api/v1/chat/completions" => chat("openrouter"),
        _ => Reply::text(404, "unexpected route"),
    })
    .await;
    for provider in ["ollama", "openai", "opencode", "openrouter"] {
        let adapter = get_summarizer(&configure(provider, "model"), &server.env()).unwrap();
        assert_eq!(adapter.ask("A question").await.unwrap(), provider);
    }
    for call in server.calls() {
        assert_eq!(
            call.body["messages"],
            json!([{"role":"user","content":"A question"}])
        );
        assert_eq!(call.body["model"], "model");
    }
}

#[tokio::test]
async fn factory_defaults_only_gateway_models() {
    let server = Server::start(|_, call| match call.uri.path() {
        "/api/chat" => Reply::json(json!({"message":{"content":"answer"}})),
        _ => chat("answer"),
    })
    .await;
    for provider in ["opencode", "openrouter", "openai", "ollama"] {
        let adapter = get_summarizer(
            &summarizers::Config {
                summarizer_provider: provider.into(),
                ..summarizers::Config::default()
            },
            &server.env(),
        )
        .unwrap();
        adapter.ask("q").await.unwrap();
    }
    let calls = server.calls();
    for (call, provider) in calls.iter().zip(["opencode", "openrouter"]) {
        let model = DEFAULT_MODELS
            .iter()
            .find(|&&(p, _)| p == provider)
            .unwrap()
            .1;
        assert_eq!(call.body["model"], model);
    }
    assert!(calls[2].body.get("model").is_none());
    assert!(calls[3].body.get("model").is_none());
    let error = summarizers::create_adapter("gemini", None, &server.env()).unwrap_err();
    assert!(error.message.contains("Must provide a model name"));
}

#[tokio::test]
async fn summary_prompt_includes_language() {
    let server = Server::start(|_, _| chat(r#"{"tldr":"x"}"#)).await;
    let meta = Meta {
        attendees: vec!["Sam".into()],
        summary_language: Some("de".into()),
        ..Meta::default()
    };
    OpenAi::new(Some("m"), &server.env())
        .unwrap()
        .summarize("hello transcript", &meta)
        .await
        .unwrap();
    assert_eq!(
        server.calls()[0].body,
        json!({
            "model": "m",
            "messages": [{"role": "user", "content": format!("{SUMMARY_PROMPT}\n\nWrite the entire summary in German.\n\nAttendees: Sam\n\nTranscript:\nhello transcript")}],
        })
    );
}

#[tokio::test]
async fn summary_uses_configured_prompt() {
    let server = Server::start(|_, _| chat(r#"{"tldr":"x"}"#)).await;
    let meta = Meta {
        summary_prompt: Some("Use my custom format.".into()),
        summary_language: Some("de".into()),
        ..Meta::default()
    };
    OpenAi::new(Some("m"), &server.env())
        .unwrap()
        .summarize("hello transcript", &meta)
        .await
        .unwrap();
    assert_eq!(
        server.calls()[0].body["messages"][0]["content"],
        "Use my custom format.\n\nWrite the entire summary in German.\n\nAttendees: \n\nTranscript:\nhello transcript"
    );
}

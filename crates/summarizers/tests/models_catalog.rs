mod common;

use std::time::Duration;

use common::{GEMINI_KEY, OPENCODE_KEY, Reply, Server};
use serde_json::json;
use summarizers::{
    CATALOG_PROVIDERS, CURATED_MODELS, Catalog, CatalogOptions, CatalogSource, DEFAULT_MODELS,
    Model, SUPPORTED_PROVIDERS, clear_model_cache, format_context, list_models, search_models,
};
use tokio::sync::{Mutex, MutexGuard};

async fn clean_cache() -> MutexGuard<'static, ()> {
    static TEST_LOCK: Mutex<()> = Mutex::const_new(());
    let guard = TEST_LOCK.lock().await;
    clear_model_cache(None);
    guard
}

async fn list(provider: &str, server: &Server) -> Catalog {
    list_models(provider, &server.env(), CatalogOptions::default()).await
}

fn ids(models: &[Model]) -> Vec<&str> {
    models.iter().map(|model| model.id.as_str()).collect()
}

fn curated(provider: &str) -> &'static [&'static str] {
    CURATED_MODELS
        .iter()
        .find(|&&(p, _)| p == provider)
        .unwrap()
        .1
}

#[tokio::test]
async fn gemini_follows_pages_and_filters_non_text_models() {
    let _guard = clean_cache().await;
    let model = |id| {
        json!({
            "name": format!("models/{id}"),
            "displayName": id,
            "supportedGenerationMethods": ["generateContent", "countTokens"],
            "inputTokenLimit": 1048576,
        })
    };
    let server = Server::start(move |n, _| {
        if n == 2 {
            let mut duplicate = model("gemini-2.5-flash");
            duplicate["displayName"] = json!("different display name");
            return Reply::json(json!({"models":[model("gemini-2.5-pro"), duplicate]}));
        }
        let mut embedding = model("gemini-embedding-001");
        embedding["supportedGenerationMethods"] = json!(["embedContent"]);
        Reply::json(json!({
            "models":[model("gemini-2.5-flash"), model("gemini-2.5-flash-preview-tts"),
                model("gemini-3-pro-image"), model("veo-3.1-generate-preview"), embedding],
            "nextPageToken":"next cursor/+",
        }))
    })
    .await;
    let cat = list("gemini", &server).await;
    assert_eq!(cat.source, CatalogSource::Live);
    assert_eq!(ids(&cat.models), ["gemini-2.5-flash", "gemini-2.5-pro"]);
    assert_eq!(cat.models[0].label, "gemini-2.5-flash");
    assert_eq!(
        cat.models[0].context.as_ref().unwrap().as_u64(),
        Some(1048576)
    );
    let calls = server.calls();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0].uri.query(), Some("pageSize=200"));
    assert_eq!(
        calls[1].uri.query(),
        Some("pageSize=200&pageToken=next+cursor%2F%2B")
    );
    for call in calls {
        assert_eq!(call.uri.path(), "/v1beta/models");
        assert_eq!(call.method, "GET");
        assert!(call.headers["x-goog-api-key"] == GEMINI_KEY.as_str());
        assert!(!call.uri.to_string().contains(GEMINI_KEY.as_str()));
    }
}

#[tokio::test]
async fn openai_filters_audio_image_and_embedding_models() {
    let _guard = clean_cache().await;
    let server = Server::start(|_, _| {
        Reply::json(json!({"data": [
            {"id":"gpt-4o-mini"}, {"id":"gpt-4o-mini-tts"}, {"id":"whisper-1"},
            {"id":"text-embedding-3-small"}, {"id":"dall-e-3"}, {"id":"o3-mini"}
        ]}))
    })
    .await;
    let cat = list("openai", &server).await;
    assert_eq!(ids(&cat.models), ["gpt-4o-mini", "o3-mini"]);
}

#[tokio::test]
async fn openai_keeps_unrecognized_ids_on_compatible_gateways() {
    let _guard = clean_cache().await;
    let server = Server::start(|_, _| {
        Reply::json(json!({"data":[{"id":"qwen2.5-coder-32b-instruct"},{"id":"llama-3.3-70b"}]}))
    })
    .await;
    assert_eq!(
        ids(&list("openai", &server).await.models),
        ["llama-3.3-70b", "qwen2.5-coder-32b-instruct"]
    );
}

#[tokio::test]
async fn openrouter_lists_labels_and_context_only_for_text_outputs() {
    let _guard = clean_cache().await;
    let server = Server::start(|_, _| Reply::json(json!({"data": [
        {"id":"openai/gpt-4o-mini","name":"OpenAI: GPT-4o mini","context_length":128000,"architecture":{"output_modalities":["text"]}},
        {"id":"black-forest/flux","name":"Flux","architecture":{"output_modalities":["image"]}},
        {"id":"zz/no-modalities","name":"Unknown"},
    ]}))).await;
    let mut env = server.env();
    env.openrouter.api_key = None;
    let cat = list_models("openrouter", &env, CatalogOptions::default()).await;
    assert!(!server.calls()[0].headers.contains_key("authorization"));
    assert_eq!(ids(&cat.models), ["openai/gpt-4o-mini", "zz/no-modalities"]);
    assert_eq!(cat.models[0].label, "OpenAI: GPT-4o mini");
    assert_eq!(
        cat.models[0].context.as_ref().unwrap().as_u64(),
        Some(128000)
    );
    let mut payload = serde_json::to_value(cat).unwrap();
    let timestamp = payload
        .as_object_mut()
        .unwrap()
        .remove("fetchedAt")
        .unwrap();
    assert!(timestamp.as_u64().unwrap() > 0);
    assert_eq!(
        payload,
        json!({
            "provider":"openrouter",
            "models":[
                {"id":"openai/gpt-4o-mini", "label":"OpenAI: GPT-4o mini", "context":128000},
                {"id":"zz/no-modalities", "label":"Unknown", "context":null}
            ],
            "curated": curated("openrouter"),
            "default":"openai/gpt-4o-mini","source":"live","error":null,
        })
    );
}

#[tokio::test]
async fn ollama_lists_installed_tags() {
    let _guard = clean_cache().await;
    let server = Server::start(|_, _| {
        Reply::json(json!({"models":[{"name":"llama3.1:8b"},{"name":"mistral:latest"}]}))
    })
    .await;
    let cat = list("ollama", &server).await;
    assert_eq!(cat.source, CatalogSource::Live);
    assert_eq!(ids(&cat.models), ["llama3.1:8b", "mistral:latest"]);
    assert_eq!(server.calls()[0].uri.path(), "/api/tags");
}

#[tokio::test]
async fn opencode_authenticates_and_lists_bare_ids() {
    let _guard = clean_cache().await;
    let server =
        Server::start(|_, _| Reply::json(json!({"data":[{"id":"glm-5.3"},{"id":"kimi-k3"}]})))
            .await;
    assert_eq!(
        ids(&list("opencode", &server).await.models),
        ["glm-5.3", "kimi-k3"]
    );
    let calls = server.calls();
    assert_eq!(calls[0].uri.path(), "/zen/go/v1/models");
    assert!(calls[0].headers["authorization"] == format!("Bearer {}", OPENCODE_KEY.as_str()));
}

#[tokio::test]
async fn curated_models_rank_first_then_case_insensitive_order() {
    let _guard = clean_cache().await;
    let server = Server::start(|_, _| Reply::json(json!({"data":[
        {"id":"bbb"}, {"id":"glm-5.3"}, {"id":"aaa"}, {"id":"AAA"}, {"id":"zzz"}, {"id":"glm-5.3"}
    ]}))).await;
    assert_eq!(
        ids(&list("opencode", &server).await.models),
        ["glm-5.3", "AAA", "aaa", "bbb", "zzz"]
    );
}

#[tokio::test]
async fn failure_returns_curated_models_and_reason() {
    let _guard = clean_cache().await;
    let body = format!("boom {}🙂suffix", "x".repeat(154));
    let server = Server::start(move |_, _| Reply::text(502, body.clone())).await;
    let cat = list("openrouter", &server).await;
    assert_eq!(cat.source, CatalogSource::Curated);
    assert_eq!(ids(&cat.models), curated("openrouter"));
    assert_eq!(
        cat.error.unwrap(),
        format!("HTTP 502: boom {}", "x".repeat(154))
    );
}

#[tokio::test]
async fn missing_key_never_requests_catalog() {
    let _guard = clean_cache().await;
    let server = Server::start(|_, _| Reply::text(404, "unexpected")).await;
    let mut env = server.env();
    env.gemini.api_key = None;
    let cat = list_models("gemini", &env, CatalogOptions::default()).await;
    assert!(server.calls().is_empty());
    assert_eq!(cat.source, CatalogSource::Curated);
    assert_eq!(cat.error.as_deref(), Some("GEMINI_API_KEY is not set"));
}

#[tokio::test]
async fn empty_list_returns_curated_models() {
    let _guard = clean_cache().await;
    let server = Server::start(|_, _| Reply::json(json!({"models":[]}))).await;
    let cat = list("ollama", &server).await;
    assert_eq!(cat.source, CatalogSource::Curated);
    assert_eq!(ids(&cat.models), curated("ollama"));
    assert_eq!(cat.error.as_deref(), Some("provider returned no models"));
}

#[tokio::test]
async fn successful_catalog_expires_and_refresh_bypasses_cache() {
    let _guard = clean_cache().await;
    let server = Server::start(|n, _| Reply::json(json!({"data":[{"id":format!("m{n}")}]}))).await;
    let env = server.env();
    let first = list("opencode", &server).await;
    assert_eq!(list("opencode", &server).await, first);
    assert_eq!(ids(&first.models), ["m1"]);
    assert_eq!(server.calls().len(), 1);

    let refreshed = list_models(
        "opencode",
        &env,
        CatalogOptions {
            refresh: true,
            ..CatalogOptions::default()
        },
    )
    .await;
    assert_eq!(ids(&refreshed.models), ["m2"]);
    assert_eq!(server.calls().len(), 2);
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(599)).await;
    assert_eq!(list("opencode", &server).await, refreshed);
    tokio::time::advance(Duration::from_secs(2)).await;
    // A paused runtime can advance the HTTP timeout before a socket is ready.
    tokio::time::resume();
    let expired = list("opencode", &server).await;
    assert_eq!(ids(&expired.models), ["m3"]);
    assert_eq!(server.calls().len(), 3);
    clear_model_cache(Some("opencode"));
    assert_eq!(ids(&list("opencode", &server).await.models), ["m4"]);
}

#[tokio::test]
async fn failed_catalog_expires_in_30_seconds() {
    let _guard = clean_cache().await;
    let server = Server::start(|_, _| Reply::text(503, "down")).await;
    let first = list("opencode", &server).await;
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(5)).await;
    assert_eq!(list("opencode", &server).await, first);
    assert_eq!(server.calls().len(), 1);
    tokio::time::advance(Duration::from_secs(26)).await;
    tokio::time::resume();
    assert_eq!(
        list("opencode", &server).await.error.as_deref(),
        Some("HTTP 503: down")
    );
    assert_eq!(server.calls().len(), 2);
}

#[tokio::test]
async fn slow_provider_times_out_without_blocking_other_providers() {
    let _guard = clean_cache().await;
    let started = std::sync::Arc::new(tokio::sync::Notify::new());
    let server = Server::start({
        let started = started.clone();
        move |_, call| {
            if call.uri.path() == "/api/v1/models" {
                started.notify_one();
                Reply::json(json!({"data":[]})).delayed(Duration::from_secs(10))
            } else {
                Reply::json(json!({"models":[{"name":"llama3"}]}))
            }
        }
    })
    .await;
    let env = server.env();
    let slow = tokio::spawn(async move {
        list_models(
            "openrouter",
            &env,
            CatalogOptions {
                timeout: Duration::from_secs(2),
                refresh: false,
            },
        )
        .await
    });
    started.notified().await;
    let fast = tokio::time::timeout(Duration::from_secs(1), list("ollama", &server))
        .await
        .unwrap();
    assert_eq!(fast.source, CatalogSource::Live);
    let slow = slow.await.unwrap();
    assert_eq!(slow.source, CatalogSource::Curated);
    assert_eq!(slow.error.as_deref(), Some("timed out after 2000ms"));
}

#[tokio::test]
async fn unknown_provider_returns_empty_catalog() {
    let _guard = clean_cache().await;
    let server = Server::start(|_, _| Reply::text(404, "unexpected")).await;
    let cat = list("nope", &server).await;
    assert_eq!(cat.source, CatalogSource::Curated);
    assert!(cat.models.is_empty());
    assert!(cat.curated.is_empty());
    assert_eq!(cat.default, None);
    assert_eq!(cat.error.as_deref(), Some("Unknown provider: nope"));
    assert!(server.calls().is_empty());
}

#[test]
fn providers_have_default_and_curated_shortlists() {
    assert_eq!(
        CATALOG_PROVIDERS,
        ["gemini", "openai", "opencode", "openrouter", "ollama"]
    );
    assert_eq!(
        SUPPORTED_PROVIDERS,
        ["gemini", "ollama", "openai", "opencode", "openrouter"]
    );
    for &provider in CATALOG_PROVIDERS {
        let model = DEFAULT_MODELS
            .iter()
            .find(|&&(p, _)| p == provider)
            .unwrap()
            .1;
        assert!(curated(provider).contains(&model));
    }
}

fn model(id: &str, label: &str) -> Model {
    Model {
        id: id.into(),
        label: label.into(),
        context: None,
    }
}

fn search<'a>(models: &'a [Model], query: &str) -> Vec<&'a str> {
    search_models(models, query, 25)
        .into_iter()
        .map(|model| model.id.as_str())
        .collect()
}

#[test]
fn search_scores_exact_prefix_and_substring() {
    let models = [
        "anthropic/claude-sonnet-4",
        "openai/gpt-4o",
        "openai/gpt-4o-mini",
        "zz/gpt-4o-clone",
    ]
    .map(|id| model(id, id));
    assert_eq!(
        search(&models, "openai/gpt-4o"),
        ["openai/gpt-4o", "openai/gpt-4o-mini"]
    );
    assert_eq!(
        search(&models, "gpt-4o"),
        ["openai/gpt-4o", "openai/gpt-4o-mini", "zz/gpt-4o-clone"]
    );
}

#[test]
fn search_requires_every_token_and_includes_labels() {
    let models = [
        model("anthropic/claude-sonnet-4", "Anthropic: Claude Sonnet 4"),
        model("anthropic/claude-opus-4", "Anthropic: Claude Opus 4"),
    ];
    assert_eq!(search(&models, "claude son"), ["anthropic/claude-sonnet-4"]);
    assert_eq!(
        search(&models, "Anthropic Opus"),
        ["anthropic/claude-opus-4"]
    );
    assert!(search(&models, "nope").is_empty());
}

#[test]
fn search_caps_results_at_limit() {
    let models: Vec<_> = (0..60).map(|i| model(&format!("m-{i}"), "")).collect();
    assert_eq!(search(&models, "m-").len(), 25);
    assert_eq!(search(&models, "").len(), 25);
}

#[test]
fn context_format_compacts_token_windows() {
    assert_eq!(format_context(Some(1048576.0)), "1M");
    assert_eq!(format_context(Some(128000.0)), "128K");
    assert_eq!(format_context(Some(8192.0)), "8K");
    assert_eq!(format_context(Some(512.0)), "512");
    assert_eq!(format_context(Some(f64::INFINITY)), "");
    assert_eq!(format_context(None), "");
}

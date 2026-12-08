use axum::{
    Json, Router,
    http::StatusCode,
    routing::{get, post},
};
use serde_json::{Value, json};
use serenity::all::Interaction;
use store::config::set_guild_config;
use summarizers::{ProviderConfig, clear_model_cache};

use super::*;
use crate::commands::tests::{LocalServer, interaction, test_secret};

static CATALOG: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

async fn catalog() -> tokio::sync::MutexGuard<'static, ()> {
    let guard = CATALOG.lock().await;
    clear_model_cache(None);
    guard
}

async fn server(status: StatusCode, models: Value) -> LocalServer {
    LocalServer::new(Router::new().route(
        "/models",
        get(move || async move { (status, Json(models)) }),
    ))
    .await
}

fn env(server: &LocalServer) -> Env {
    let provider = || ProviderConfig {
        base_url: server.base_url.clone(),
        api_key: Some(test_secret().into()),
    };
    Env {
        opencode: provider(),
        openrouter: provider(),
        ..Env::default()
    }
}

fn values(choices: Vec<AutocompleteChoice>) -> Value {
    serde_json::to_value(choices).unwrap()
}

fn cfg() -> GuildConfig {
    GuildConfig {
        summarizer_provider: Some("gemini".into()),
        summarizer_fallback_provider: Some("openai".into()),
        ..GuildConfig::default()
    }
}

#[test]
fn model_option_autocompletes_from_the_picked_provider_not_the_saved_one() {
    let cfg = cfg();
    assert_eq!(
        provider_for_option("model", Some("openrouter"), None, Some(&cfg)),
        Some("openrouter")
    );
    assert_eq!(
        provider_for_option("model", None, None, Some(&cfg)),
        Some("gemini")
    );
}

#[test]
fn fallback_model_option_follows_the_fallback_provider_and_falls_back_to_the_primary() {
    let mut cfg = cfg();
    assert_eq!(
        provider_for_option("fallback_model", None, Some("opencode"), Some(&cfg)),
        Some("opencode")
    );
    assert_eq!(
        provider_for_option("fallback_model", None, None, Some(&cfg)),
        Some("openai")
    );
    cfg.summarizer_fallback_provider = None;
    assert_eq!(
        provider_for_option("fallback_model", None, None, Some(&cfg)),
        Some("gemini")
    );
    assert_eq!(
        provider_for_option("fallback_model", None, Some("none"), Some(&cfg)),
        None
    );
    assert_eq!(provider_for_option("keyword", None, None, Some(&cfg)), None);
}

#[tokio::test]
async fn choices_are_filtered_by_the_typed_query_and_stay_within_discord_limits() {
    let _guard = catalog().await;
    let models: Vec<_> = (0..80)
        .map(|i| json!({"id": format!("glm-{i}")}))
        .chain([json!({"id": "kimi-k3"})])
        .collect();
    let server = server(StatusCode::OK, json!({"data": models})).await;
    let choices = values(model_choices(Some("opencode"), "glm", &env(&server), false).await);
    let choices = choices.as_array().unwrap();
    assert_eq!(choices.len(), MAX_CHOICES);
    assert!(choices.iter().all(|choice| {
        let value = choice["value"].as_str().unwrap();
        let name = choice["name"].as_str().unwrap();
        value.starts_with("glm-") && value.len() <= 100 && name.len() <= 100
    }));
}

#[tokio::test]
async fn choice_names_show_the_context_window_and_the_value_stays_the_raw_id() {
    let _guard = catalog().await;
    let server = server(
        StatusCode::OK,
        json!({"data": [{
            "id": "openai/gpt-4o-mini", "name": "GPT-4o mini", "context_length": 128000,
            "architecture": {"output_modalities": ["text"]},
        }]}),
    )
    .await;
    assert_eq!(
        values(model_choices(Some("openrouter"), "gpt-4o", &env(&server), false).await),
        json!([{"name": "openai/gpt-4o-mini · 128K", "value": "openai/gpt-4o-mini"}])
    );
}

#[tokio::test]
async fn no_provider_means_no_choices() {
    assert!(
        model_choices(None, "x", &Env::default(), false)
            .await
            .is_empty()
    );
}

#[test]
fn long_ids_are_truncated_to_discords_100_char_name_limit() {
    let name = model_choice_name(&Model {
        id: "x".repeat(140),
        label: String::new(),
        context: Some(128000.into()),
    });
    assert_eq!(name.encode_utf16().count(), 100);
    assert!(name.ends_with("… · 128K"));
}

#[tokio::test]
async fn an_unreachable_provider_still_autocompletes_from_the_curated_shortlist() {
    let _guard = catalog().await;
    let server = server(StatusCode::SERVICE_UNAVAILABLE, json!({})).await;
    let choices = values(model_choices(Some("opencode"), "glm", &env(&server), false).await);
    assert!(
        choices
            .as_array()
            .unwrap()
            .iter()
            .any(|choice| choice["value"] == "glm-5.3")
    );
}

async fn autocomplete(
    provider: &str,
    guild: Option<&str>,
    options: Value,
    models: Value,
    reject_first: bool,
) -> Vec<Value> {
    let _guard = catalog().await;
    let (sent, mut requests) = tokio::sync::mpsc::unbounded_channel();
    let attempt = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let router = Router::new()
        .route("/models", get(move || async move { Json(models) }))
        .route(
            &format!("/api/v10/interactions/1/{}/callback", test_secret()),
            post(move |Json(body): Json<Value>| {
                let (sent, attempt) = (sent.clone(), attempt.clone());
                async move {
                    sent.send(body).unwrap();
                    if attempt.fetch_add(1, std::sync::atomic::Ordering::Relaxed) == 0
                        && reject_first
                    {
                        (
                            StatusCode::BAD_REQUEST,
                            Json(json!({"code": 40060, "message": "Rejected initial response"})),
                        )
                            .into_response()
                    } else {
                        StatusCode::NO_CONTENT.into_response()
                    }
                }
            }),
        );
    let server = LocalServer::new(router).await;
    let store = Store::open(":memory:").unwrap();
    if let Some(guild) = guild {
        set_guild_config(
            &store,
            guild,
            json!({"summarizerProvider": provider}).as_object().unwrap(),
        )
        .unwrap();
    }
    let Interaction::Autocomplete(interaction) = interaction(4, "setup", guild, options) else {
        unreachable!()
    };
    handle_autocomplete(&server.discord_http(), &store, &interaction, &env(&server)).await;
    std::iter::from_fn(|| requests.try_recv().ok()).collect()
}

use axum::response::IntoResponse;

fn focused(query: &str) -> Value {
    json!({"name": "model", "type": 3, "value": query, "focused": true})
}

#[tokio::test]
async fn handle_autocomplete_answers_with_the_guild_provider_catalog() {
    let responses = autocomplete(
        "opencode",
        Some("10"),
        json!([focused("kimi")]),
        json!({"data": [{"id": "glm-5.3"}, {"id": "kimi-k3"}, {"id": "kimi-k2.6"}]}),
        false,
    )
    .await;
    assert_eq!(responses.len(), 1);
    assert_eq!(
        responses[0]["data"]["choices"],
        json!([
            {"name": "kimi-k3", "value": "kimi-k3"}, {"name": "kimi-k2.6", "value": "kimi-k2.6"}
        ])
    );
}

#[tokio::test]
async fn handle_autocomplete_uses_the_provider_being_picked_in_the_same_command() {
    let responses = autocomplete(
        "gemini",
        Some("10"),
        json!([
            focused(""), {"name": "provider", "type": 3, "value": "opencode"}
        ]),
        json!({"data": [{"id": "glm-5.3"}]}),
        false,
    )
    .await;
    assert_eq!(responses.len(), 1);
    assert_eq!(
        responses[0]["data"]["choices"],
        json!([{"name": "glm-5.3", "value": "glm-5.3"}])
    );
}

#[tokio::test]
async fn handle_autocomplete_always_responds_once_even_when_the_catalog_throws() {
    let responses = autocomplete("", None, json!([focused("x")]), Value::Null, false).await;
    assert_eq!(responses, [json!({"type": 8, "data": {"choices": []}})]);
}

#[tokio::test]
async fn handle_autocomplete_retries_a_failed_response_once_with_no_choices() {
    let responses = autocomplete(
        "opencode",
        Some("10"),
        json!([focused("")]),
        json!({"data": [{"id": "glm-5.3"}]}),
        true,
    )
    .await;
    assert_eq!(
        responses,
        [
            json!({"type": 8, "data": {"choices": [{"name": "glm-5.3", "value": "glm-5.3"}]}}),
            json!({"type": 8, "data": {"choices": []}}),
        ]
    );
}

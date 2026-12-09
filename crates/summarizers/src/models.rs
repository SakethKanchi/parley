use std::{
    collections::{HashMap, HashSet},
    sync::{LazyLock, Mutex},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Number, Value};
use store::javascript::is_js_whitespace;
use tokio::time::Instant;

use crate::{
    Env, Error, Result,
    notes::trim_js,
    providers::{api_key, authorize, client, request_json},
};

pub const CATALOG_PROVIDERS: &[&str] = &["gemini", "openai", "opencode", "openrouter", "ollama"];
pub const DEFAULT_MODELS: &[(&str, &str)] = &[
    ("gemini", "gemini-2.5-flash"),
    ("openai", "gpt-4o-mini"),
    ("ollama", "llama3"),
    ("opencode", "glm-5.3"),
    ("openrouter", "openai/gpt-4o-mini"),
];
pub const CURATED_MODELS: &[(&str, &[&str])] = &[
    (
        "gemini",
        &[
            "gemini-2.5-flash",
            "gemini-2.5-pro",
            "gemini-2.5-flash-lite",
            "gemini-flash-latest",
            "gemini-pro-latest",
        ],
    ),
    (
        "openai",
        &[
            "gpt-4o-mini",
            "gpt-4o",
            "gpt-4.1",
            "gpt-4.1-mini",
            "o3-mini",
        ],
    ),
    (
        "opencode",
        &[
            "glm-5.3",
            "glm-5.3-flash",
            "kimi-k3",
            "minimax-m3",
            "qwen3.8-max",
        ],
    ),
    (
        "openrouter",
        &[
            "openai/gpt-4o-mini",
            "anthropic/claude-sonnet-4",
            "google/gemini-2.5-flash",
            "deepseek/deepseek-chat",
            "meta-llama/llama-3.3-70b-instruct",
        ],
    ),
    (
        "ollama",
        &["llama3.1", "llama3", "qwen2.5", "mistral", "gemma2", "phi3"],
    ),
];

pub(crate) fn default_model(provider: &str) -> Option<&'static str> {
    DEFAULT_MODELS
        .iter()
        .find_map(|&(name, model)| (name == provider).then_some(model))
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Model {
    pub id: String,
    pub label: String,
    pub context: Option<Number>,
}

impl Model {
    fn new(id: &str, label: &Value, context: &Value) -> Self {
        let label = label
            .as_str()
            .filter(|label| !label.is_empty())
            .unwrap_or(id);
        Self {
            id: id.into(),
            label: label.into(),
            context: context.as_number().cloned(),
        }
    }

    fn from_id(id: &str) -> Self {
        Self::new(id, &Value::Null, &Value::Null)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CatalogSource {
    Live,
    Curated,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Catalog {
    pub provider: String,
    pub models: Vec<Model>,
    pub curated: Vec<String>,
    pub default: Option<String>,
    pub source: CatalogSource,
    pub error: Option<String>,
    pub fetched_at: u64,
}

#[derive(Clone, Copy, Debug)]
pub struct CatalogOptions {
    pub timeout: Duration,
    pub refresh: bool,
}

impl Default for CatalogOptions {
    fn default() -> Self {
        Self {
            timeout: Duration::from_secs(4),
            refresh: false,
        }
    }
}

const CACHE_TTL: Duration = Duration::from_secs(10 * 60);
const ERROR_TTL: Duration = Duration::from_secs(30);
static CACHE: LazyLock<Mutex<HashMap<String, (Instant, Catalog)>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

pub fn clear_model_cache(provider: Option<&str>) {
    let mut cache = CACHE.lock().unwrap();
    match provider.filter(|provider| !provider.is_empty()) {
        Some(provider) => {
            cache.remove(provider);
        }
        None => cache.clear(),
    }
}

pub fn format_context(tokens: Option<f64>) -> String {
    let Some(tokens) = tokens.filter(|tokens| tokens.is_finite() && *tokens > 0.0) else {
        return String::new();
    };
    if tokens >= 1_000_000.0 {
        format!("{}M", (tokens / 1_000_000.0).round())
    } else if tokens >= 1000.0 {
        format!("{}K", (tokens / 1000.0).round())
    } else if tokens < 1e-6 {
        format!("{tokens:e}")
    } else {
        tokens.to_string()
    }
}

pub async fn list_models(provider: &str, env: &Env, options: CatalogOptions) -> Catalog {
    if !options.refresh
        && let Some((until, catalog)) = CACHE.lock().unwrap().get(provider)
        && *until > Instant::now()
    {
        return catalog.clone();
    }

    let curated = CURATED_MODELS
        .iter()
        .find_map(|&(name, ids)| (name == provider).then_some(ids));
    let result = match curated {
        Some(_) => fetch_models(provider, env, options.timeout)
            .await
            .and_then(|models| {
                if models.is_empty() {
                    Err(Error::new("provider returned no models"))
                } else {
                    Ok(models)
                }
            }),
        None => Err(Error::new(format!(
            "Unknown provider: {}",
            env.redact(provider)
        ))),
    };
    let suggestions = curated.unwrap_or_default();
    let (mut models, source, error) = match result {
        Ok(mut models) => {
            let mut seen = HashSet::new();
            models.retain(|model| seen.insert(model.id.clone()));
            models.sort_by_cached_key(|model| {
                (
                    suggestions
                        .iter()
                        .position(|id| *id == model.id)
                        .unwrap_or(usize::MAX),
                    model.id.to_lowercase(),
                    model.id.clone(),
                )
            });
            (models, CatalogSource::Live, None)
        }
        Err(error) => (
            suggestions.iter().map(|id| Model::from_id(id)).collect(),
            CatalogSource::Curated,
            Some(error.message),
        ),
    };

    if source == CatalogSource::Live {
        for model in &mut models {
            model.id = env.redact(&model.id);
            model.label = env.redact(&model.label);
        }
    }
    let catalog = Catalog {
        provider: if curated.is_some() {
            provider.into()
        } else {
            env.redact(provider)
        },
        models,
        curated: suggestions.iter().map(|id| (*id).into()).collect(),
        default: default_model(provider).map(str::to_owned),
        source,
        error,
        fetched_at: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64,
    };
    if curated.is_some() {
        let ttl = if source == CatalogSource::Live {
            CACHE_TTL
        } else {
            ERROR_TTL
        };
        CACHE
            .lock()
            .unwrap()
            .insert(provider.into(), (Instant::now() + ttl, catalog.clone()));
    }
    catalog
}

async fn fetch_models(provider: &str, env: &Env, timeout: Duration) -> Result<Vec<Model>> {
    if provider == "gemini" {
        return fetch_gemini(env, timeout).await;
    }

    let (base, path, key) = match provider {
        "openai" => (
            &env.openai.base_url,
            "models",
            Some(api_key(
                env.openai.api_key.as_deref(),
                "OPENAI_API_KEY",
                "",
            )?),
        ),
        "opencode" => (
            &env.opencode.base_url,
            "models",
            Some(api_key(
                env.opencode.api_key.as_deref(),
                "OPENCODE_API_KEY",
                "",
            )?),
        ),
        "openrouter" => (
            &env.openrouter.base_url,
            "models",
            env.openrouter
                .api_key
                .as_deref()
                .filter(|key| !key.is_empty()),
        ),
        "ollama" if !env.ollama_url.is_empty() => (&env.ollama_url, "api/tags", None),
        "ollama" => return Err(Error::new("OLLAMA_URL is not set")),
        _ => {
            return Err(Error::new(format!(
                "Unknown provider: {}",
                env.redact(provider)
            )));
        }
    };
    let base = base.strip_suffix('/').unwrap_or(base);
    let mut request = client()?.get(format!("{base}/{path}"));
    if let Some(key) = key {
        request = authorize(request, false, key)?;
    }
    let data = request_json(request, env, None, Some(timeout)).await?;
    if provider == "ollama" {
        return Ok(items(&data["models"])
            .filter_map(|model| nonempty_string(&model["name"]))
            .map(Model::from_id)
            .collect());
    }

    let models: Vec<_> = items(&data["data"])
        .filter_map(|model| {
            let id = nonempty_string(&model["id"])?;
            if provider == "openrouter" {
                let modalities = model["architecture"]["output_modalities"].as_array();
                if modalities
                    .is_some_and(|values| !values.is_empty() && !values.iter().any(|v| v == "text"))
                {
                    return None;
                }
                return Some(Model::new(id, &model["name"], &model["context_length"]));
            }
            Some(Model::from_id(id))
        })
        .collect();

    if provider == "openai" {
        static TEXT: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r"(?i)^(gpt|o[1-9]|chatgpt|codex)").unwrap());
        static NON_TEXT: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(
            r"(?i)transcribe|tts|audio|realtime|whisper|embedding|moderation|image|dall-e|sora|search|computer-use",
        ).unwrap()
        });
        let chat: Vec<_> = models
            .iter()
            .filter(|model| TEXT.is_match(&model.id) && !NON_TEXT.is_match(&model.id))
            .cloned()
            .collect();
        if !chat.is_empty() {
            return Ok(chat);
        }
    }
    Ok(models)
}

async fn fetch_gemini(env: &Env, timeout: Duration) -> Result<Vec<Model>> {
    static NON_TEXT: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
        r"embedding|^aqa$|^imagen|^veo-|^lyria|nano-banana|-tts$|-image(-|$)|transcribe|native-audio|-live(-|$)",
    ).unwrap()
    });
    let key = api_key(env.gemini.api_key.as_deref(), "GEMINI_API_KEY", "")?;
    let url = format!("{}/models", env.gemini.base_url.trim_end_matches('/'));
    let mut models = Vec::new();
    let mut page_token: Option<String> = None;

    for _ in 0..5 {
        let mut request = client()?.get(&url).query(&[("pageSize", "200")]);
        if let Some(token) = page_token.as_deref() {
            request = request.query(&[("pageToken", token)]);
        }
        let request = authorize(request, true, key)?;
        let data = request_json(request, env, None, Some(timeout)).await?;
        models.extend(items(&data["models"]).filter_map(|model| {
            if !items(&model["supportedGenerationMethods"])
                .any(|method| method == "generateContent")
            {
                return None;
            }
            let id = model["name"].as_str()?;
            let id = id.strip_prefix("models/").unwrap_or(id);
            if id.is_empty() || NON_TEXT.is_match(id) {
                return None;
            }
            Some(Model::new(
                id,
                &model["displayName"],
                &model["inputTokenLimit"],
            ))
        }));
        let Some(token) = nonempty_string(&data["nextPageToken"]) else {
            break;
        };
        if env.redact(token) != token {
            return Err(Error::new("Gemini returned an invalid page token"));
        }
        page_token = Some(token.into());
    }
    Ok(models)
}

fn nonempty_string(value: &Value) -> Option<&str> {
    value.as_str().filter(|value| !value.is_empty())
}

fn items(value: &Value) -> impl Iterator<Item = &Value> {
    value.as_array().into_iter().flatten()
}

pub fn search_models<'a>(models: &'a [Model], query: &str, limit: usize) -> Vec<&'a Model> {
    let query = trim_js(query).to_lowercase();
    if query.is_empty() {
        return models.iter().take(limit).collect();
    }
    let tokens: Vec<_> = query
        .split(is_js_whitespace)
        .filter(|token| !token.is_empty())
        .collect();
    let mut matches: Vec<_> = models
        .iter()
        .filter_map(|model| {
            let id = model.id.to_lowercase();
            let haystack = format!("{id} {}", model.label.to_lowercase());
            tokens
                .iter()
                .all(|token| haystack.contains(token))
                .then(|| {
                    let score = if id == query {
                        0
                    } else if id.starts_with(&query) {
                        1
                    } else if id.contains(&query) {
                        2
                    } else {
                        3
                    };
                    (score, model)
                })
        })
        .collect();
    matches.sort_by_key(|(score, _)| *score);
    matches
        .into_iter()
        .take(limit)
        .map(|(_, model)| model)
        .collect()
}

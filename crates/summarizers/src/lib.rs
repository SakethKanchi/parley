mod errors;
mod models;
mod notes;
mod providers;

use std::{fmt, sync::Mutex};

use async_trait::async_trait;
use serde_json::{Value, json};

pub use errors::{Error, Result, describe_summarizer_error, is_retryable};
pub use models::{
    CATALOG_PROVIDERS, CURATED_MODELS, Catalog, CatalogOptions, CatalogSource, DEFAULT_MODELS,
    Model, clear_model_cache, format_context, list_models, search_models,
};
pub use notes::{
    LANGUAGE_CODES, LANGUAGES, Language, Meta, Notes, SUMMARY_LANGUAGE_VALUES, SUMMARY_PROMPT,
    build_ask_prompt, empty_notes, normalize_notes, parse_gemini_notes, resolve_summary_language,
    summary_language_instruction, summary_prompt,
};
pub use providers::{Gemini, Ollama, OpenAi, OpenCode, OpenRouter};

pub const SUPPORTED_PROVIDERS: &[&str] = &["gemini", "ollama", "openai", "opencode", "openrouter"];

#[derive(Clone)]
pub struct ProviderConfig {
    pub base_url: String,
    pub api_key: Option<String>,
}

impl fmt::Debug for ProviderConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProviderConfig")
            .field("base_url", &"[redacted]")
            .field("api_key", &"[redacted]")
            .finish()
    }
}

#[derive(Clone)]
pub struct Env {
    pub gemini: ProviderConfig,
    pub openai: ProviderConfig,
    pub opencode: ProviderConfig,
    pub openrouter: ProviderConfig,
    pub ollama_url: String,
}

impl fmt::Debug for Env {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Env")
            .field("endpoints", &"[redacted]")
            .finish()
    }
}

impl Default for Env {
    fn default() -> Self {
        fn endpoint(base_url: &str) -> ProviderConfig {
            ProviderConfig {
                base_url: base_url.into(),
                api_key: None,
            }
        }

        Self {
            gemini: endpoint("https://generativelanguage.googleapis.com/v1beta"),
            openai: endpoint("https://api.openai.com/v1"),
            opencode: endpoint("https://opencode.ai/zen/go/v1"),
            openrouter: endpoint("https://openrouter.ai/api/v1"),
            ollama_url: "http://127.0.0.1:11434".into(),
        }
    }
}

impl Env {
    fn redact(&self, mut text: &str) -> String {
        let keys = [
            &self.gemini.api_key,
            &self.openai.api_key,
            &self.opencode.api_key,
            &self.openrouter.api_key,
        ];
        let mut out = String::new();
        while let Some((index, len)) = keys
            .iter()
            .filter_map(|key| key.as_deref().filter(|key| !key.is_empty()))
            .filter_map(|key| text.find(key).map(|index| (index, key.len())))
            .min_by_key(|&(index, len)| (index, std::cmp::Reverse(len)))
        {
            out.push_str(&text[..index]);
            out.push_str("[redacted]");
            text = &text[index + len..];
        }
        out.push_str(text);
        out
    }
}

#[derive(Clone, Debug, Default)]
pub struct Config {
    pub summarizer_provider: String,
    pub summarizer_model: Option<String>,
    pub summarizer_fallback_provider: Option<String>,
    pub summarizer_fallback_model: Option<String>,
}

#[async_trait]
pub trait Summarizer: fmt::Debug + Send + Sync {
    async fn summarize(&self, transcript: &str, meta: &Meta) -> Result<Notes>;
    async fn ask(&self, prompt: &str) -> Result<String>;
    fn last_used(&self) -> Option<String> {
        None
    }
}

pub fn create_adapter(
    provider: &str,
    model: Option<&str>,
    env: &Env,
) -> Result<Box<dyn Summarizer>> {
    match provider {
        "fake" => Ok(Box::new(Fake::default())),
        "gemini" => Ok(Box::new(Gemini::new(model, env)?)),
        "ollama" => Ok(Box::new(Ollama::new(model, env))),
        "openai" => Ok(Box::new(OpenAi::new(model, env)?)),
        "opencode" => Ok(Box::new(OpenCode::new(
            model
                .filter(|model| !model.is_empty())
                .or_else(|| models::default_model(provider)),
            env,
        )?)),
        "openrouter" => Ok(Box::new(OpenRouter::new(
            model
                .filter(|model| !model.is_empty())
                .or_else(|| models::default_model(provider)),
            env,
        )?)),
        _ => Err(Error::new(
            env.redact(&format!("Unknown summarizer provider: {provider}")),
        )),
    }
}

pub fn get_summarizer(cfg: &Config, env: &Env) -> Result<Box<dyn Summarizer>> {
    let provider = &cfg.summarizer_provider;
    let model = cfg.summarizer_model.as_deref();
    let primary = create_adapter(provider, model, env)?;
    let Some(fallback_provider) = cfg
        .summarizer_fallback_provider
        .as_deref()
        .filter(|name| !name.is_empty())
    else {
        return Ok(primary);
    };
    let fallback_model = cfg.summarizer_fallback_model.as_deref();
    if provider == fallback_provider
        && model.unwrap_or_default() == fallback_model.unwrap_or_default()
    {
        return Ok(primary);
    }
    Ok(Box::new(Fallback::new(
        primary,
        format!("{provider}:{}", model.unwrap_or_default()),
        fallback_provider,
        fallback_model,
        env,
    )))
}

#[derive(Debug, Default)]
pub struct Fake {
    pub canned: Option<Value>,
    pub canned_answer: Option<String>,
}

#[async_trait]
impl Summarizer for Fake {
    async fn summarize(&self, _transcript: &str, _meta: &Meta) -> Result<Notes> {
        let default_notes = || {
            json!({
                "tldr": "Fake summary.",
                "topics": [{ "title": "Topic", "points": ["point"] }],
                "decisions": ["decided x"],
                "openQuestions": ["q?"],
                "actionItems": [{ "assignee": "Alice", "task": "do thing" }],
            })
        };
        let canned = self.canned.as_ref().filter(|value| match value {
            Value::Null => false,
            Value::Bool(value) => *value,
            Value::Number(value) => value.as_f64() != Some(0.0),
            Value::String(value) => !value.is_empty(),
            _ => true,
        });
        Ok(match canned {
            Some(notes) => normalize_notes(notes),
            None => normalize_notes(&default_notes()),
        })
    }

    async fn ask(&self, prompt: &str) -> Result<String> {
        Ok(
            match self
                .canned_answer
                .as_deref()
                .filter(|answer| !answer.is_empty())
            {
                Some(answer) => answer.into(),
                None => format!("Fake answer ({} chars).", prompt.encode_utf16().count()),
            },
        )
    }
}

pub struct Fallback {
    primary: Box<dyn Summarizer>,
    primary_label: String,
    fallback_label: String,
    fallback_provider: String,
    fallback_model: Option<String>,
    env: Env,
    last_used: Mutex<String>,
}

impl fmt::Debug for Fallback {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Fallback")
            .field("primary", &self.primary_label)
            .field("fallback", &self.fallback_label)
            .field("env", &self.env)
            .finish()
    }
}

impl Fallback {
    fn new(
        primary: Box<dyn Summarizer>,
        primary_label: String,
        fallback_provider: &str,
        fallback_model: Option<&str>,
        env: &Env,
    ) -> Self {
        let primary_label = env.redact(&primary_label);
        Self {
            primary,
            last_used: Mutex::new(primary_label.clone()),
            primary_label,
            fallback_label: env.redact(&format!(
                "{fallback_provider}:{}",
                fallback_model.unwrap_or_default()
            )),
            fallback_provider: fallback_provider.into(),
            fallback_model: fallback_model.map(str::to_owned),
            env: env.clone(),
        }
    }

    async fn run<T, F>(
        &self,
        primary: impl Future<Output = Result<T>>,
        run_fallback: impl FnOnce(Box<dyn Summarizer>) -> F,
    ) -> Result<T>
    where
        F: Future<Output = Result<T>>,
    {
        let mut primary_error = match primary.await {
            Ok(output) => {
                *self.last_used.lock().unwrap() = self.primary_label.clone();
                return Ok(output);
            }
            Err(error) => error,
        };
        let primary_reason = describe_summarizer_error(&primary_error, &self.primary_label);
        let fallback_label = &self.fallback_label;
        let fallback = match create_adapter(
            &self.fallback_provider,
            self.fallback_model.as_deref(),
            &self.env,
        ) {
            Ok(fallback) => fallback,
            Err(error) => {
                primary_error.user_message = Some(format!(
                    "{primary_reason} Fallback {fallback_label} is unavailable: {error}"
                ));
                return Err(primary_error);
            }
        };
        tracing::warn!(
            "[summarizer] {} failed ({}) — falling back to {fallback_label}",
            self.primary_label,
            primary_error
        );
        match run_fallback(fallback).await {
            Ok(output) => {
                *self.last_used.lock().unwrap() = fallback_label.clone();
                Ok(output)
            }
            Err(mut fallback_error) => {
                let fallback_reason = describe_summarizer_error(&fallback_error, fallback_label);
                fallback_error.user_message = Some(format!(
                    "Both summarizers failed. {} — {primary_reason} Then {fallback_label} — {fallback_reason}",
                    self.primary_label,
                ));
                fallback_error.primary_error = Some(Box::new(primary_error));
                Err(fallback_error)
            }
        }
    }
}

#[async_trait]
impl Summarizer for Fallback {
    async fn summarize(&self, transcript: &str, meta: &Meta) -> Result<Notes> {
        self.run(
            self.primary.summarize(transcript, meta),
            |adapter| async move { adapter.summarize(transcript, meta).await },
        )
        .await
    }

    async fn ask(&self, prompt: &str) -> Result<String> {
        self.run(self.primary.ask(prompt), |adapter| async move {
            adapter.ask(prompt).await
        })
        .await
    }

    fn last_used(&self) -> Option<String> {
        Some(self.last_used.lock().unwrap().clone())
    }
}

pub async fn ask_meeting(
    cfg: &Config,
    env: &Env,
    question: &str,
    transcript: &str,
    meta: &Meta,
) -> Result<String> {
    get_summarizer(cfg, env)?
        .ask(&build_ask_prompt(question, transcript, meta))
        .await
}

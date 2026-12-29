mod catalog;
pub mod commands;
pub mod javascript;

use serde::Serialize;
use serde_json::{Map, Value};
use stt_client::{STT_PROVIDERS, SttEnv, stt_provider_ready, whisper_model_status};
use summarizers::{
    DEFAULT_MODELS, Env, LANGUAGE_CODES, SUMMARY_LANGUAGE_VALUES, SUPPORTED_PROVIDERS,
};

pub use catalog::{COMMAND_CATALOG, Command};
pub use stt_client::available_stt_providers;

use javascript::{js_string, js_trim, js_truthy};

pub fn provider_label(provider: &str) -> &str {
    match provider {
        "gemini" => "Gemini",
        "openai" => "OpenAI",
        "ollama" => "Ollama",
        "opencode" => "OpenCode",
        "openrouter" => "OpenRouter",
        _ => provider,
    }
}

#[derive(Debug, Serialize)]
pub struct AvailableProvider {
    pub provider: &'static str,
    pub ok: bool,
    pub missing: &'static str,
}

fn provider_status(provider: &'static str, env: &Env) -> AvailableProvider {
    let (value, missing) = match provider {
        "gemini" => (env.gemini.api_key.as_deref(), "GEMINI_API_KEY"),
        "openai" => (env.openai.api_key.as_deref(), "OPENAI_API_KEY"),
        "opencode" => (env.opencode.api_key.as_deref(), "OPENCODE_API_KEY"),
        "openrouter" => (env.openrouter.api_key.as_deref(), "OPENROUTER_API_KEY"),
        "ollama" => (Some(env.ollama_url.as_str()), "OLLAMA_URL"),
        _ => unreachable!("provider must be in SUPPORTED_PROVIDERS"),
    };
    AvailableProvider {
        provider,
        ok: value.is_some_and(|v| !v.is_empty()),
        missing,
    }
}

pub fn available_providers(env: &Env) -> Vec<AvailableProvider> {
    SUPPORTED_PROVIDERS
        .iter()
        .map(|p| provider_status(p, env))
        .collect()
}

fn check_provider(value: &Value, env: &Env, fallback: bool) -> Result<&'static str, String> {
    let kind = if fallback {
        "fallback provider"
    } else {
        "provider"
    };
    let choices = if fallback { ", none" } else { "" };
    let provider = SUPPORTED_PROVIDERS
        .iter()
        .copied()
        .find(|p| Some(*p) == value.as_str())
        .ok_or_else(|| {
            format!(
                "Unknown {kind} \"{}\". Use one of: {}{choices}.",
                js_string(value),
                SUPPORTED_PROVIDERS.join(", ")
            )
        })?;
    let status = provider_status(provider, env);
    if !status.ok {
        let suffix = if fallback { " as fallback" } else { "" };
        return Err(format!(
            "Cannot use {provider}{suffix}: {} is not set in .env.",
            status.missing
        ));
    }
    Ok(provider)
}

fn check_stt_model(model: &Value, provider: &str) -> Result<(), String> {
    let models = stt_models(provider);
    if provider != "sidecar" && !model.as_str().is_some_and(|m| models.contains(&m)) {
        return Err(format!(
            "Invalid {provider} model. Use one of: {}.",
            models.join(", ")
        ));
    }
    Ok(())
}

/// The model transcription would use, or an error if that Whisper model is not on disk.
fn installed_whisper_model<'a>(
    configured: Option<&'a str>,
    stt_env: &SttEnv<'_>,
) -> Result<Option<&'a str>, String> {
    match whisper_model_status(configured, stt_env.whisper_models_dir) {
        Some((model, false)) => Err(format!(
            "Cannot use whisper STT: download the Whisper model \"{model}\" first."
        )),
        status => Ok(status.map(|(model, _)| model)),
    }
}

fn stt_models(provider: &str) -> &'static [&'static str] {
    STT_PROVIDERS
        .iter()
        .find(|p| p.provider == provider)
        .map_or(&[], |p| p.models)
}

/// `currentSttProvider` and `currentSttModel` in `input` are the saved values, which the caller
/// adds so that the resulting provider and model can be checked together.
pub fn validate_setup(
    input: &Value,
    env: &Env,
    stt_env: &SttEnv<'_>,
) -> Result<Map<String, Value>, String> {
    let mut patch = Map::new();
    if let Some(provider) = input.get("provider") {
        patch.insert(
            "summarizerProvider".into(),
            check_provider(provider, env, false)?.into(),
        );
    }
    if js_truthy(&input["model"]) {
        patch.insert("summarizerModel".into(), input["model"].clone());
    }

    if let Some(fallback) = input.get("fallbackProvider") {
        let (provider, model) =
            if fallback.is_null() || matches!(fallback.as_str(), Some("" | "none")) {
                (Value::Null, Value::Null)
            } else {
                let provider = check_provider(fallback, env, true)?;
                let model = if js_truthy(&input["fallbackModel"]) {
                    input["fallbackModel"].clone()
                } else {
                    DEFAULT_MODELS
                        .iter()
                        .find(|(p, _)| *p == provider)
                        .map_or(Value::Null, |(_, m)| (*m).into())
                };
                (provider.into(), model)
            };
        patch.insert("summarizerFallbackProvider".into(), provider);
        patch.insert("summarizerFallbackModel".into(), model);
    } else if let Some(model) = input.get("fallbackModel") {
        patch.insert(
            "summarizerFallbackModel".into(),
            if js_truthy(model) {
                model.clone()
            } else {
                Value::Null
            },
        );
    }

    check_choice(
        input,
        &mut patch,
        "whisperModel",
        "whisperModel",
        "whisper model",
        STT_PROVIDERS[0].models,
    )?;

    let stt_model = input.get("sttModel").filter(|m| !m.is_null());
    if let Some(provider) = input.get("sttProvider") {
        let provider_name = provider
            .as_str()
            .filter(|p| STT_PROVIDERS.iter().any(|entry| entry.provider == *p))
            .ok_or_else(|| {
                let names = STT_PROVIDERS.each_ref().map(|p| p.provider);
                format!(
                    "Unknown STT provider \"{}\". Use one of: {}.",
                    js_string(provider),
                    names.join(", ")
                )
            })?;
        let status = stt_provider_ready(provider_name, stt_env);
        if !status.ok {
            return Err(match status.missing {
                Some(key) => format!("Cannot use {provider_name} STT: {key} is not set in .env."),
                None => format!("Cannot use {provider_name} STT: download a Whisper model first."),
            });
        }
        patch.insert("sttProvider".into(), provider.clone());
        let mut chosen = None;
        // The sidecar takes its model from `whisperModel`, so its `sttModel` stays as saved.
        if provider_name != "sidecar" {
            if let Some(model) = stt_model {
                check_stt_model(model, provider_name)?;
                patch.insert("sttModel".into(), model.clone());
                chosen = model.as_str();
            } else if let Some(saved) = input["currentSttModel"].as_str() {
                // An unchanged provider keeps custom ids of OpenAI-compatible endpoints.
                if input["currentSttProvider"] == provider_name
                    || stt_models(provider_name).contains(&saved)
                {
                    chosen = Some(saved);
                } else if let Some(default) = stt_models(provider_name).first() {
                    patch.insert("sttModel".into(), (*default).into());
                }
            }
        }
        if provider_name == "whisper" {
            // A model left over from another provider was dropped above.
            let chosen = chosen.filter(|model| stt_models(provider_name).contains(model));
            if let Some(model) = installed_whisper_model(chosen, stt_env)? {
                patch.insert("sttModel".into(), model.into());
            }
        }
    } else if let Some(model) = stt_model {
        let provider = input["currentSttProvider"].as_str().unwrap_or("sidecar");
        check_stt_model(model, provider)?;
        if provider == "whisper" {
            installed_whisper_model(model.as_str(), stt_env)?;
        }
        patch.insert("sttModel".into(), model.clone());
    }

    if let Some(channel) = input.get("notesChannelId") {
        patch.insert("notesChannelId".into(), channel.clone());
    }
    for field in ["useThread", "autoJoin"] {
        if let Some(value) = input.get(field) {
            patch.insert(field.into(), js_truthy(value).into());
        }
    }
    if let Some(channels) = input.get("autoJoinExcludedChannels") {
        let valid = channels.as_array().is_some_and(|ids| {
            ids.iter().all(|id| {
                id.as_str()
                    .is_some_and(|id| id.parse::<std::num::NonZeroU64>().is_ok())
            })
        });
        if !valid {
            return Err("Excluded voice channels must be a list of Discord channel IDs.".into());
        }
        patch.insert("autoJoinExcludedChannels".into(), channels.clone());
    }
    check_choice(
        input,
        &mut patch,
        "language",
        "language",
        "language",
        LANGUAGE_CODES,
    )?;
    check_choice(
        input,
        &mut patch,
        "summary_language",
        "summaryLanguage",
        "summary language",
        SUMMARY_LANGUAGE_VALUES,
    )?;

    if let Some(prompt) = input.get("summaryPrompt") {
        let value = if prompt.is_null() {
            Value::Null
        } else {
            let prompt = prompt
                .as_str()
                .map(js_trim)
                .filter(|p| !p.is_empty() && p.encode_utf16().count() <= 20_000)
                .ok_or("Summary prompt must be non-empty text of at most 20,000 characters.")?;
            prompt.into()
        };
        patch.insert("summaryPrompt".into(), value);
    }
    Ok(patch)
}

fn check_choice(
    input: &Value,
    patch: &mut Map<String, Value>,
    field: &str,
    key: &str,
    label: &str,
    values: &[&str],
) -> Result<(), String> {
    if let Some(value) = input.get(field) {
        if !value.as_str().is_some_and(|s| values.contains(&s)) {
            return Err(format!(
                "Invalid {label}. Use one of: {}.",
                values.join(", ")
            ));
        }
        patch.insert(key.into(), value.clone());
    }
    Ok(())
}

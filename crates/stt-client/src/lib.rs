mod controller;
mod local_models;
mod openai;
mod sidecar;
#[cfg(feature = "whisper")]
pub mod whisper;

use std::{
    fmt,
    path::{Path, PathBuf},
    sync::LazyLock,
};

use async_trait::async_trait;
use reqwest::StatusCode;
use serde::{Deserialize, Serialize};

pub use controller::{SidecarController, SidecarLease};
pub use local_models::{
    Languages, LocalModel, ModelDownload, ModelStatus, delete_model, download_model,
    list_model_status, local_model, local_models,
};
pub use openai::{OpenAiCompatibleTranscriber, normalize};
pub use sidecar::{SidecarTranscriber, use_sidecar_lease};

#[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Transcript {
    pub text: String,
    pub words: Vec<Word>,
    pub language: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub language_probability: Option<f64>,
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
pub struct Word {
    pub word: Option<String>,
    pub start: Option<f64>,
    pub end: Option<f64>,
}

#[derive(Default)]
pub struct TranscribeOptions<'a> {
    pub model: Option<&'a str>,
    pub language: Option<&'a str>,
}

#[async_trait]
pub trait Transcriber: fmt::Debug + Send + Sync {
    async fn transcribe(
        &self,
        wav: &Path,
        opts: TranscribeOptions<'_>,
    ) -> Result<Transcript, SttError>;
}

#[derive(Debug)]
pub struct SttError {
    message: String,
    status: Option<StatusCode>,
}

impl SttError {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            status: None,
        }
    }

    pub fn status(&self) -> Option<StatusCode> {
        self.status
    }
}

impl fmt::Display for SttError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for SttError {}

#[derive(Default)]
pub struct SttConfig<'a> {
    pub stt_provider: Option<&'a str>,
    pub whisper_model: Option<&'a str>,
    pub stt_model: Option<&'a str>,
}

#[derive(Default)]
pub struct SttEnv<'a> {
    pub stt_url: Option<&'a str>,
    pub openai_base_url: Option<&'a str>,
    pub openai_api_key: Option<&'a str>,
    pub whisper_models_dir: Option<&'a Path>,
}

impl fmt::Debug for SttEnv<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SttEnv").finish_non_exhaustive()
    }
}

pub struct SttProvider {
    pub provider: &'static str,
    pub label: &'static str,
    pub models: &'static [&'static str],
}

pub static STT_PROVIDERS: LazyLock<[SttProvider; 2 + cfg!(feature = "whisper") as usize]> =
    LazyLock::new(|| {
        [
            SttProvider {
                provider: "sidecar",
                label: "Local sidecar",
                models: local_models()
                    .iter()
                    .map(|model| model.id.as_str())
                    .collect::<Vec<_>>()
                    .leak(),
            },
            SttProvider {
                provider: "openai",
                label: "OpenAI (cloud)",
                models: &[
                    "whisper-1",
                    "gpt-transcribe",
                    "gpt-4o-transcribe",
                    "gpt-4o-mini-transcribe",
                ],
            },
            #[cfg(feature = "whisper")]
            SttProvider {
                provider: "whisper",
                label: "Local Whisper (built in)",
                models: whisper::WHISPER_MODELS
                    .iter()
                    .map(|model| model.id)
                    .collect::<Vec<_>>()
                    .leak(),
            },
        ]
    });

#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct SttProviderReadiness {
    pub ok: bool,
    pub missing: Option<&'static str>,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct AvailableSttProvider {
    pub provider: &'static str,
    pub label: &'static str,
    pub models: &'static [&'static str],
    pub ok: bool,
    pub missing: Option<&'static str>,
}

pub fn resolve_stt_model<'a>(cfg: &SttConfig<'a>, provider: Option<&str>) -> Option<&'a str> {
    let provider = nonempty(provider.or(cfg.stt_provider)).unwrap_or("sidecar");
    #[cfg(feature = "whisper")]
    if provider == "whisper" {
        return Some(selected_whisper_model(cfg.stt_model));
    }
    let configured = if provider == "sidecar" {
        cfg.whisper_model
    } else {
        cfg.stt_model
    };
    nonempty(configured).or_else(|| {
        STT_PROVIDERS
            .iter()
            .find(|entry| entry.provider == provider)
            .map(|entry| entry.models[0])
    })
}

pub fn stt_provider_ready(provider: &str, env: &SttEnv<'_>) -> SttProviderReadiness {
    #[cfg(feature = "whisper")]
    if provider == "whisper" {
        let ok = env
            .whisper_models_dir
            .is_some_and(whisper::has_installed_model);
        return SttProviderReadiness { ok, missing: None };
    }
    let (value, missing) = match provider {
        "sidecar" => (env.stt_url, Some("STT_URL")),
        "openai" => (env.openai_api_key, Some("OPENAI_API_KEY")),
        _ => (None, None),
    };
    SttProviderReadiness {
        ok: nonempty(value).is_some(),
        missing,
    }
}

pub fn whisper_models_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("models/whisper")
}

#[cfg(feature = "whisper")]
fn selected_whisper_model(configured: Option<&str>) -> &str {
    nonempty(configured).unwrap_or(whisper::DEFAULT_WHISPER_MODEL)
}

/// The selected Whisper model and whether it is installed. `None` means Whisper is not built in.
pub fn whisper_model_status<'a>(
    configured: Option<&'a str>,
    dir: Option<&Path>,
) -> Option<(&'a str, bool)> {
    #[cfg(feature = "whisper")]
    {
        let model = selected_whisper_model(configured);
        Some((
            model,
            dir.is_some_and(|dir| whisper::is_installed(dir, model)),
        ))
    }
    #[cfg(not(feature = "whisper"))]
    {
        let _ = (configured, dir);
        None
    }
}

pub fn available_stt_providers(env: &SttEnv<'_>) -> Vec<AvailableSttProvider> {
    STT_PROVIDERS
        .iter()
        .map(|entry| {
            let SttProviderReadiness { ok, missing } = stt_provider_ready(entry.provider, env);
            AvailableSttProvider {
                provider: entry.provider,
                label: entry.label,
                models: entry.models,
                ok,
                missing,
            }
        })
        .collect()
}

pub fn get_stt(cfg: &SttConfig<'_>, env: &SttEnv<'_>) -> Result<Box<dyn Transcriber>, SttError> {
    match nonempty(cfg.stt_provider).unwrap_or("sidecar") {
        "sidecar" => Ok(Box::new(SidecarTranscriber::new(env.stt_url)?)),
        "openai" => Ok(Box::new(OpenAiCompatibleTranscriber::new(
            nonempty(env.openai_base_url).unwrap_or("https://api.openai.com/v1"),
            env.openai_api_key,
            "OpenAI STT",
        )?)),
        #[cfg(feature = "whisper")]
        "whisper" => {
            let dir = env
                .whisper_models_dir
                .ok_or_else(|| SttError::new("Local Whisper models folder is not configured."))?;
            let model = selected_whisper_model(cfg.stt_model);
            Ok(Box::new(whisper::WhisperTranscriber::new(dir, model)?))
        }
        provider => {
            let provider = redact(provider, nonempty(env.openai_api_key));
            Err(SttError::new(format!("Unknown STT provider: {provider}")))
        }
    }
}

fn nonempty(value: Option<&str>) -> Option<&str> {
    value.filter(|value| !value.is_empty())
}

fn redact(text: &str, key: Option<&str>) -> String {
    match key {
        Some(key) => text.replace(key, "[redacted]"),
        None => text.to_owned(),
    }
}

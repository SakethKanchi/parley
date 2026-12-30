mod models;

use std::{
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};

use async_trait::async_trait;
use tokio::sync::Mutex;
use whisper_rs::{FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters};

use crate::{SttError, TranscribeOptions, Transcriber, Transcript, Word};

use models::require_model;
pub use models::{
    CancellationToken, DEFAULT_WHISPER_MODEL, WHISPER_MODELS, WhisperModel, download_whisper_model,
    list_whisper_models, remove_whisper_model, whisper_model,
};
pub(crate) use models::{has_installed_model, is_installed};

// Queue work before reserving a blocking thread and keep one model resident across a meeting's
// tracks. The model unloads after `IDLE_UNLOAD` without a transcription.
static LOADED: Mutex<Option<Loaded>> = Mutex::const_new(None);
static NEXT_USE: AtomicU64 = AtomicU64::new(0);
/// The sidecar's default `STT_IDLE_UNLOAD_SECONDS`.
const IDLE_UNLOAD: Duration = Duration::from_secs(600);

struct Loaded {
    path: PathBuf,
    context: WhisperContext,
    last_use: u64,
}

/// Drops the loaded model unless a transcription used it after `use_id`.
async fn unload_when_idle(use_id: u64, idle: Duration) {
    tokio::time::sleep(idle).await;
    let mut loaded = LOADED.lock().await;
    if loaded
        .as_ref()
        .is_some_and(|entry| entry.last_use == use_id)
    {
        *loaded = None;
    }
}

#[derive(Debug)]
pub struct WhisperTranscriber {
    dir: PathBuf,
    default_model: &'static WhisperModel,
    threads: i32,
}

impl WhisperTranscriber {
    /// Check that the selected model is installed. Model weights are loaded on first use.
    pub fn new(dir: &Path, id: &str) -> Result<Self, SttError> {
        let default_model = require_model(id)?;
        installed_path(dir, default_model)?;
        let threads = std::thread::available_parallelism().map_or(1, |n| n.get().min(8)) as i32;
        Ok(Self {
            dir: dir.to_owned(),
            default_model,
            threads,
        })
    }
}

fn installed_path(dir: &Path, model: &WhisperModel) -> Result<PathBuf, SttError> {
    model
        .installed_path(dir)
        .map_err(|error| SttError::new(format!("Could not find Whisper model: {error}")))?
        .ok_or_else(|| {
            SttError::new(format!(
                "Download the local Whisper model '{}' before transcribing.",
                model.id
            ))
        })
}

#[async_trait]
impl Transcriber for WhisperTranscriber {
    async fn transcribe(
        &self,
        wav: &Path,
        opts: TranscribeOptions<'_>,
    ) -> Result<Transcript, SttError> {
        let model = match opts.model.filter(|id| !id.is_empty()) {
            Some(id) => require_model(id)?,
            None => self.default_model,
        };
        let language = opts
            .language
            .filter(|lang| !matches!(*lang, "" | "auto"))
            .map(|lang| {
                (!lang.contains('\0'))
                    .then(|| whisper_rs::get_lang_id(lang))
                    .flatten()
                    .and_then(whisper_rs::get_lang_str)
                    .ok_or_else(|| SttError::new("Unknown Whisper transcription language."))
            })
            .transpose()?;
        let mut loaded = LOADED.lock().await;
        let dir = self.dir.clone();
        let wav = wav.to_owned();
        let threads = self.threads;
        let use_id = NEXT_USE.fetch_add(1, Ordering::Relaxed);
        let result = tokio::task::spawn_blocking(move || {
            let path = installed_path(&dir, model)?;
            let audio = read_audio(&wav)?;
            if audio.is_empty() {
                return Ok(Transcript::default());
            }
            if loaded.as_ref().is_none_or(|entry| entry.path != path) {
                *loaded = None;
                // The default uses the GPU only when a GPU backend is compiled in (Metal on macOS).
                let params = WhisperContextParameters::default();
                let context = WhisperContext::new_with_params(&path, params).map_err(|error| {
                    SttError::new(format!(
                        "Could not load Whisper model '{}': {error}",
                        model.id
                    ))
                })?;
                *loaded = Some(Loaded {
                    path,
                    context,
                    last_use: use_id,
                });
            }
            let entry = loaded.as_mut().unwrap();
            entry.last_use = use_id;
            decode(&entry.context, &audio, language, threads)
        })
        .await
        .map_err(|error| SttError::new(format!("Whisper transcription task failed: {error}")))?;
        tokio::spawn(unload_when_idle(use_id, IDLE_UNLOAD));
        result
    }
}

fn read_audio(path: &Path) -> Result<Vec<f32>, SttError> {
    let read_error = |error| SttError::new(format!("Could not read Whisper WAV: {error}"));
    let reader = hound::WavReader::open(path).map_err(read_error)?;
    let spec = reader.spec();
    if spec.sample_rate != 16_000
        || spec.channels != 1
        || spec.bits_per_sample != 16
        || spec.sample_format != hound::SampleFormat::Int
    {
        return Err(SttError::new(
            "Local Whisper requires 16 kHz mono 16-bit PCM WAV.",
        ));
    }
    reader
        .into_samples::<i16>()
        .map(|sample| {
            sample
                .map(|sample| f32::from(sample) / 32_768.0)
                .map_err(read_error)
        })
        .collect()
}

fn decode(
    context: &WhisperContext,
    audio: &[f32],
    language: Option<&str>,
    threads: i32,
) -> Result<Transcript, SttError> {
    let decode_error = |error| SttError::new(format!("Whisper transcription failed: {error}"));
    let mut state = context.create_state().map_err(decode_error)?;
    let (language, language_probability) = match language {
        Some(language) => (Some(language), None),
        None => {
            // Language detection uses the first 30 seconds plus the right half of the FFT window.
            let samples = audio.len().min(30 * 16_000 + 200);
            state
                .pcm_to_mel(&audio[..samples], threads as usize)
                .map_err(decode_error)?;
            let (id, probabilities) = state
                .lang_detect(0, threads as usize)
                .map_err(decode_error)?;
            (
                whisper_rs::get_lang_str(id),
                Some(f64::from(probabilities[id as usize])),
            )
        }
    };
    let mut params = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });
    params.set_n_threads(threads);
    params.set_language(language);
    params.set_print_progress(false);
    params.set_print_realtime(false);
    params.set_print_timestamps(false);
    // Whisper wraps segments at token-aligned word boundaries using a one-byte limit.
    params.set_token_timestamps(true);
    params.set_split_on_word(true);
    params.set_max_len(1);
    state.full(params, audio).map_err(decode_error)?;

    let mut out = Transcript {
        language: language.map(str::to_owned),
        language_probability,
        ..Transcript::default()
    };
    let duration = audio.len() as f64 / 16_000.0;
    for segment in state.as_iter() {
        let text = segment.to_str_lossy().map_err(decode_error)?;
        out.text.push_str(&text);
        let start = (segment.start_timestamp() as f64 / 100.0).clamp(0.0, duration);
        let end = (segment.end_timestamp() as f64 / 100.0).clamp(start, duration);
        out.words.extend(text.split_whitespace().map(|word| Word {
            word: Some(word.to_owned()),
            start: Some(start),
            end: Some(end),
        }));
    }
    out.text = out.text.trim().to_owned();
    Ok(out)
}

#[cfg(test)]
mod tests;

use std::{
    fs, io,
    path::{Path, PathBuf},
    time::Duration,
};

use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;
pub use tokio_util::sync::CancellationToken;

use crate::SttError;

pub const DEFAULT_WHISPER_MODEL: &str = "small-q8_0";
const MODEL_URL: &str = "https://huggingface.co/ggerganov/whisper.cpp/resolve/main";

#[derive(Debug, PartialEq, Eq)]
pub struct WhisperModel {
    pub id: &'static str,
    pub file_name: &'static str,
    pub size_bytes: u64,
    pub sha256: &'static str,
    pub description: &'static str,
}

impl WhisperModel {
    pub(super) fn installed_path(&self, dir: &Path) -> Result<Option<PathBuf>, io::Error> {
        let path = dir.join(self.file_name);
        match fs::symlink_metadata(&path) {
            Ok(meta) => Ok((meta.is_file() && meta.len() == self.size_bytes).then_some(path)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }
}

// Sizes and SHA-256 digests are the LFS metadata, not the Git blob IDs:
// https://huggingface.co/api/models/ggerganov/whisper.cpp/tree/main
pub static WHISPER_MODELS: &[WhisperModel] = &[
    WhisperModel {
        id: "tiny",
        file_name: "ggml-tiny.bin",
        size_bytes: 77_691_713,
        sha256: "be07e048e1e599ad46341c8d2a135645097a538221678b7acdd1b1919c6e1b21",
        description: "Fastest multilingual model, for basic transcription.",
    },
    WhisperModel {
        id: "tiny-q8_0",
        file_name: "ggml-tiny-q8_0.bin",
        size_bytes: 43_537_433,
        sha256: "c2085835d3f50733e2ff6e4b41ae8a2b8d8110461e18821b09a15c40c42d1cca",
        description: "8-bit Tiny uses the least disk space and memory.",
    },
    WhisperModel {
        id: "base",
        file_name: "ggml-base.bin",
        size_bytes: 147_951_465,
        sha256: "60ed5bc3dd14eea856493d334349b405782ddcaf0028d4b5df4088345fba2efe",
        description: "A fast multilingual model with better accuracy than Tiny.",
    },
    WhisperModel {
        id: "base-q8_0",
        file_name: "ggml-base-q8_0.bin",
        size_bytes: 81_768_585,
        sha256: "c577b9a86e7e048a0b7eada054f4dd79a56bbfa911fbdacf900ac5b567cbb7d9",
        description: "8-bit Base reduces disk and memory use.",
    },
    WhisperModel {
        id: "small",
        file_name: "ggml-small.bin",
        size_bytes: 487_601_967,
        sha256: "1be3a9b2063867b937e64e2ec7483364a79917e157fa98c5d94b5c1fffea987b",
        description: "A mid-size multilingual model for everyday transcription.",
    },
    WhisperModel {
        id: "small-q8_0",
        file_name: "ggml-small-q8_0.bin",
        size_bytes: 264_464_607,
        sha256: "49c8fb02b65e6049d5fa6c04f81f53b867b5ec9540406812c643f177317f779f",
        description: "8-bit Small balances transcription accuracy and memory use.",
    },
    WhisperModel {
        id: "medium",
        file_name: "ggml-medium.bin",
        size_bytes: 1_533_763_059,
        sha256: "6c14d5adee5f86394037b4e4e8b59f1673b6cee10e3cf0b11bbdbee79c156208",
        description: "Higher-accuracy multilingual transcription with more CPU and memory use.",
    },
    WhisperModel {
        id: "medium-q8_0",
        file_name: "ggml-medium-q8_0.bin",
        size_bytes: 823_369_779,
        sha256: "42a1ffcbe4167d224232443396968db4d02d4e8e87e213d3ee2e03095dea6502",
        description: "8-bit Medium reduces disk and memory use.",
    },
    WhisperModel {
        id: "large-v3-turbo",
        file_name: "ggml-large-v3-turbo.bin",
        size_bytes: 1_624_555_275,
        sha256: "1fc70f774d38eb169993ac391eea357ef47c88757ef72ee5943879b7e8e2bc69",
        description: "A high-accuracy model tuned for faster decoding than Large v3.",
    },
    WhisperModel {
        id: "large-v3-turbo-q8_0",
        file_name: "ggml-large-v3-turbo-q8_0.bin",
        size_bytes: 874_188_075,
        sha256: "317eb69c11673c9de1e1f0d459b253999804ec71ac4c23c17ecf5fbe24e259a1",
        description: "8-bit Large v3 Turbo reduces disk and memory use.",
    },
];

pub fn whisper_model(id: &str) -> Option<&'static WhisperModel> {
    WHISPER_MODELS.iter().find(|model| model.id == id)
}

/// Whether the named catalog model is on disk with the right size.
pub(crate) fn is_installed(dir: &Path, id: &str) -> bool {
    whisper_model(id)
        .is_some_and(|model| model.installed_path(dir).is_ok_and(|path| path.is_some()))
}

pub(crate) fn has_installed_model(dir: &Path) -> bool {
    WHISPER_MODELS
        .iter()
        .any(|model| model.installed_path(dir).is_ok_and(|path| path.is_some()))
}

pub(super) fn require_model(id: &str) -> Result<&'static WhisperModel, SttError> {
    whisper_model(id).ok_or_else(|| SttError::new("Unknown local Whisper model."))
}

/// List installed catalog models. Temporary and wrong-sized files are not installed.
pub fn list_whisper_models(dir: &Path) -> io::Result<Vec<&'static WhisperModel>> {
    let mut installed = Vec::new();
    for model in WHISPER_MODELS {
        if model.installed_path(dir)?.is_some() {
            installed.push(model);
        }
    }
    Ok(installed)
}

/// Remove the named catalog model. A missing file is already removed.
pub fn remove_whisper_model(dir: &Path, id: &str) -> Result<(), SttError> {
    let path = dir.join(require_model(id)?.file_name);
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(SttError::new(format!(
            "Could not remove Whisper model: {error}"
        ))),
    }
}

/// Marks a `.part` file as being written for the life of the guard, so two downloads of one
/// model never write the same file.
struct ActiveDownload(PathBuf);

static ACTIVE_DOWNLOADS: std::sync::Mutex<Vec<PathBuf>> = std::sync::Mutex::new(Vec::new());

impl ActiveDownload {
    fn claim(partial_path: &Path) -> Result<Self, SttError> {
        let mut active = ACTIVE_DOWNLOADS.lock().unwrap();
        if active.iter().any(|path| path == partial_path) {
            return Err(SttError::new("This Whisper model is already downloading."));
        }
        active.push(partial_path.to_owned());
        Ok(Self(partial_path.to_owned()))
    }
}

impl Drop for ActiveDownload {
    fn drop(&mut self) {
        ACTIVE_DOWNLOADS
            .lock()
            .unwrap()
            .retain(|path| *path != self.0);
    }
}

/// Download a catalog model. Progress reports (bytes written, expected bytes).
/// The model becomes visible only after the download returns success.
pub async fn download_whisper_model(
    dir: &Path,
    id: &str,
    cancel: &CancellationToken,
    progress: impl FnMut(u64, u64) + Send,
) -> Result<(), SttError> {
    let model = require_model(id)?;
    download_from(
        dir,
        model,
        &format!("{MODEL_URL}/{}", model.file_name),
        cancel,
        progress,
    )
    .await
}

struct PartialFile(Option<PathBuf>);

impl Drop for PartialFile {
    fn drop(&mut self) {
        if let Some(path) = &self.0 {
            let _ = fs::remove_file(path);
        }
    }
}

pub(super) async fn download_from(
    dir: &Path,
    model: &WhisperModel,
    url: &str,
    cancel: &CancellationToken,
    mut progress: impl FnMut(u64, u64),
) -> Result<(), SttError> {
    let io_error = |error| SttError::new(format!("Could not save Whisper model: {error}"));
    let request_error = |error: reqwest::Error| {
        SttError::new(format!(
            "Whisper model download failed: {}",
            error.without_url()
        ))
    };
    let cancelled = || SttError::new("Whisper model download cancelled.");
    let client = reqwest::Client::builder()
        .read_timeout(Duration::from_secs(30))
        .build()
        .map_err(request_error)?;
    let mut response = cancel
        .run_until_cancelled(client.get(url).send())
        .await
        .ok_or_else(cancelled)?
        .and_then(reqwest::Response::error_for_status)
        .map_err(request_error)?;
    if response
        .content_length()
        .is_some_and(|len| len != model.size_bytes)
    {
        return Err(SttError::new("Whisper model download has the wrong size."));
    }
    tokio::fs::create_dir_all(dir).await.map_err(io_error)?;
    let path = dir.join(model.file_name);
    let partial_path = dir.join(format!("{}.part", model.file_name));
    let _active = ActiveDownload::claim(&partial_path)?;
    // Only this process downloads this model now, so a leftover `.part` is from a crash.
    // Open with the guard in one operation so dropping the future cannot orphan a created file.
    let file = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(&partial_path)
        .map_err(io_error)?;
    let mut partial = PartialFile(Some(partial_path));
    let mut file = tokio::fs::File::from_std(file);
    let mut hasher = Sha256::new();
    let mut done = 0;
    progress(done, model.size_bytes);
    loop {
        let chunk = tokio::select! {
            biased;
            () = cancel.cancelled() => return Err(cancelled()),
            result = response.chunk() => result.map_err(request_error)?,
        };
        let Some(chunk) = chunk else {
            break;
        };
        done += chunk.len() as u64;
        if done > model.size_bytes {
            return Err(SttError::new("Whisper model download has the wrong size."));
        }
        file.write_all(&chunk).await.map_err(io_error)?;
        hasher.update(&chunk);
        progress(done, model.size_bytes);
    }
    if done != model.size_bytes {
        return Err(SttError::new("Whisper model download has the wrong size."));
    }
    if format!("{:x}", hasher.finalize()) != model.sha256 {
        return Err(SttError::new(
            "Whisper model download failed SHA-256 verification.",
        ));
    }
    file.flush().await.map_err(io_error)?;
    file.sync_all().await.map_err(io_error)?;
    drop(file);
    if cancel.is_cancelled() {
        return Err(cancelled());
    }
    fs::rename(partial.0.as_ref().unwrap(), path).map_err(io_error)?;
    partial.0 = None;
    Ok(())
}

use std::{
    fmt,
    path::Path,
    sync::{Arc, Mutex, Weak},
    time::Duration,
};

use async_trait::async_trait;
use reqwest::{
    Client,
    multipart::{Form, Part},
};

use crate::{SidecarController, SttError, TranscribeOptions, Transcriber, Transcript, nonempty};

pub(crate) const DEFAULT_URL: &str = "http://127.0.0.1:8000";
const TIMEOUT: Duration = Duration::from_secs(600);
const BACKOFF: Duration = Duration::from_millis(500);

static CONTROLLER: Mutex<Weak<SidecarController>> = Mutex::new(Weak::new());

/// Register the bot's managed controller for transcribers created by `get_stt`.
pub fn use_sidecar_lease(controller: Option<&Arc<SidecarController>>) {
    *CONTROLLER.lock().unwrap() = controller.map(Arc::downgrade).unwrap_or_default();
}

pub(crate) fn http_client() -> Result<Client, reqwest::Error> {
    Client::builder()
        .no_proxy()
        .retry(reqwest::retry::never())
        .build()
}

pub struct SidecarTranscriber {
    client: Client,
    base_url: String,
    timeout: Duration,
}

impl SidecarTranscriber {
    pub fn new(base_url: Option<&str>) -> Result<Self, SttError> {
        let base_url = nonempty(base_url).unwrap_or(DEFAULT_URL);
        Ok(Self {
            client: http_client()
                .map_err(|_| SttError::new("STT sidecar: Could not initialize HTTP client."))?,
            base_url: base_url.trim_end_matches('/').to_owned(),
            timeout: TIMEOUT,
        })
    }

    async fn request(&self, form: Form) -> Result<Transcript, SttError> {
        let response = self
            .client
            .post(format!("{}/transcribe", self.base_url))
            .multipart(form)
            .timeout(self.timeout)
            .send()
            .await
            .map_err(request_error)?;
        let status = response.status();
        if !status.is_success() {
            return Err(SttError {
                message: format!("STT sidecar HTTP {}", status.as_u16()),
                status: Some(status),
            });
        }
        response.json().await.map_err(request_error)
    }
}

fn request_error(error: reqwest::Error) -> SttError {
    let message = if error.is_timeout() {
        "The operation timed out"
    } else if error.is_decode() {
        "Invalid transcription response."
    } else {
        "fetch failed"
    };
    SttError::new(message)
}

impl fmt::Debug for SidecarTranscriber {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SidecarTranscriber").finish_non_exhaustive()
    }
}

#[async_trait]
impl Transcriber for SidecarTranscriber {
    async fn transcribe(
        &self,
        wav: &Path,
        opts: TranscribeOptions<'_>,
    ) -> Result<Transcript, SttError> {
        let controller = CONTROLLER
            .lock()
            .unwrap()
            .upgrade()
            .filter(|controller| controller.managed() && controller.serves(&self.base_url));
        let _lease = match controller {
            Some(controller) => Some(controller.acquire().await?),
            None => None,
        };
        let read_audio = || async {
            tokio::fs::read(wav)
                .await
                .map_err(|err| SttError::new(format!("STT sidecar: Could not read audio: {err}")))
        };
        let bytes = read_audio().await?;
        let filename = wav
            .file_name()
            .expect("readable file has a name")
            .to_string_lossy();
        let model = nonempty(opts.model).unwrap_or("small");
        let language = nonempty(opts.language).unwrap_or("auto");
        let form = |bytes| {
            let file = Part::bytes(bytes)
                .file_name(filename.to_string())
                .mime_str("application/octet-stream")
                .expect("valid file MIME type");
            Form::new()
                .part("file", file)
                .text("model", model.to_owned())
                .text("language", language.to_owned())
        };

        let first = self.request(form(bytes)).await;
        if first
            .as_ref()
            .is_err_and(|err| !err.status().is_some_and(|status| status.is_client_error()))
        {
            tokio::time::sleep(BACKOFF).await;
            return self.request(form(read_audio().await?)).await;
        }
        first
    }
}

#[cfg(test)]
mod tests;

use std::{fmt, path::Path, time::Duration};

use async_trait::async_trait;
use reqwest::{
    Client, StatusCode,
    header::{AUTHORIZATION, HeaderValue},
    multipart::{Form, Part},
};
use serde_json::Value;

use crate::{SttError, TranscribeOptions, Transcriber, Transcript, Word, nonempty, redact};

const TIMEOUT: Duration = Duration::from_secs(120);

pub struct OpenAiCompatibleTranscriber {
    client: Client,
    url: String,
    api_key: Option<String>,
    label: String,
    timeout: Duration,
}

impl OpenAiCompatibleTranscriber {
    pub fn new(base_url: &str, api_key: Option<&str>, label: &str) -> Result<Self, SttError> {
        let api_key = nonempty(api_key);
        let label = redact(label, api_key);
        let client = Client::builder()
            .retry(reqwest::retry::never())
            .build()
            .map_err(|_| SttError::new(format!("{label}: Could not initialize HTTP client.")))?;
        Ok(Self {
            client,
            url: format!("{}/audio/transcriptions", base_url.trim_end_matches('/')),
            api_key: api_key.map(str::to_owned),
            label,
            timeout: TIMEOUT,
        })
    }

    async fn request(
        &self,
        form: Form,
        authorization: HeaderValue,
        key: &str,
    ) -> Result<Transcript, SttError> {
        let response = self
            .client
            .post(&self.url)
            .header(AUTHORIZATION, authorization)
            .multipart(form)
            .timeout(self.timeout)
            .send()
            .await
            .map_err(|err| self.request_error(&err))?;
        let status = response.status();
        if !status.is_success() {
            let body = response.text().await.unwrap_or_default();
            let preview = redact(&body, Some(key))
                .chars()
                .take(200)
                .collect::<String>();
            let mut message = format!("{} HTTP {}", self.label, status.as_u16());
            if !preview.is_empty() {
                message.push_str(": ");
                message.push_str(&preview);
            }
            return Err(SttError {
                message,
                status: Some(status),
            });
        }

        let body = response
            .json()
            .await
            .map_err(|err| self.request_error(&err))?;
        Ok(normalize_with(&body, |text| redact(text, Some(key))))
    }

    fn request_error(&self, err: &reqwest::Error) -> SttError {
        // Transport errors can include request URLs. Keep only the error category.
        let message = if err.is_timeout() {
            "The operation timed out."
        } else if err.is_decode() {
            "Invalid transcription response."
        } else {
            "Transcription request failed."
        };
        SttError::new(format!("{}: {message}", self.label))
    }
}

impl fmt::Debug for OpenAiCompatibleTranscriber {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OpenAiCompatibleTranscriber")
            .finish_non_exhaustive()
    }
}

#[async_trait]
impl Transcriber for OpenAiCompatibleTranscriber {
    async fn transcribe(
        &self,
        wav: &Path,
        opts: TranscribeOptions<'_>,
    ) -> Result<Transcript, SttError> {
        let key = self
            .api_key
            .as_deref()
            .ok_or_else(|| SttError::new(format!("{}: API key is not set.", self.label)))?;
        let mut authorization = HeaderValue::from_str(&format!("Bearer {key}"))
            .map_err(|_| SttError::new(format!("{}: Invalid API key.", self.label)))?;
        authorization.set_sensitive(true);

        let read_audio = || async {
            tokio::fs::read(wav).await.map_err(|err| {
                SttError::new(format!("{}: Could not read audio: {err}", self.label))
            })
        };
        let bytes = read_audio().await?;
        let filename = wav
            .file_name()
            .expect("readable file has a name")
            .to_string_lossy();
        let model = nonempty(opts.model).unwrap_or("whisper-1");
        let gpt_transcribe = model == "gpt-transcribe";
        let json_only = gpt_transcribe
            || ["gpt-4o-transcribe", "gpt-4o-mini-transcribe"]
                .iter()
                .any(|prefix| {
                    model
                        .strip_prefix(prefix)
                        .is_some_and(|suffix| suffix.is_empty() || suffix.starts_with('-'))
                });
        let make_form = |bytes| {
            let file = Part::bytes(bytes)
                .file_name(filename.to_string())
                .mime_str("application/octet-stream")
                .expect("valid file MIME type");
            let mut form = Form::new()
                .part("file", file)
                .text("model", model.to_owned())
                .text(
                    "response_format",
                    if json_only { "json" } else { "verbose_json" },
                );
            if !json_only {
                form = form.text("timestamp_granularities[]", "word");
            }
            if let Some(language) = nonempty(opts.language).filter(|language| *language != "auto") {
                let field = if gpt_transcribe {
                    "languages[]"
                } else {
                    "language"
                };
                form = form.text(field, language.to_owned());
            }
            form
        };

        let first = self
            .request(make_form(bytes), authorization.clone(), key)
            .await;
        if first.as_ref().is_err_and(|err| {
            err.status().is_none_or(|status| {
                !status.is_client_error()
                    || matches!(
                        status,
                        StatusCode::REQUEST_TIMEOUT | StatusCode::TOO_MANY_REQUESTS
                    )
            })
        }) {
            return self
                .request(make_form(read_audio().await?), authorization, key)
                .await;
        }
        first
    }
}

pub fn normalize(body: &Value) -> Transcript {
    normalize_with(body, str::to_owned)
}

fn normalize_with(body: &Value, text: impl Fn(&str) -> String) -> Transcript {
    let word = |entry: &Value, field: &str| Word {
        word: entry[field].as_str().map(&text),
        start: entry["start"].as_f64(),
        end: entry["end"].as_f64(),
    };
    let words = match body["words"].as_array().filter(|words| !words.is_empty()) {
        Some(words) => words.iter().map(|entry| word(entry, "word")).collect(),
        None => body["segments"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|entry| entry["end"].is_number())
            .map(|entry| word(entry, "text"))
            .collect(),
    };
    Transcript {
        text: text(body["text"].as_str().unwrap_or_default().trim()),
        words,
        language: body["language"]
            .as_str()
            .or_else(|| body["languages"][0]["code"].as_str())
            .map(&text),
        language_probability: None,
    }
}

#[cfg(test)]
mod tests;

use std::{fmt, time::Duration};

use crate::notes::trim_js;

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug)]
pub struct Error {
    pub status: Option<u16>,
    pub message: String,
    pub user_message: Option<String>,
    pub primary_error: Option<Box<Error>>,
}

impl Error {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            status: None,
            message: message.into(),
            user_message: None,
            primary_error: None,
        }
    }

    pub fn http(provider: &str, status: u16, body: &str) -> Self {
        Self {
            status: Some(status),
            ..Self::new(http_message(&format!("{provider} "), status, body, 200))
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Error {}

pub fn is_retryable(error: &Error) -> bool {
    matches!(error.status, Some(500 | 502 | 503 | 504))
}

pub fn describe_summarizer_error(error: &Error, provider: &str) -> String {
    let raw = if error.message.is_empty() {
        "Error"
    } else {
        trim_js(&error.message)
    };
    match error.status {
        Some(status @ (401 | 403)) => {
            let said = if raw.is_empty() {
                String::new()
            } else {
                format!(" Provider said: {raw}")
            };
            format!(
                "Authentication failed ({status}). The {provider} API key is invalid or lacks access — check the key in .env.{said}"
            )
        }
        Some(429) => format!(
            "Quota or rate limit hit (429) on {provider}. You may be out of API credits, or requests are going too fast — check your provider's billing/quota."
        ),
        Some(status @ (500 | 502 | 503 | 504)) => format!(
            "{provider} is temporarily overloaded ({status}). This is usually short-lived; it was retried but still failed — try again later."
        ),
        Some(400) => {
            let reason = if raw.is_empty() {
                String::new()
            } else {
                format!(": {raw}")
            };
            format!("{provider} rejected the request (400){reason}.")
        }
        _ if raw.is_empty() => format!("Unknown error from {provider}."),
        _ => raw.into(),
    }
}

pub(crate) fn http_message(prefix: &str, status: u16, body: &str, limit: usize) -> String {
    let mut out = format!("{prefix}HTTP {status}");
    if !body.is_empty() {
        let mut units = 0;
        let end = body
            .char_indices()
            .find_map(|(index, ch)| {
                units += ch.len_utf16();
                (units > limit).then_some(index)
            })
            .unwrap_or(body.len());
        out.push_str(": ");
        out.push_str(&body[..end]);
    }
    out
}

pub(crate) async fn with_retry<T, F: Future<Output = Result<T>>>(
    mut operation: impl FnMut() -> F,
) -> Result<T> {
    for backoff in [800, 1600, 3200] {
        match operation().await {
            Err(error) if is_retryable(&error) => {
                tokio::time::sleep(Duration::from_millis(backoff)).await
            }
            result => return result,
        }
    }
    operation().await
}

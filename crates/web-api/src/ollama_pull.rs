use std::{sync::LazyLock, time::Duration};

use reqwest::{Client, Response, redirect::Policy};
use serde_json::{Value, json};

use crate::{AppState, Error, Result};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum PullState {
    Downloading(Option<u8>),
    Complete,
    Failed,
}

#[derive(Clone)]
pub(crate) struct Pull {
    pub(crate) model: String,
    pub(crate) state: PullState,
}

pub(crate) fn start(state: &AppState, model: String) -> Result<()> {
    if model.is_empty()
        || model.chars().count() > 200
        || model
            .chars()
            .any(|ch| ch.is_whitespace() || ch.is_control())
    {
        return Err(Error::bad(
            "Enter a model name of up to 200 characters without spaces or control characters.",
        ));
    }
    static CLIENT: LazyLock<std::result::Result<Client, reqwest::Error>> = LazyLock::new(|| {
        Client::builder()
            .no_proxy()
            .redirect(Policy::none())
            .retry(reqwest::retry::never())
            .connect_timeout(Duration::from_secs(4))
            .read_timeout(Duration::from_secs(300))
            .build()
    });
    let mut url = {
        let env = state.env.read().map_err(|_| Error::internal())?;
        url::Url::parse(&env.summarizers.ollama_url)
            .ok()
            .filter(|url| matches!(url.scheme(), "http" | "https"))
            .ok_or_else(|| Error::bad("Configure the Ollama URL before pulling a model."))?
    };
    url.path_segments_mut()
        .map_err(|_| Error::bad("Configure the Ollama URL before pulling a model."))?
        .pop_if_empty()
        .extend(["api", "pull"]);
    let request = CLIENT
        .as_ref()
        .map_err(|_| Error::internal())?
        .post(url)
        .json(&json!({"model": &model, "stream": true}));
    {
        let mut pull = state.ollama_pull.lock().unwrap();
        if pull.as_ref().is_some_and(|pull| pull.downloading()) {
            return Err(Error::new(
                axum::http::StatusCode::CONFLICT,
                "An Ollama pull is already running.",
            ));
        }
        *pull = Some(Pull {
            model,
            state: PullState::Downloading(None),
        });
    }
    let pull = state.ollama_pull.clone();
    tokio::spawn(async move {
        let update = |state| {
            if let Some(pull) = pull.lock().unwrap().as_mut() {
                pull.state = state;
            }
        };
        let success = match request.send().await {
            Ok(response) if response.status().is_success() => {
                read_progress(response, &update).await.unwrap_or(false)
            }
            _ => false,
        };
        if success {
            summarizers::clear_model_cache(Some("ollama"));
            update(PullState::Complete);
        } else {
            update(PullState::Failed);
        }
    });
    Ok(())
}

impl Pull {
    pub(crate) fn downloading(&self) -> bool {
        matches!(self.state, PullState::Downloading(_))
    }

    pub(crate) fn complete(&self) -> bool {
        self.state == PullState::Complete
    }

    pub(crate) fn progress(&self) -> Option<u8> {
        match self.state {
            PullState::Downloading(progress) => progress,
            _ => None,
        }
    }
}

async fn read_progress(
    mut response: Response,
    update: impl Fn(PullState),
) -> std::result::Result<bool, ()> {
    // HTTP chunks can split JSON records. Bound only the unfinished record, not the stream.
    const MAX_RECORD: usize = 64 * 1024;
    let mut pending = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| ())? {
        for part in chunk.split_inclusive(|&byte| byte == b'\n') {
            if part.len() > MAX_RECORD - pending.len() {
                return Err(());
            }
            if pending.is_empty() && part.ends_with(b"\n") {
                if record(part, &update)? {
                    return Ok(true);
                }
            } else {
                pending.extend_from_slice(part);
                if part.ends_with(b"\n") {
                    let complete = record(&pending, &update)?;
                    pending.clear();
                    if complete {
                        return Ok(true);
                    }
                }
            }
        }
    }
    record(&pending, &update)
}

fn record(line: &[u8], update: impl Fn(PullState)) -> std::result::Result<bool, ()> {
    if line.iter().all(u8::is_ascii_whitespace) {
        return Ok(false);
    }
    let event: Value = serde_json::from_slice(line).map_err(|_| ())?;
    if !event["error"].is_null() {
        return Err(());
    }
    match event["status"].as_str() {
        Some("success") => Ok(true),
        Some(_) => {
            let progress = event["total"]
                .as_u64()
                .filter(|&total| total != 0)
                .map(|total| {
                    let completed = event["completed"].as_u64().unwrap_or(0).min(total);
                    (100 * u128::from(completed) / u128::from(total)) as u8
                });
            update(PullState::Downloading(progress));
            Ok(false)
        }
        None => Err(()),
    }
}

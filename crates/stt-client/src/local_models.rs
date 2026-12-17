use std::{sync::LazyLock, time::Duration};

use reqwest::{Client, Method, Response, StatusCode, Url, redirect::Policy};
use serde::Deserialize;

#[derive(Debug, Deserialize)]
pub enum Languages {
    #[serde(rename = "multilingual")]
    Multilingual,
    #[serde(untagged)]
    Only(Vec<String>),
}

#[derive(Debug, Deserialize)]
pub struct LocalModel {
    pub id: String,
    pub engine: String,
    pub label: String,
    pub languages: Languages,
    #[serde(rename = "sizeMb")]
    pub size_mb: u32,
    pub notes: String,
}

impl LocalModel {
    pub fn supports(&self, language: &str) -> bool {
        language == "auto"
            || match &self.languages {
                Languages::Multilingual => true,
                Languages::Only(codes) => codes.iter().any(|code| code == language),
            }
    }
}

pub fn local_models() -> &'static [LocalModel] {
    #[derive(Deserialize)]
    struct Catalog {
        models: Vec<LocalModel>,
    }

    static MODELS: LazyLock<Vec<LocalModel>> = LazyLock::new(|| {
        serde_json::from_str::<Catalog>(include_str!("../../../stt_sidecar/models.json"))
            .expect("valid embedded STT model catalog")
            .models
    });
    &MODELS
}

pub fn local_model(id: &str) -> Option<&'static LocalModel> {
    local_models().iter().find(|model| model.id == id)
}

#[derive(Debug, Deserialize)]
pub struct ModelDownload {
    pub state: String,
    pub progress: Option<f64>,
    pub error: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct ModelStatus {
    pub id: String,
    pub downloaded: bool,
    pub download: ModelDownload,
}

pub async fn list_model_status(
    stt_url: &str,
) -> Result<(Option<String>, Vec<ModelStatus>), String> {
    #[derive(Deserialize)]
    struct StatusResponse {
        active: Option<String>,
        models: Vec<ModelStatus>,
    }

    let status: StatusResponse = model_request(stt_url, Method::GET, None)
        .await?
        .json()
        .await
        .map_err(request_error)?;
    Ok((status.active, status.models))
}

pub async fn download_model(stt_url: &str, id: &str) -> Result<(), String> {
    model_request(stt_url, Method::POST, Some(id)).await?;
    Ok(())
}

pub async fn delete_model(stt_url: &str, id: &str) -> Result<(), String> {
    model_request(stt_url, Method::DELETE, Some(id)).await?;
    Ok(())
}

async fn model_request(
    stt_url: &str,
    method: Method,
    id: Option<&str>,
) -> Result<Response, String> {
    const INVALID_URL: &str = "Invalid STT sidecar URL.";
    const UNKNOWN_MODEL: &str = "Unknown local STT model (HTTP 404).";
    static CLIENT: LazyLock<Result<Client, reqwest::Error>> = LazyLock::new(|| {
        Client::builder()
            .no_proxy()
            .redirect(Policy::none())
            .retry(reqwest::retry::never())
            .timeout(Duration::from_secs(3))
            .build()
    });

    if matches!(id, Some("" | "." | "..")) {
        return Err(UNKNOWN_MODEL.into());
    }
    let mut url = Url::parse(stt_url.trim_end_matches('/')).map_err(|_| INVALID_URL)?;
    {
        let mut path = url.path_segments_mut().map_err(|_| INVALID_URL)?;
        path.pop_if_empty().push("models");
        if let Some(id) = id {
            path.push(id);
        }
        if method == Method::POST {
            path.push("download");
        }
    }

    let response = CLIENT
        .as_ref()
        .map_err(|_| "Could not initialize the STT sidecar HTTP client.")?
        .request(method, url)
        .send()
        .await
        .map_err(request_error)?;
    match response.status() {
        status if status.is_success() => Ok(response),
        StatusCode::NOT_FOUND if id.is_some() => Err(UNKNOWN_MODEL.into()),
        StatusCode::NOT_FOUND => {
            Err("The STT sidecar does not support model management (HTTP 404).".into())
        }
        StatusCode::CONFLICT => Err("The local STT model is busy (HTTP 409).".into()),
        status => Err(format!("STT sidecar HTTP {}.", status.as_u16())),
    }
}

fn request_error(error: reqwest::Error) -> String {
    if error.is_timeout() {
        "The STT sidecar request timed out."
    } else if error.is_decode() {
        "The STT sidecar returned invalid model status."
    } else {
        "Could not reach the STT sidecar."
    }
    .into()
}

#[cfg(test)]
mod tests;

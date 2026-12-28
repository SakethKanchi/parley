use std::{collections::HashSet, net::Ipv4Addr};

use axum::{
    Json, Router,
    extract::Path,
    routing::{delete, get, post},
};
use serde_json::json;
use tokio::{net::TcpListener, task::JoinHandle};

use super::*;
use crate::STT_PROVIDERS;

#[test]
fn catalog_has_unique_ids_in_provider_order() {
    let models = local_models();
    let ids: Vec<_> = models.iter().map(|model| model.id.as_str()).collect();
    assert!(!ids.is_empty());
    assert_eq!(ids.len(), ids.iter().collect::<HashSet<_>>().len());
    assert_eq!(STT_PROVIDERS[0].models, ids);
    assert!(local_model("unknown").is_none());
}

#[test]
fn models_report_language_support() {
    let whisper = local_model("small").unwrap();
    assert!(matches!(whisper.languages, Languages::Multilingual));
    assert!(whisper.supports("de"));

    let moonshine = local_model("moonshine-tiny-en").unwrap();
    assert!(moonshine.supports("en"));
    assert!(!moonshine.supports("de"));
    assert!(moonshine.supports("auto"));
}

async fn serve(app: Router) -> (String, JoinHandle<()>) {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let url = format!("http://{}/sidecar/", listener.local_addr().unwrap());
    let app = Router::new().nest("/sidecar", app);
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (url, task)
}

#[tokio::test]
async fn lists_active_model_and_download_statuses() {
    let app = Router::new().route(
        "/models",
        get(|| async {
            Json(json!({
                "active": "small",
                "models": [
                    {"id": "small", "engine": "whisper", "downloaded": true,
                     "download": {"state": "idle", "progress": null, "error": null}},
                    {"id": "moonshine-tiny-en", "downloaded": false,
                     "download": {"state": "downloading", "progress": 0.75, "error": null}},
                    {"id": "parakeet-tdt-0.6b-v3", "downloaded": false,
                     "download": {"state": "failed", "progress": null, "error": "Disk full"}}
                ]
            }))
        }),
    );
    let (url, task) = serve(app).await;
    let (active, models) = list_model_status(&url).await.unwrap();
    assert_eq!(active.as_deref(), Some("small"));
    let [small, moonshine, parakeet] = models.as_slice() else {
        panic!("expected three model statuses");
    };
    assert_eq!(small.id, "small");
    assert!(small.downloaded);
    assert_eq!(small.download.state, "idle");
    assert_eq!(small.download.progress, None);
    assert_eq!(small.download.error, None);
    assert_eq!(moonshine.id, "moonshine-tiny-en");
    assert!(!moonshine.downloaded);
    assert_eq!(moonshine.download.state, "downloading");
    assert_eq!(moonshine.download.progress, Some(0.75));
    assert_eq!(parakeet.id, "parakeet-tdt-0.6b-v3");
    assert_eq!(parakeet.download.state, "failed");
    assert_eq!(parakeet.download.error.as_deref(), Some("Disk full"));
    task.abort();
}

#[tokio::test]
async fn manages_models_and_reports_safe_status_errors() {
    let app = Router::new()
        .route(
            "/models/{id}/download",
            post(|Path(id): Path<String>| async move {
                match id.as_str() {
                    "small" => (StatusCode::ACCEPTED, r#"{"state":"downloading"}"#),
                    "base" => (StatusCode::OK, r#"{"state":"idle","downloaded":true}"#),
                    _ => (StatusCode::NOT_FOUND, "internal sidecar details"),
                }
            }),
        )
        .route(
            "/models/{id}",
            delete(|Path(id): Path<String>| async move {
                match id.as_str() {
                    "small" => (StatusCode::OK, ""),
                    "base" => (StatusCode::CONFLICT, "internal sidecar details"),
                    _ => (StatusCode::NOT_FOUND, "internal sidecar details"),
                }
            }),
        );
    let (url, task) = serve(app).await;
    download_model(&url, "small").await.unwrap();
    download_model(&url, "base").await.unwrap();
    delete_model(&url, "small").await.unwrap();
    assert_eq!(
        download_model(&url, "missing").await.unwrap_err(),
        "Unknown local STT model (HTTP 404)."
    );
    assert_eq!(
        delete_model(&url, "missing").await.unwrap_err(),
        "Unknown local STT model (HTTP 404)."
    );
    assert_eq!(
        delete_model(&url, "base?x=1").await.unwrap_err(),
        "Unknown local STT model (HTTP 404)."
    );
    assert_eq!(
        delete_model(&url, "base").await.unwrap_err(),
        "The local STT model is busy (HTTP 409)."
    );
    assert_eq!(
        list_model_status(&url).await.unwrap_err(),
        "The STT sidecar does not support model management (HTTP 404)."
    );
    task.abort();
}

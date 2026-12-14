use std::{collections::BTreeMap, net::Ipv4Addr, sync::Arc};

use axum::{Router, extract::Multipart, http::StatusCode, routing::post};
use serde_json::{Value, json};
use tokio::{
    net::TcpListener,
    sync::{Mutex, mpsc},
    task::JoinHandle,
    time::Instant,
};

use super::*;
use crate::{SttConfig, SttEnv, get_stt};

const WAV: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/turn.wav");

enum Reply {
    Http(StatusCode, Value),
    Stall,
}

struct Upload {
    received: Instant,
    filename: String,
    mime: String,
    audio: Vec<u8>,
    fields: BTreeMap<String, String>,
}

struct Server {
    url: String,
    uploads: mpsc::UnboundedReceiver<Upload>,
    task: JoinHandle<()>,
}

impl Server {
    async fn start(replies: Vec<Reply>, disconnect_first: bool) -> Self {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let (send, uploads) = mpsc::unbounded_channel();
        let replies = Arc::new(Mutex::new(replies.into_iter()));
        let app = Router::new().route(
            "/transcribe",
            post(move |mut multipart: Multipart| {
                let send = send.clone();
                let replies = replies.clone();
                async move {
                    let mut upload = Upload {
                        received: Instant::now(),
                        filename: String::new(),
                        mime: String::new(),
                        audio: Vec::new(),
                        fields: BTreeMap::new(),
                    };
                    while let Some(field) = multipart.next_field().await.unwrap() {
                        let name = field.name().unwrap().to_owned();
                        if name == "file" {
                            upload.filename = field.file_name().unwrap().to_owned();
                            upload.mime = field.content_type().unwrap().to_owned();
                            upload.audio = field.bytes().await.unwrap().to_vec();
                        } else {
                            assert!(
                                upload
                                    .fields
                                    .insert(name, field.text().await.unwrap())
                                    .is_none()
                            );
                        }
                    }
                    send.send(upload).unwrap();
                    let reply = replies.lock().await.next().expect("unexpected upload");
                    match reply {
                        Reply::Http(status, body) => (status, body.to_string()),
                        Reply::Stall => std::future::pending().await,
                    }
                }
            }),
        );
        let task = tokio::spawn(async move {
            if disconnect_first {
                drop(listener.accept().await.unwrap());
            }
            axum::serve(listener, app).await.unwrap();
        });
        Self { url, uploads, task }
    }

    fn client(&self) -> SidecarTranscriber {
        SidecarTranscriber::new(Some(&self.url)).unwrap()
    }

    fn upload(&mut self) -> Upload {
        self.uploads.try_recv().expect("received sidecar upload")
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn outcome(text: &str) -> Reply {
    Reply::Http(StatusCode::OK, json!({"text": text, "words": []}))
}

async fn transcribe(client: &dyn Transcriber) -> Result<Transcript, SttError> {
    client.transcribe(Path::new(WAV), Default::default()).await
}

#[tokio::test]
async fn transcribe_file_returns_parsed_body_on_success() {
    let body = json!({
        "text": "  hi there ", "language": "en", "language_probability": 0.95,
        "words": [{"word": " hi", "start": 0.0, "end": 0.4}],
    });
    let mut server = Server::start(vec![Reply::Http(StatusCode::OK, body.clone())], false).await;
    let client = server.client();
    assert_eq!(client.timeout, Duration::from_secs(600));
    let transcript = client
        .transcribe(
            Path::new(WAV),
            TranscribeOptions {
                model: Some("large-v3"),
                language: Some("ja"),
            },
        )
        .await
        .unwrap();
    assert_eq!(transcript.language_probability, Some(0.95));
    assert_eq!(serde_json::to_value(transcript).unwrap(), body);
    let upload = server.upload();
    assert_eq!(upload.filename, "turn.wav");
    assert_eq!(upload.mime, "application/octet-stream");
    assert_eq!(upload.audio, std::fs::read(WAV).unwrap());
    assert_eq!(
        upload.fields,
        BTreeMap::from([
            ("model".into(), "large-v3".into()),
            ("language".into(), "ja".into()),
        ])
    );
}

#[tokio::test]
async fn transcribe_accepts_a_base_url_with_a_trailing_slash() {
    let server = Server::start(vec![outcome("heard")], false).await;
    let client = SidecarTranscriber::new(Some(&format!("{}/", server.url))).unwrap();
    let transcript = transcribe(&client).await.unwrap();
    assert_eq!(transcript.text, "heard");
    assert_eq!(transcript.language_probability, None);
}

#[tokio::test]
async fn transcribe_file_retries_once_then_succeeds() {
    let mut server = Server::start(vec![outcome("recovered")], true).await;
    assert_eq!(
        transcribe(&server.client()).await.unwrap().text,
        "recovered"
    );
    server.upload();
    assert!(server.uploads.try_recv().is_err());
}

#[tokio::test]
async fn transcribe_file_throws_after_exhausting_retries() {
    let mut server = Server::start(
        vec![
            Reply::Http(StatusCode::SERVICE_UNAVAILABLE, Value::Null),
            Reply::Http(StatusCode::BAD_GATEWAY, Value::Null),
        ],
        false,
    )
    .await;
    let error = transcribe(&server.client()).await.unwrap_err();
    assert_eq!(error.status(), Some(StatusCode::BAD_GATEWAY));
    assert_eq!(error.to_string(), "STT sidecar HTTP 502");
    server.upload();
    server.upload();
    assert!(server.uploads.try_recv().is_err());
}

#[tokio::test]
async fn transcribe_file_does_not_retry_a_4xx_client_error() {
    for status in [
        StatusCode::BAD_REQUEST,
        StatusCode::REQUEST_TIMEOUT,
        StatusCode::TOO_MANY_REQUESTS,
    ] {
        let mut server = Server::start(vec![Reply::Http(status, Value::Null)], false).await;
        let error = transcribe(&server.client()).await.unwrap_err();
        assert_eq!(error.status(), Some(status));
        assert_eq!(
            error.to_string(),
            format!("STT sidecar HTTP {}", status.as_u16())
        );
        server.upload();
        assert!(server.uploads.try_recv().is_err());
    }
}

#[tokio::test]
async fn transcribe_file_does_retry_a_5xx_transient_server_error() {
    let mut server = Server::start(
        vec![
            Reply::Http(StatusCode::SERVICE_UNAVAILABLE, Value::Null),
            outcome("recovered"),
        ],
        false,
    )
    .await;
    assert_eq!(
        transcribe(&server.client()).await.unwrap().text,
        "recovered"
    );
    let first = server.upload();
    let second = server.upload();
    assert!(second.received - first.received >= Duration::from_millis(500));
    assert_eq!(first.fields, second.fields);
    assert_eq!(first.audio, second.audio);
    assert!(server.uploads.try_recv().is_err());
}

#[tokio::test]
async fn transcribe_file_surfaces_a_timeout_abort_error_after_retries() {
    let mut server = Server::start(vec![Reply::Stall, Reply::Stall], false).await;
    let mut client = server.client();
    client.timeout = Duration::from_millis(100);
    let error = transcribe(&client).await.unwrap_err();
    assert_eq!(error.to_string(), "The operation timed out");
    assert_eq!(error.status(), None);
    server.upload();
    server.upload();
    assert!(server.uploads.try_recv().is_err());
}

#[tokio::test]
async fn get_stt_returns_sidecar_transcriber_by_default() {
    let mut server = Server::start(vec![outcome("sb"), outcome("sb")], false).await;
    let url = server.url.clone();
    let env = SttEnv {
        stt_url: Some(&url),
        ..Default::default()
    };
    for provider in [None, Some("sidecar")] {
        let client = get_stt(
            &SttConfig {
                stt_provider: provider,
                ..Default::default()
            },
            &env,
        )
        .unwrap();
        assert_eq!(transcribe(&*client).await.unwrap().text, "sb");
        assert_eq!(
            server.upload().fields,
            BTreeMap::from([
                ("model".into(), "small".into()),
                ("language".into(), "auto".into()),
            ])
        );
    }
}

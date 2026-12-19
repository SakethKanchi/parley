use std::{collections::BTreeMap, net::Ipv4Addr, sync::Arc};

use axum::{Router, extract::Multipart, http::HeaderMap, routing::post};
use serde_json::json;
use tokio::{
    net::TcpListener,
    sync::{Mutex, mpsc},
    task::JoinHandle,
};

use super::*;
use crate::{
    SttConfig, SttEnv, available_stt_providers, get_stt, resolve_stt_model, stt_provider_ready,
};

static KEY: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
    format!(
        "{:x}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    )
});
const WAV_PATH: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/turn.wav");

fn wav() -> &'static Path {
    Path::new(WAV_PATH)
}

struct Upload {
    authenticated: bool,
    filename: String,
    mime_type: String,
    audio: Vec<u8>,
    fields: BTreeMap<String, String>,
}

enum Reply {
    Http(StatusCode, String),
    Hang,
}

fn json_reply(body: Value) -> Reply {
    Reply::Http(StatusCode::OK, body.to_string())
}

struct Server {
    url: String,
    uploads: mpsc::UnboundedReceiver<Upload>,
    task: JoinHandle<()>,
}

impl Server {
    async fn start(replies: Vec<Reply>, drop_first_connection: bool) -> Self {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let url = format!("http://{}/v1", listener.local_addr().unwrap());
        let (tx, uploads) = mpsc::unbounded_channel();
        let replies = Arc::new(Mutex::new(replies.into_iter()));
        let app = Router::new().route(
            "/v1/audio/transcriptions",
            post(move |headers: HeaderMap, mut multipart: Multipart| {
                let tx = tx.clone();
                let replies = replies.clone();
                async move {
                    let authenticated = headers.get(AUTHORIZATION).is_some_and(|header| {
                        header.as_bytes() == format!("Bearer {key}", key = KEY.as_str()).as_bytes()
                    });
                    let mut upload = Upload {
                        authenticated,
                        filename: String::new(),
                        mime_type: String::new(),
                        audio: Vec::new(),
                        fields: BTreeMap::new(),
                    };
                    while let Some(field) = multipart.next_field().await.unwrap() {
                        let name = field.name().unwrap().to_owned();
                        if name == "file" {
                            upload.filename = field.file_name().unwrap().to_owned();
                            upload.mime_type = field.content_type().unwrap().to_owned();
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
                    tx.send(upload).unwrap();
                    let reply = replies.lock().await.next().expect("unexpected request");
                    match reply {
                        Reply::Http(status, body) => (status, body),
                        Reply::Hang => std::future::pending().await,
                    }
                }
            }),
        );
        let task = tokio::spawn(async move {
            if drop_first_connection {
                drop(listener.accept().await.unwrap());
            }
            axum::serve(listener, app).await.unwrap();
        });
        Self { url, uploads, task }
    }

    fn client(&self) -> OpenAiCompatibleTranscriber {
        OpenAiCompatibleTranscriber::new(&self.url, Some(KEY.as_str()), "OpenAI STT").unwrap()
    }

    fn upload(&mut self) -> Upload {
        self.uploads.try_recv().expect("server received an upload")
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.task.abort();
    }
}

#[test]
fn normalize_prefers_top_level_words_and_trims_text() {
    let out = normalize(&json!({
        "text": "  hi there ", "words": [{"word": "hi", "start": 0, "end": 0.5}],
        "segments": [{"text": "ignored", "start": 0, "end": 1}], "language": "en",
        "language_probability": 0.95,
    }));
    assert_eq!(out.language_probability, None);
    assert_eq!(
        serde_json::to_value(out).unwrap(),
        json!({
            "text": "hi there", "words": [{"word": "hi", "start": 0.0, "end": 0.5}], "language": "en"
        })
    );
}

#[test]
fn normalize_uses_only_segments_with_numeric_ends_when_words_are_empty() {
    let segments = json!([
        {"text": "a", "start": 0, "end": 1},
        {"text": "b", "start": 1, "end": 2},
        {"text": "invalid", "start": 2, "end": "3"},
        {"text": "unfinished", "start": 3},
        {"text": "no start", "end": 4}
    ]);
    for body in [
        json!({"text": "a b", "segments": segments}),
        json!({"text": "a b", "words": [], "segments": segments}),
    ] {
        let out = normalize(&body);
        assert_eq!(out.text, "a b");
        assert_eq!(out.words.len(), 3);
        assert_eq!(out.words[1].word.as_deref(), Some("b"));
        assert_eq!(out.words[1].end, Some(2.0));
        assert_eq!(out.words[2].start, None);
    }
}

#[test]
fn normalize_tolerates_an_empty_or_garbage_body() {
    for body in [Value::Null, json!({}), json!("garbage")] {
        assert_eq!(normalize(&body), Transcript::default());
    }
}

#[test]
fn normalize_uses_the_first_detected_language_when_needed() {
    let out = normalize(&json!({
        "text": " Hallo ", "language": null, "languages": [{"code": "de"}, {"code": "en"}]
    }));
    assert_eq!(out.text, "Hallo");
    assert_eq!(out.language.as_deref(), Some("de"));
    assert_eq!(normalize(&json!({"languages": []})).language, None);
    assert_eq!(
        normalize(&json!({"language": "en", "languages": [{"code": "de"}]}))
            .language
            .as_deref(),
        Some("en")
    );
}

#[tokio::test]
async fn posts_expected_fields_for_each_model_and_language() {
    let cases = [
        (
            Some("whisper-1"),
            Some("en"),
            "verbose_json",
            Some(("language", "en")),
        ),
        (None, None, "verbose_json", None),
        (Some(""), Some(""), "verbose_json", None),
        (Some("whisper-1"), Some("auto"), "verbose_json", None),
        (
            Some("gpt-4o-transcribe"),
            Some("de"),
            "json",
            Some(("language", "de")),
        ),
        (
            Some("gpt-4o-mini-transcribe"),
            Some("de"),
            "json",
            Some(("language", "de")),
        ),
        (Some("gpt-4o-transcribe-2025-12-15"), None, "json", None),
        (
            Some("gpt-4o-mini-transcribe-2025-12-15"),
            Some("de"),
            "json",
            Some(("language", "de")),
        ),
        (Some("gpt-4o-transcription"), None, "verbose_json", None),
        (Some("gpt-transcribe-preview"), None, "verbose_json", None),
        (
            Some("gpt-transcribe"),
            Some("de"),
            "json",
            Some(("languages[]", "de")),
        ),
        (Some("gpt-transcribe"), Some("auto"), "json", None),
        (Some("gpt-transcribe"), None, "json", None),
    ];
    let replies = cases
        .iter()
        .map(|(model, _, format, _)| {
            if *model == Some("gpt-transcribe") {
                json_reply(json!({"text": " Hallo ", "languages": [{"code": "de"}]}))
            } else if *format == "json" {
                json_reply(json!({"text": " hello "}))
            } else {
                json_reply(
                    json!({"text": "hello", "words": [{"word": "hello", "start": 0, "end": 1}]}),
                )
            }
        })
        .collect();
    let mut server = Server::start(replies, false).await;
    let base_url = format!("{}///", server.url);
    let client = get_stt(
        &SttConfig {
            stt_provider: Some("openai"),
            ..Default::default()
        },
        &SttEnv {
            openai_base_url: Some(&base_url),
            openai_api_key: Some(KEY.as_str()),
            ..Default::default()
        },
    )
    .unwrap();
    for (model, language, format, hint) in cases {
        let out = client
            .transcribe(wav(), TranscribeOptions { model, language })
            .await
            .unwrap();
        let upload = server.upload();
        assert!(upload.authenticated);
        assert_eq!(upload.filename, "turn.wav");
        assert_eq!(upload.mime_type, "application/octet-stream");
        assert_eq!(
            upload.audio,
            include_bytes!("../../tests/fixtures/turn.wav")
        );
        let mut expected = BTreeMap::from([
            (
                "model".to_owned(),
                nonempty(model).unwrap_or("whisper-1").to_owned(),
            ),
            ("response_format".to_owned(), format.to_owned()),
        ]);
        if format == "verbose_json" {
            expected.insert("timestamp_granularities[]".to_owned(), "word".to_owned());
            assert_eq!(out.words[0].end, Some(1.0));
        } else {
            assert!(out.words.is_empty());
        }
        if let Some((name, value)) = hint {
            expected.insert(name.to_owned(), value.to_owned());
        }
        assert_eq!(
            upload.fields, expected,
            "model {model:?}, language {language:?}"
        );
        if model == Some("gpt-transcribe") {
            assert_eq!(out.text, "Hallo");
            assert_eq!(out.language.as_deref(), Some("de"));
        } else {
            assert_eq!(out.text, "hello");
            assert_eq!(out.language, None);
        }
    }
    assert!(server.uploads.try_recv().is_err());
}

#[tokio::test]
async fn checks_for_the_key_before_reading_the_file() {
    for key in [None, Some("")] {
        let client = OpenAiCompatibleTranscriber::new("http://127.0.0.1:1/v1", key, "STT").unwrap();
        let error = client
            .transcribe(Path::new("missing/input.wav"), Default::default())
            .await
            .unwrap_err();
        assert_eq!(error.to_string(), "STT: API key is not set.");
    }
}

#[tokio::test]
async fn reports_permanent_client_errors_without_retrying() {
    for status in [400, 401, 413, 422] {
        let mut server = Server::start(
            vec![
                Reply::Http(
                    StatusCode::from_u16(status).unwrap(),
                    "invalid request".to_owned(),
                ),
                json_reply(json!({"text": "unexpected retry"})),
            ],
            false,
        )
        .await;
        let error = server
            .client()
            .transcribe(wav(), Default::default())
            .await
            .unwrap_err();
        assert_eq!(error.status().unwrap().as_u16(), status);
        assert_eq!(
            error.to_string(),
            format!("OpenAI STT HTTP {status}: invalid request")
        );
        server.upload();
        assert!(server.uploads.try_recv().is_err());
    }
}

#[tokio::test]
async fn retries_transient_http_errors() {
    for status in [408, 429, 500, 503] {
        let mut server = Server::start(
            vec![
                Reply::Http(
                    StatusCode::from_u16(status).unwrap(),
                    "temporary error".to_owned(),
                ),
                json_reply(json!({"text": "ok"})),
            ],
            false,
        )
        .await;
        let out = server
            .client()
            .transcribe(wav(), Default::default())
            .await
            .unwrap();
        assert_eq!(out.text, "ok");
        assert_eq!(server.upload().audio, server.upload().audio);
        assert!(server.uploads.try_recv().is_err());
    }
}

#[tokio::test]
async fn retries_once_after_a_connection_closes() {
    let mut server = Server::start(vec![json_reply(json!({"text": "ok"}))], true).await;
    let out = server
        .client()
        .transcribe(wav(), Default::default())
        .await
        .unwrap();
    assert_eq!(out.text, "ok");
    assert!(server.upload().authenticated);
    assert!(server.uploads.try_recv().is_err());
}

#[tokio::test]
async fn retries_a_timeout_and_returns_the_second_timeout() {
    let mut server = Server::start(vec![Reply::Hang, Reply::Hang], false).await;
    let mut client = server.client();
    assert_eq!(client.timeout, Duration::from_secs(120));
    client.timeout = Duration::from_millis(250);
    let error = client
        .transcribe(wav(), Default::default())
        .await
        .unwrap_err();
    assert_eq!(error.to_string(), "OpenAI STT: The operation timed out.");
    server.upload();
    server.upload();
    assert!(server.uploads.try_recv().is_err());
}

#[tokio::test]
async fn retries_bad_json_and_keeps_the_final_http_status_and_preview() {
    let body = "é".repeat(205);
    let mut server = Server::start(
        vec![
            Reply::Http(StatusCode::OK, "not JSON".to_owned()),
            Reply::Http(StatusCode::SERVICE_UNAVAILABLE, body),
            json_reply(json!({"text": "unexpected retry"})),
        ],
        false,
    )
    .await;
    let error = server
        .client()
        .transcribe(wav(), Default::default())
        .await
        .unwrap_err();
    assert_eq!(error.status(), Some(StatusCode::SERVICE_UNAVAILABLE));
    assert_eq!(
        error.to_string(),
        format!("OpenAI STT HTTP 503: {}", "é".repeat(200))
    );
    server.upload();
    server.upload();
    assert!(server.uploads.try_recv().is_err());
}

#[tokio::test]
async fn redacts_the_key_from_401_errors_and_debug_output() {
    let body = format!("Invalid bearer {key}; rejected {key}", key = KEY.as_str());
    let mut server = Server::start(vec![Reply::Http(StatusCode::UNAUTHORIZED, body)], false).await;
    let env = SttEnv {
        openai_api_key: Some(KEY.as_str()),
        ..Default::default()
    };
    let client = server.client();
    let error = client
        .transcribe(wav(), Default::default())
        .await
        .unwrap_err();
    assert_eq!(error.status(), Some(StatusCode::UNAUTHORIZED));
    for rendered in [
        error.to_string(),
        format!("{error:?}"),
        format!("{client:?}"),
        format!("{env:?}"),
    ] {
        assert!(
            !rendered.contains(KEY.as_str()),
            "rendering exposed the API key"
        );
    }
    assert_eq!(
        error.to_string(),
        "OpenAI STT HTTP 401: Invalid bearer [redacted]; rejected [redacted]"
    );
    assert!(server.upload().authenticated);
    assert!(server.uploads.try_recv().is_err());
}

#[tokio::test]
async fn redacts_a_key_echoed_in_a_successful_response() {
    let mut server = Server::start(
        vec![json_reply(json!({
            "text": format!(" echo {key} ", key = KEY.as_str()),
            "words": [{"word": KEY.as_str(), "start": 0, "end": 1}],
            "languages": [{"code": KEY.as_str()}]
        }))],
        false,
    )
    .await;
    let out = server
        .client()
        .transcribe(wav(), Default::default())
        .await
        .unwrap();
    assert!(!format!("{out:?}").contains(KEY.as_str()));
    assert_eq!(out.text, "echo [redacted]");
    assert_eq!(out.words[0].word.as_deref(), Some("[redacted]"));
    assert_eq!(out.language.as_deref(), Some("[redacted]"));
    assert!(server.upload().authenticated);
}

#[test]
fn resolves_sidecar_and_cloud_models() {
    let sidecar = SttConfig {
        stt_provider: Some("sidecar"),
        whisper_model: Some("medium"),
        ..Default::default()
    };
    assert_eq!(resolve_stt_model(&sidecar, None), Some("medium"));
    let implicit = SttConfig {
        whisper_model: Some("base"),
        ..Default::default()
    };
    assert_eq!(resolve_stt_model(&implicit, None), Some("base"));
    assert_eq!(resolve_stt_model(&SttConfig::default(), None), Some("tiny"));

    for model in ["gpt-transcribe", "gpt-4o-transcribe", "custom-model"] {
        let cloud = SttConfig {
            stt_provider: Some("openai"),
            stt_model: Some(model),
            ..Default::default()
        };
        assert_eq!(resolve_stt_model(&cloud, None), Some(model));
    }
    let cloud = SttConfig {
        stt_provider: Some("openai"),
        stt_model: Some(""),
        ..Default::default()
    };
    assert_eq!(resolve_stt_model(&cloud, None), Some("whisper-1"));
    assert_eq!(resolve_stt_model(&cloud, Some("sidecar")), Some("tiny"));
    assert_eq!(resolve_stt_model(&cloud, Some("unknown")), None);
}

#[test]
fn get_stt_throws_on_an_unknown_provider() {
    let env = SttEnv::default();
    let cfg = SttConfig {
        stt_provider: Some("nope"),
        ..Default::default()
    };
    assert_eq!(
        get_stt(&cfg, &env).unwrap_err().to_string(),
        "Unknown STT provider: nope"
    );
}

#[test]
fn provider_catalog_includes_readiness_and_model_ids() {
    let env = SttEnv {
        stt_url: Some("http://127.0.0.1:8000"),
        openai_api_key: Some(KEY.as_str()),
        ..Default::default()
    };
    let providers: Vec<_> = available_stt_providers(&env)
        .into_iter()
        .filter(|provider| cfg!(not(feature = "whisper")) || provider.provider != "whisper")
        .collect();
    assert_eq!(
        serde_json::to_value(providers).unwrap(),
        json!([
            {
                "provider": "sidecar", "label": "Local sidecar",
                "models": crate::local_models().iter().map(|model| &model.id).collect::<Vec<_>>(),
                "ok": true, "missing": "STT_URL"
            },
            {
                "provider": "openai", "label": "OpenAI (cloud)",
                "models": ["whisper-1", "gpt-transcribe", "gpt-4o-transcribe", "gpt-4o-mini-transcribe"],
                "ok": true, "missing": "OPENAI_API_KEY"
            }
        ])
    );
    let unavailable = SttEnv {
        stt_url: Some(""),
        openai_api_key: Some(""),
        ..Default::default()
    };
    for (provider, missing) in [
        ("sidecar", Some("STT_URL")),
        ("openai", Some("OPENAI_API_KEY")),
        ("unknown", None),
    ] {
        for env in [&unavailable, &SttEnv::default()] {
            assert_eq!(
                serde_json::to_value(stt_provider_ready(provider, env)).unwrap(),
                json!({"ok": false, "missing": missing})
            );
        }
    }
}

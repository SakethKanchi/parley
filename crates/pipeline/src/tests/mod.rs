mod audio;
mod orchestrator;
mod parity;
mod retry;
mod summarize;
mod transcribe;

use std::{
    collections::HashMap,
    fs,
    net::Ipv4Addr,
    path::{Path, PathBuf},
    sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, SystemTime},
};

use async_trait::async_trait;
use axum::{Json, Router, extract::Multipart, routing::post};
use serde_json::Value;
use store::{Store, UtteranceContent, config::GuildConfig};
use stt_client::{
    OpenAiCompatibleTranscriber, SttError, TranscribeOptions, Transcriber, Transcript, Word,
};
use tokio::{net::TcpListener, sync::mpsc, task::JoinHandle};

use crate::Track;

const STARTED_AT: &str = "2026-12-01T12:00:00.000Z";

struct TestDir(PathBuf);

impl TestDir {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/pipeline");
        fs::create_dir_all(&root).unwrap();
        let timestamp = SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos();
        let path = root.join(format!(
            "fixture-{}-{timestamp}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }

    fn tracks(&self, names: &[&str]) -> Vec<Track> {
        names
            .iter()
            .enumerate()
            .map(|(index, name)| {
                let pcm_path = self.path().join(format!("{name}.pcm"));
                fs::write(&pcm_path, [0; 32]).unwrap();
                Track {
                    user_id: index as u64 + 1,
                    display_name: (*name).into(),
                    start_ms: index as u64 * 1000,
                    pcm_path,
                }
            })
            .collect()
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(self.path());
    }
}

fn seed() -> (Store, i64) {
    let store = Store::open(":memory:").unwrap();
    let id = store
        .create_meeting(Some("g"), Some("c"), Some("general"), Some(STARTED_AT))
        .unwrap();
    store.add_attendee(id, Some("1"), Some("Alice")).unwrap();
    (store, id)
}

fn utterance(name: &str, start_ms: i64, end_ms: i64, text: &str) -> UtteranceContent {
    UtteranceContent {
        display_name: Some(name.into()),
        start_ms: Some(start_ms),
        end_ms: Some(end_ms),
        text: Some(text.into()),
        ..UtteranceContent::default()
    }
}

fn fake_cfg() -> GuildConfig {
    GuildConfig {
        summarizer_provider: Some("fake".into()),
        summarizer_model: None,
        ..GuildConfig::default()
    }
}

type Reply = Result<(&'static str, &'static [f64]), &'static str>;

#[derive(Debug, Default)]
struct TestStt {
    replies: HashMap<&'static str, Reply>,
    detections: HashMap<&'static str, (&'static str, f64)>,
    delay: Duration,
    delays: HashMap<&'static str, Duration>,
    in_flight: AtomicUsize,
    peak: AtomicUsize,
    started: Mutex<Vec<(String, Option<String>)>>,
    finished: Mutex<Vec<String>>,
}

impl TestStt {
    fn replies(replies: impl IntoIterator<Item = (&'static str, Reply)>) -> Self {
        Self {
            replies: replies.into_iter().collect(),
            ..Self::default()
        }
    }
}

#[async_trait]
impl Transcriber for TestStt {
    async fn transcribe(
        &self,
        wav: &Path,
        opts: TranscribeOptions<'_>,
    ) -> Result<Transcript, SttError> {
        assert_eq!(&fs::read(wav).unwrap()[0..4], b"RIFF");
        let name = wav.file_stem().unwrap().to_str().unwrap();
        self.started
            .lock()
            .unwrap()
            .push((name.into(), opts.language.map(str::to_owned)));
        let in_flight = self.in_flight.fetch_add(1, Ordering::Relaxed) + 1;
        self.peak.fetch_max(in_flight, Ordering::Relaxed);
        let delay = self.delays.get(name).copied().unwrap_or(self.delay);
        if !delay.is_zero() {
            tokio::time::sleep(delay).await;
        }
        self.in_flight.fetch_sub(1, Ordering::Relaxed);
        self.finished.lock().unwrap().push(name.into());
        let &(text, ends) = self
            .replies
            .get(name)
            .unwrap_or(&Ok(("hello team", &[1.0])))
            .as_ref()
            .map_err(|error| SttError::new(*error))?;
        Ok(Transcript {
            text: text.into(),
            words: ends
                .iter()
                .map(|&end| Word {
                    word: None,
                    start: None,
                    end: Some(end),
                })
                .collect(),
            language: self
                .detections
                .get(name)
                .map(|(language, _)| (*language).into()),
            language_probability: self
                .detections
                .get(name)
                .map(|&(_, probability)| probability),
        })
    }
}

const SYNTHETIC_AUTH: &str = "pipeline-fixture-only";

struct Upload {
    filename: String,
    fields: HashMap<String, String>,
    wav: Vec<u8>,
}

struct TestServer {
    base_url: String,
    uploads: mpsc::UnboundedReceiver<Upload>,
    task: JoinHandle<()>,
}

impl TestServer {
    async fn transcriptions(body: Value) -> Self {
        let (send, uploads) = mpsc::unbounded_channel();
        let app = Router::new().route(
            "/v1/audio/transcriptions",
            post(move |mut multipart: Multipart| {
                let body = body.clone();
                let send = send.clone();
                async move {
                    let mut upload = Upload {
                        filename: String::new(),
                        fields: HashMap::new(),
                        wav: Vec::new(),
                    };
                    while let Some(field) = multipart.next_field().await.unwrap() {
                        let name = field.name().unwrap();
                        if name == "file" {
                            upload.filename = field.file_name().unwrap().into();
                            upload.wav = field.bytes().await.unwrap().to_vec();
                        } else {
                            upload
                                .fields
                                .insert(name.into(), field.text().await.unwrap());
                        }
                    }
                    send.send(upload).unwrap();
                    Json(body)
                }
            }),
        );
        Self::start(app, uploads).await
    }

    async fn start(app: Router, uploads: mpsc::UnboundedReceiver<Upload>) -> Self {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let base_url = format!("http://{}/v1", listener.local_addr().unwrap());
        let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Self {
            base_url,
            uploads,
            task,
        }
    }

    fn transcriber(&self) -> OpenAiCompatibleTranscriber {
        OpenAiCompatibleTranscriber::new(&self.base_url, Some(SYNTHETIC_AUTH), "OpenAI STT")
            .unwrap()
    }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

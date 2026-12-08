#![allow(dead_code)]

use std::{
    sync::{Arc, LazyLock, Mutex},
    time::Duration,
};

use axum::{
    Router,
    body::{Body, to_bytes},
    extract::Request,
    http::{HeaderMap, Method, StatusCode, Uri},
    response::Response,
    routing::any,
};
use serde_json::{Value, json};
use summarizers::{Config, Env, ProviderConfig};
use tokio::{net::TcpListener, task::JoinHandle};

pub static GEMINI_KEY: LazyLock<String> = LazyLock::new(|| test_key("gemini"));
pub static OPENAI_KEY: LazyLock<String> = LazyLock::new(|| test_key("openai"));
pub static OPENCODE_KEY: LazyLock<String> = LazyLock::new(|| test_key("opencode"));
pub static OPENROUTER_KEY: LazyLock<String> = LazyLock::new(|| test_key("openrouter"));

fn test_key(provider: &str) -> String {
    let time = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    format!("{provider}-{time:x}")
}

#[derive(Clone)]
pub struct Call {
    pub method: Method,
    pub uri: Uri,
    pub headers: HeaderMap,
    pub body: Value,
}

pub struct Reply {
    status: u16,
    body: String,
    delay: Duration,
}

impl Reply {
    pub fn text(status: u16, body: impl Into<String>) -> Self {
        Self {
            status,
            body: body.into(),
            delay: Duration::ZERO,
        }
    }

    pub fn json(body: Value) -> Self {
        Self::text(200, body.to_string())
    }

    pub fn delayed(mut self, delay: Duration) -> Self {
        self.delay = delay;
        self
    }
}

pub struct Server {
    pub url: String,
    task: JoinHandle<()>,
    calls: Arc<Mutex<Vec<Call>>>,
}

impl Server {
    pub async fn start(handler: impl Fn(usize, &Call) -> Reply + Send + Sync + 'static) -> Self {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let record = Arc::clone(&calls);
        let handler = Arc::new(handler);
        let server = Router::new().fallback(any(move |request: Request| {
            let record = Arc::clone(&record);
            let handler = Arc::clone(&handler);
            async move {
                let (parts, body) = request.into_parts();
                let bytes = to_bytes(body, 64 * 1024).await.unwrap();
                let call = Call {
                    method: parts.method,
                    uri: parts.uri,
                    headers: parts.headers,
                    body: if bytes.is_empty() {
                        Value::Null
                    } else {
                        serde_json::from_slice(&bytes).unwrap()
                    },
                };
                let number = {
                    let mut calls = record.lock().unwrap();
                    calls.push(call.clone());
                    calls.len()
                };
                let reply = handler(number, &call);
                if !reply.delay.is_zero() {
                    tokio::time::sleep(reply.delay).await;
                }
                Response::builder()
                    .status(StatusCode::from_u16(reply.status).unwrap())
                    .body(Body::from(reply.body))
                    .unwrap()
            }
        }));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let task = tokio::spawn(async move { axum::serve(listener, server).await.unwrap() });
        Self { url, task, calls }
    }

    pub fn calls(&self) -> Vec<Call> {
        self.calls.lock().unwrap().clone()
    }

    pub fn env(&self) -> Env {
        let config = |path, key: &str| ProviderConfig {
            base_url: format!("{}{path}", self.url),
            api_key: Some(key.into()),
        };
        Env {
            gemini: config("/v1beta", GEMINI_KEY.as_str()),
            openai: config("/openai/v1", OPENAI_KEY.as_str()),
            opencode: config("/zen/go/v1", OPENCODE_KEY.as_str()),
            openrouter: config("/api/v1", OPENROUTER_KEY.as_str()),
            ollama_url: self.url.clone(),
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.task.abort();
    }
}

pub fn configure(provider: &str, model: &str) -> Config {
    Config {
        summarizer_provider: provider.into(),
        summarizer_model: Some(model.into()),
        ..Config::default()
    }
}

pub fn chat(content: &str) -> Reply {
    Reply::json(json!({"choices": [{"message": {"content": content}}]}))
}

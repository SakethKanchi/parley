use std::{fmt, sync::LazyLock, time::Duration};

use async_trait::async_trait;
use reqwest::{Client, RequestBuilder, Url, header::HeaderValue, redirect::Policy};
use serde_json::{Value, json};

use crate::{
    Env, Error, Meta, Notes, Result, Summarizer,
    errors::{http_message, with_retry},
    notes::{build_summary_prompt, parse_gemini_notes, trim_js},
};

static CLIENT: LazyLock<Result<Client>> = LazyLock::new(|| {
    Client::builder()
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(300))
        // Reqwest strips Bearer auth on cross-host redirects, but preserves custom headers.
        .redirect(Policy::custom(|attempt| {
            if attempt.previous().len() >= 10 {
                attempt.error("too many redirects")
            } else if attempt
                .previous()
                .first()
                .is_some_and(|url| url.origin() == attempt.url().origin())
            {
                attempt.follow()
            } else {
                attempt.stop()
            }
        }))
        .build()
        .map_err(|error| Error::new(error.without_url().to_string()))
});

pub(crate) fn client() -> Result<&'static Client> {
    CLIENT.as_ref().map_err(|error| Error::new(&error.message))
}

pub(crate) fn api_key<'a>(key: Option<&'a str>, name: &str, suffix: &str) -> Result<&'a str> {
    key.filter(|key| !key.is_empty())
        .ok_or_else(|| Error::new(format!("{name} is not set{suffix}")))
}

pub(crate) fn authorize(
    request: RequestBuilder,
    gemini: bool,
    key: &str,
) -> Result<RequestBuilder> {
    let (name, value) = if gemini {
        ("x-goog-api-key", key.to_owned())
    } else {
        ("authorization", format!("Bearer {key}"))
    };
    let mut header =
        HeaderValue::from_str(&value).map_err(|error| Error::new(error.to_string()))?;
    header.set_sensitive(true);
    Ok(request.header(name, header))
}

pub(crate) async fn request_json(
    request: RequestBuilder,
    env: &Env,
    provider: Option<&str>,
    timeout: Option<Duration>,
) -> Result<Value> {
    let safe_error = |error: reqwest::Error| {
        let status = error.status().map(|status| status.as_u16());
        let message = match timeout.filter(|_| error.is_timeout()) {
            Some(timeout) => format!("timed out after {}ms", timeout.as_millis()),
            None => env.redact(&error.without_url().to_string()),
        };
        Error {
            status,
            ..Error::new(message)
        }
    };
    let request = match timeout {
        Some(timeout) => request.timeout(timeout),
        None => request,
    };
    let response = request.send().await.map_err(safe_error)?;
    let status = response.status();
    if !status.is_success() {
        let body = env.redact(&response.text().await.unwrap_or_default());
        let status = status.as_u16();
        return Err(match provider {
            Some(provider) => Error::http(provider, status, &body),
            None => Error {
                status: Some(status),
                ..Error::new(http_message("", status, &body, 160))
            },
        });
    }
    response.json().await.map_err(safe_error)
}

// An error lets the fallback run and leaves the meeting retryable instead of saving blank notes.
fn empty_reply(provider: &str) -> Error {
    Error::new(format!("{provider} returned an empty reply."))
}

fn non_blank(provider: &str, reply: String) -> Result<String> {
    if trim_js(&reply).is_empty() {
        return Err(empty_reply(provider));
    }
    Ok(reply)
}

fn has_text(value: &Value) -> bool {
    match value {
        Value::String(text) => !trim_js(text).is_empty(),
        Value::Array(items) => items.iter().any(has_text),
        Value::Object(fields) => fields.values().any(has_text),
        _ => false,
    }
}

fn reply_notes(provider: &str, reply: &str) -> Result<Notes> {
    let notes = parse_gemini_notes(reply);
    if trim_js(&notes.tldr).is_empty()
        && notes.title.is_empty()
        && ![
            &notes.topics,
            &notes.decisions,
            &notes.open_questions,
            &notes.action_items,
        ]
        .into_iter()
        .flatten()
        .any(has_text)
    {
        return Err(empty_reply(provider));
    }
    Ok(notes)
}

#[derive(Clone, Copy, Debug)]
enum ChatProvider {
    Ollama,
    OpenAi,
    OpenCode,
    OpenRouter,
}

struct Chat {
    provider: ChatProvider,
    model: Option<String>,
    env: Env,
}

impl fmt::Debug for Chat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Chat")
            .field("provider", &self.provider)
            .field(
                "model",
                &self.model.as_ref().map(|model| self.env.redact(model)),
            )
            .field("api_keys", &"[redacted]")
            .finish()
    }
}

impl Chat {
    async fn send(&self, prompt: &str) -> Result<String> {
        let (provider, base_url, key) = match self.provider {
            ChatProvider::Ollama => ("Ollama", &self.env.ollama_url, None),
            ChatProvider::OpenAi => (
                "OpenAI",
                &self.env.openai.base_url,
                self.env.openai.api_key.as_deref(),
            ),
            ChatProvider::OpenCode => (
                "OpenCode",
                &self.env.opencode.base_url,
                self.env.opencode.api_key.as_deref(),
            ),
            ChatProvider::OpenRouter => (
                "OpenRouter",
                &self.env.openrouter.base_url,
                self.env.openrouter.api_key.as_deref(),
            ),
        };
        let ollama = matches!(self.provider, ChatProvider::Ollama);
        let mut body = json!({"messages": [{"role": "user", "content": prompt}]});
        if let Some(model) = &self.model {
            body["model"] = json!(model);
        }
        if ollama {
            body["stream"] = json!(false);
        }
        let route = if ollama {
            "api/chat"
        } else {
            "chat/completions"
        };
        let url = format!("{}/{route}", base_url.trim_end_matches('/'));
        let response = with_retry(|| async {
            let mut request = client()?.post(&url).json(&body);
            if let Some(key) = key {
                request = authorize(request, false, key)?;
            }
            if matches!(self.provider, ChatProvider::OpenRouter) {
                request = request
                    .header("HTTP-Referer", "https://github.com/SakethKanchi/parley")
                    .header("X-Title", "Parley");
            }
            request_json(request, &self.env, Some(provider), None).await
        })
        .await?;
        let content = if ollama {
            &response["message"]["content"]
        } else {
            &response["choices"][0]["message"]["content"]
        };
        non_blank(
            provider,
            self.env.redact(content.as_str().unwrap_or_default()),
        )
    }
}

macro_rules! chat_adapter {
    ($name:ident, $label:literal) => {
        #[derive(Debug)]
        pub struct $name(Chat);

        #[async_trait]
        impl Summarizer for $name {
            async fn summarize(&self, transcript: &str, meta: &Meta) -> Result<Notes> {
                let response = self
                    .0
                    .send(&build_summary_prompt(transcript, meta, false))
                    .await?;
                reply_notes($label, &response)
            }

            async fn ask(&self, prompt: &str) -> Result<String> {
                self.0.send(prompt).await
            }
        }
    };
}

chat_adapter!(Ollama, "Ollama");
chat_adapter!(OpenAi, "OpenAI");
chat_adapter!(OpenCode, "OpenCode");
chat_adapter!(OpenRouter, "OpenRouter");

impl Ollama {
    pub fn new(model: Option<&str>, env: &Env) -> Self {
        Self(Chat {
            provider: ChatProvider::Ollama,
            model: model.map(str::to_owned),
            env: env.clone(),
        })
    }
}

macro_rules! require_key {
    ($name:ident, $field:ident, $key:literal) => {
        impl $name {
            pub fn new(model: Option<&str>, env: &Env) -> Result<Self> {
                api_key(env.$field.api_key.as_deref(), $key, " in .env")?;
                Ok(Self(Chat {
                    provider: ChatProvider::$name,
                    model: model.map(str::to_owned),
                    env: env.clone(),
                }))
            }
        }
    };
}

require_key!(OpenAi, openai, "OPENAI_API_KEY");
require_key!(OpenCode, opencode, "OPENCODE_API_KEY");
require_key!(OpenRouter, openrouter, "OPENROUTER_API_KEY");

pub struct Gemini {
    model: String,
    env: Env,
}

impl fmt::Debug for Gemini {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Gemini")
            .field("model", &self.env.redact(&self.model))
            .field("api_keys", &"[redacted]")
            .finish()
    }
}

impl Gemini {
    pub fn new(model: Option<&str>, env: &Env) -> Result<Self> {
        api_key(env.gemini.api_key.as_deref(), "GEMINI_API_KEY", " in .env")?;
        let model = model.filter(|name| !name.is_empty()).ok_or_else(|| {
            Error::new("[GoogleGenerativeAI Error]: Must provide a model name. Example: genai.getGenerativeModel({ model: 'my-model-name' })")
        })?;
        let model = if model.contains('/') {
            model.into()
        } else {
            format!("models/{model}")
        };
        Ok(Self {
            model,
            env: env.clone(),
        })
    }

    async fn send(&self, prompt: &str, structured: bool) -> Result<String> {
        let mut url =
            Url::parse(&self.env.gemini.base_url).map_err(|error| Error::new(error.to_string()))?;
        let path = format!("{}:generateContent", self.model);
        url.path_segments_mut()
            .map_err(|()| Error::new("Invalid Gemini base URL"))?
            .pop_if_empty()
            .extend(path.split('/'));

        let body = json!({
            "generationConfig": if structured { notes_config() } else { json!({}) },
            "safetySettings": [],
            "contents": [{"role": "user", "parts": [{"text": prompt}]}],
        });
        let response = with_retry(|| async {
            let key = self.env.gemini.api_key.as_deref().unwrap();
            let request = authorize(client()?.post(url.clone()).json(&body), true, key)?;
            request_json(request, &self.env, Some("Gemini"), None).await
        })
        .await?;
        non_blank("Gemini", gemini_text(&response, &self.env)?)
    }
}

#[async_trait]
impl Summarizer for Gemini {
    async fn summarize(&self, transcript: &str, meta: &Meta) -> Result<Notes> {
        let text = self
            .send(&build_summary_prompt(transcript, meta, true), true)
            .await?;
        reply_notes("Gemini", &text)
    }

    async fn ask(&self, prompt: &str) -> Result<String> {
        self.send(prompt, false).await
    }
}

fn gemini_text(response: &Value, env: &Env) -> Result<String> {
    let blocked =
        |message: String| Error::new(env.redact(&format!("[GoogleGenerativeAI Error]: {message}")));
    if let Some(candidate) = response["candidates"]
        .as_array()
        .and_then(|list| list.first())
    {
        if let Some(reason) = candidate["finishReason"]
            .as_str()
            .filter(|reason| !matches!(*reason, "STOP" | "MAX_TOKENS"))
        {
            let mut message = format!("Candidate was blocked due to {reason}");
            add_block_detail(&mut message, &candidate["finishMessage"]);
            return Err(blocked(message));
        }
        let text: String = candidate["content"]["parts"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|part| part["text"].as_str())
            .collect();
        return Ok(env.redact(&text));
    }
    if let Some(feedback) = response["promptFeedback"].as_object() {
        let mut message = String::from("Text not available. Response was blocked");
        if let Some(reason) = feedback
            .get("blockReason")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            message.push_str(" due to ");
            message.push_str(reason);
        }
        if let Some(detail) = feedback.get("blockReasonMessage") {
            add_block_detail(&mut message, detail);
        }
        return Err(blocked(message));
    }
    Ok(String::new())
}

fn add_block_detail(message: &mut String, detail: &Value) {
    if let Some(detail) = detail.as_str().filter(|s| !s.is_empty()) {
        message.push_str(": ");
        message.push_str(detail);
    }
}

fn notes_config() -> Value {
    json!({
        "responseMimeType": "application/json",
        "responseSchema": {
            "type": "object",
            "properties": {
                "title": {"type": "string"},
                "tldr": {"type": "string"},
                "topics": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {
                            "title": {"type": "string"},
                            "points": {"type": "array", "items": {"type": "string"}}
                        },
                        "required": ["title", "points"]
                    }
                },
                "decisions": {"type": "array", "items": {"type": "string"}},
                "openQuestions": {"type": "array", "items": {"type": "string"}},
                "actionItems": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {
                            "assignee": {"type": "string"},
                            "task": {"type": "string"}
                        },
                        "required": ["task"]
                    }
                }
            },
            "required": ["title", "tldr", "topics", "decisions", "openQuestions", "actionItems"]
        }
    })
}

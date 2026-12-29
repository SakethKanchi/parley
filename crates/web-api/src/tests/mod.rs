mod api;
mod auth;
mod pages;
mod parity;
mod server;

use std::{
    fs,
    net::SocketAddr,
    path::PathBuf,
    sync::{
        Arc, LazyLock, Mutex, RwLock,
        atomic::{AtomicU64, Ordering},
    },
};

use axum::{
    Router,
    body::{Body, to_bytes},
    extract::ConnectInfo,
    http::{HeaderMap, Request, header},
};
use serde_json::{Value, json};
use store::{
    ActionItem, NewUser, Store, UtteranceContent,
    config::{GuildConfig, set_guild_config},
};
use tower::ServiceExt;

use crate::{AppState, BotControl, Channel, Env, LiveMeeting, SidecarControl, VoiceMember, router};

// Catalogs share a process-wide cache, but these test installs use different Ollama URLs.
static OLLAMA_CACHE_TEST: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

static INITIAL_PASSWORD: LazyLock<String> = LazyLock::new(test_secret);
static PASSWORD: LazyLock<String> = LazyLock::new(test_secret);
const DATE: &str = "2026-01-02T10:00:00.000Z";

fn test_secret() -> String {
    format!(
        "{:032x}{:016x}",
        rand::random::<u128>(),
        rand::random::<u64>()
    )
}

fn fixture_dir() -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let parent = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/web-api-fixtures");
    fs::create_dir_all(&parent).unwrap();
    loop {
        let dir = parent.join(format!(
            "suite-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        match fs::create_dir(&dir) {
            Ok(()) => return dir,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => panic!("{e}"),
        }
    }
}

fn env() -> Env {
    Env::new(
        summarizers::Env {
            ollama_url: "http://127.0.0.1:1".into(),
            ..Default::default()
        },
        String::new(),
        String::new(),
        "http://127.0.0.1:8000".into(),
    )
}

async fn state() -> AppState {
    let path = fixture_dir();
    let mut state = AppState::new(
        Arc::new(Store::open(":memory:").unwrap()),
        Arc::new(RwLock::new(env())),
        path.clone(),
    )
    .await
    .unwrap();
    state
        .store
        .with_connection(|db| {
            db.execute(
                "UPDATE users SET password_hash = ?1 WHERE id = 1",
                [store::users::hash_password(&INITIAL_PASSWORD)],
            )?;
            Ok(())
        })
        .unwrap();
    state.env_file = path.join(".env");
    state
}

struct Client {
    app: Router,
    cookie: Option<String>,
}

impl Client {
    fn new(state: &AppState) -> Self {
        Self {
            app: router(state.clone()),
            cookie: None,
        }
    }

    fn member(mut self, state: &AppState, id: i64) -> Self {
        self.cookie = Some(format!(
            "parley_session={}",
            state.store.create_session(id, None).unwrap().token
        ));
        self
    }

    fn changed_admin(state: &AppState) -> Self {
        state.store.set_password(1, &PASSWORD).unwrap();
        Self::new(state).member(state, 1)
    }

    async fn send(&self, method: &str, path: &str, body: Option<Value>) -> TestResponse {
        let body = body.map(|b| b.to_string());
        self.raw(method, path, body.as_deref(), &[]).await
    }

    async fn raw(
        &self,
        method: &str,
        path: &str,
        body: Option<&str>,
        headers: &[(&str, &str)],
    ) -> TestResponse {
        let mut req = Request::builder()
            .method(method)
            .uri(path)
            .header(header::HOST, "test.local")
            .extension(ConnectInfo(
                "127.0.0.1:54321".parse::<SocketAddr>().unwrap(),
            ));
        if let Some(cookie) = &self.cookie {
            req = req.header(header::COOKIE, cookie);
        }
        if body.is_some()
            && !headers
                .iter()
                .any(|(k, _)| k.eq_ignore_ascii_case("content-type"))
        {
            req = req.header(header::CONTENT_TYPE, "application/json");
        }
        for (name, value) in headers {
            req = req.header(*name, *value);
        }
        let req = req
            .body(Body::from(body.unwrap_or_default().to_owned()))
            .unwrap();
        let res = self.app.clone().oneshot(req).await.unwrap();
        let (parts, body) = res.into_parts();
        let bytes = to_bytes(body, usize::MAX).await.unwrap();
        TestResponse {
            status: parts.status.as_u16(),
            headers: parts.headers,
            text: String::from_utf8(bytes.to_vec()).unwrap(),
        }
    }

    async fn get(&self, path: &str) -> TestResponse {
        self.send("GET", path, None).await
    }
    async fn post(&self, path: &str, body: Value) -> TestResponse {
        self.send("POST", path, Some(body)).await
    }
    async fn login(&self, username: &str, password: &str) -> TestResponse {
        self.post(
            "/api/auth/login",
            json!({"username":username,"password":password}),
        )
        .await
    }

    fn session(&self, response: &TestResponse) -> Self {
        Self {
            app: self.app.clone(),
            cookie: Some(response.cookie()),
        }
    }
}

struct TestResponse {
    status: u16,
    headers: HeaderMap,
    text: String,
}

impl TestResponse {
    fn json(&self) -> Value {
        serde_json::from_str(&self.text).expect("expected a JSON response")
    }
    fn cookie(&self) -> String {
        self.headers[header::SET_COOKIE]
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_owned()
    }
}

fn member(state: &AppState, username: &str, password: &str, admin: bool) -> i64 {
    state
        .store
        .create_user(NewUser {
            username,
            email: None,
            password,
            is_admin: admin,
            must_change_password: false,
        })
        .unwrap()
        .id
}

fn meeting(state: &AppState, guild: &str, channel: &str, name: &str) -> i64 {
    state
        .store
        .create_meeting(Some(guild), Some(channel), Some(name), Some(DATE))
        .unwrap()
}

fn utterance(text: &str, start: i64) -> UtteranceContent {
    UtteranceContent {
        user_id: Some("u1".into()),
        display_name: Some("Alice".into()),
        start_ms: Some(start),
        end_ms: Some(start + 500),
        text: Some(text.into()),
    }
}

fn seed_todos(state: &AppState, guild: &str, id: i64, tasks: &[(Option<&str>, &str)]) {
    let tasks = tasks
        .iter()
        .map(|(assignee, task)| ActionItem {
            assignee: assignee.map(str::to_owned),
            task: (*task).into(),
        })
        .collect::<Vec<_>>();
    state
        .store
        .seed_todos(id, guild, &tasks, Some(DATE))
        .unwrap();
}

fn provider(state: &AppState, guild: &str, provider: &str) {
    set_guild_config(
        &state.store,
        guild,
        json!({"summarizerProvider":provider}).as_object().unwrap(),
    )
    .unwrap();
}

#[derive(Default)]
struct FakeBot {
    sessions: Mutex<Vec<LiveMeeting>>,
    guilds: Vec<Channel>,
    members: Vec<VoiceMember>,
    deployed: Mutex<Vec<String>>,
}

#[async_trait::async_trait]
impl BotControl for FakeBot {
    fn status(&self) -> Value {
        json!({"state":"ready","connected":true,"hasCreds":true,"user":{"tag":"Parley#1","id":"b1"},"guildCount":1,"error":null})
    }
    async fn start(&self) -> Result<Value, String> {
        Ok(json!({"ok":true}))
    }
    async fn restart(&self) -> Result<Value, String> {
        self.start().await
    }
    async fn stop(&self) -> Result<Value, String> {
        self.start().await
    }
    fn live_meetings(&self) -> Vec<LiveMeeting> {
        self.sessions.lock().unwrap().clone()
    }
    async fn stop_meeting(
        &self,
        guild: &str,
        channel: &str,
        meeting: Option<i64>,
    ) -> Result<Value, String> {
        let mut sessions = self.sessions.lock().unwrap();
        let before = sessions.len();
        sessions.retain(|s| {
            s.guild_id != guild
                || s.channel_id != channel
                || meeting.is_some_and(|id| s.meeting_id != id)
        });
        if sessions.len() == before && meeting.is_some() {
            Ok(json!({"ok":false,"error":"That recording has already ended. Nothing was stopped."}))
        } else if sessions.len() == before {
            Ok(json!({"ok":false,"error":"No active recording in that channel."}))
        } else {
            Ok(json!({"ok":true}))
        }
    }
    fn guilds(&self) -> Vec<Channel> {
        self.guilds.clone()
    }
    fn voice_channels(&self, _: &str) -> Vec<Channel> {
        [("20", "Standup"), ("21", "AFK")]
            .map(|(id, name)| Channel {
                id: id.into(),
                name: name.into(),
            })
            .into()
    }
    fn text_channels(&self, _: &str) -> Vec<Channel> {
        Vec::new()
    }
    fn voice_members(&self, _: &str, _: &str) -> Vec<VoiceMember> {
        self.members.clone()
    }
    async fn deploy_commands(&self, guild: &str) -> Result<(), String> {
        self.deployed.lock().unwrap().push(guild.into());
        Ok(())
    }
    async fn deliver(
        &self,
        _: &store::Meeting,
        _: &GuildConfig,
        _: &summarizers::Notes,
        _: &[pipeline::TalkTime],
    ) -> Result<(), String> {
        Ok(())
    }
}

#[derive(Default)]
struct FakeSidecar(Mutex<Vec<&'static str>>);

impl FakeSidecar {
    fn act(&self, action: &'static str) -> Value {
        self.0.lock().unwrap().push(action);
        json!({"ok":true,"state":self.status()["state"]})
    }
}

#[async_trait::async_trait]
impl SidecarControl for FakeSidecar {
    fn managed(&self) -> bool {
        true
    }
    fn status(&self) -> Value {
        let running = matches!(self.0.lock().unwrap().last(), Some(&("start" | "restart")));
        json!({"state":if running {"running"}else{"stopped"},"error":null,"running":running,"managed":true,
            "external":false,"url":"http://127.0.0.1:8000","log":[]})
    }
    async fn set_url(&self, _url: &str) -> Result<(), String> {
        self.0.lock().unwrap().push("set_url");
        Ok(())
    }
    async fn lease(&self) -> Result<Box<dyn Send + Sync>, String> {
        if self.status()["state"] != "running" {
            self.start().await?;
        }
        Ok(Box::new(()))
    }
    async fn start(&self) -> Result<Value, String> {
        Ok(self.act("start"))
    }
    async fn stop(&self) -> Result<Value, String> {
        Ok(self.act("stop"))
    }
    async fn restart(&self) -> Result<Value, String> {
        Ok(self.act("restart"))
    }
}

mod auth;
mod control;
mod meetings;
mod ollama_pull;
mod pages;
mod request;
mod system;
mod todos;
pub mod updates;

/// Dashboard operations for in-process callers such as the desktop app.
pub mod ops {
    pub use crate::meetings::{
        MeetingDetail, MeetingRetry, ask_recording, download, download_markdown, guild_analytics,
        guild_list, is_recording, is_reprocessing, live_sessions, meeting_action_items,
        meeting_detail, recent_meetings, remove_dashboard_meeting, remove_meeting, retry_failure,
        search_transcripts, start_merge, start_retry, stop_recording,
    };
    pub use crate::pages::action_items::{
        AssigneeCount, AssigneeCounts, UNASSIGNED_ASSIGNEE, assignee_counts, assignee_key,
        assignee_matches, assignee_name,
    };
    pub use crate::pages::analytics::{metric, percent, talk_duration};
    pub use crate::pages::format::{
        DayGroup, date_label, duration, initials, offset, parse_utc, person_index, short_time,
        talk_share,
    };
    pub use crate::pages::meeting::TopicMatcher;
    pub use crate::pages::meetings::{MeetingStatus, current_meeting_status, meeting_status};
    pub use crate::pages::search::{SearchGroup, group_search_hits, valid_search_query};
    pub use crate::system::{
        CONNECTION_ERROR, CredentialIssue, auto_join_channels, bot_status, control_bot,
        discord_invite_url, guild_text_channels, model_catalog, needs_onboarding,
        read_guild_config, save_command_webhook_secret, save_connection, save_guild_config,
        save_ollama_url, save_provider_key, save_update_check, setup_credentials, system_status,
    };
    pub use crate::todos::{apply_patch, delete_item, merge_items, restore_item};
    pub use crate::updates::check as check_for_updates;
    pub use crate::{Error, Result};
    pub use pipeline::RetryAction;
}

use std::{
    io,
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, RwLock},
    time::{SystemTime, UNIX_EPOCH},
};

use axum::{
    Json, Router,
    http::StatusCode,
    middleware,
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};
use store::{Store, secrets::Settings};
use stt_client::SttEnv;
use tokio::{net::TcpListener, task::JoinHandle};

pub use control::{BotControl, Channel, LiveMeeting, SidecarControl, VoiceMember};

pub struct Env {
    pub summarizers: summarizers::Env,
    pub settings: Settings,
}

impl Env {
    pub fn new(
        summarizers: summarizers::Env,
        discord_token: String,
        discord_client_id: String,
        stt_url: String,
    ) -> Self {
        let settings = Settings::new(
            summarizers.gemini.api_key.clone().unwrap_or_default(),
            summarizers.openai.api_key.clone().unwrap_or_default(),
            summarizers.opencode.api_key.clone().unwrap_or_default(),
            summarizers.openrouter.api_key.clone().unwrap_or_default(),
            discord_token,
            discord_client_id,
            stt_url,
        );
        Self {
            summarizers,
            settings,
        }
    }

    pub fn stt<'a>(&'a self, whisper_models_dir: &'a Path) -> SttEnv<'a> {
        SttEnv {
            stt_url: Some(&self.settings.stt_url),
            openai_base_url: Some(&self.summarizers.openai.base_url),
            openai_api_key: self.summarizers.openai.api_key.as_deref(),
            whisper_models_dir: Some(whisper_models_dir),
        }
    }
}

#[derive(Clone)]
pub struct AppState {
    pub store: Arc<Store>,
    pub env: Arc<RwLock<Env>>,
    pub bot: Option<Arc<dyn BotControl>>,
    pub sidecar: Option<Arc<dyn SidecarControl>>,
    pub data_dir: PathBuf,
    whisper_models_dir: PathBuf,
    /// The file for settings saves.
    pub env_file: PathBuf,
    proxy: request::TrustedProxy,
    login_limiter: Arc<Mutex<auth::LoginLimiter>>,
    auth_writes: Arc<Mutex<()>>,
    /// Meetings a dashboard retry is reprocessing right now; the bot does not report these.
    retrying: Arc<Mutex<std::collections::HashSet<i64>>>,
    retry_failures: Arc<Mutex<std::collections::HashMap<i64, &'static str>>>,
    api_merges: Arc<Mutex<std::collections::HashMap<i64, usize>>>,
    ollama_pull: Arc<Mutex<Option<ollama_pull::Pull>>>,
    clock: Arc<dyn Fn() -> u64 + Send + Sync>,
    pub updates: Arc<updates::Updates>,
}

impl AppState {
    pub async fn new(
        store: Arc<Store>,
        env: Arc<RwLock<Env>>,
        data_dir: PathBuf,
    ) -> io::Result<Self> {
        blocking({
            let store = store.clone();
            move || store.install_users().map_err(io::Error::other)
        })
        .await?;
        let env_file = data_dir.join(".env");
        Ok(Self {
            store,
            env,
            bot: None,
            sidecar: None,
            whisper_models_dir: stt_client::whisper_models_dir(&data_dir),
            data_dir,
            env_file,
            proxy: request::TrustedProxy::parse("loopback")?,
            login_limiter: Arc::default(),
            auth_writes: Arc::default(),
            retrying: Arc::default(),
            retry_failures: Arc::default(),
            api_merges: Arc::default(),
            ollama_pull: Arc::default(),
            clock: Arc::new(|| {
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_millis() as u64
            }),
            updates: Arc::new(updates::Updates::new(updates::Frequency::Daily)),
        })
    }

    pub fn with_clock(mut self, clock: impl Fn() -> u64 + Send + Sync + 'static) -> Self {
        self.clock = Arc::new(clock);
        self
    }

    pub fn with_trusted_proxy(mut self, value: &str) -> io::Result<Self> {
        self.proxy = request::TrustedProxy::parse(value)?;
        Ok(self)
    }

    pub fn with_update_check(mut self, frequency: updates::Frequency) -> Self {
        self.updates = Arc::new(updates::Updates::new(frequency));
        self
    }

    /// Whether a recording, retry or merge is unfinished. This blocks on the database.
    /// The bot reports only its own meetings, API merges leave the status alone, and a retry
    /// is already `done` while its notes are being delivered.
    pub fn has_unfinished_meetings(&self) -> bool {
        if !meetings::retrying(self).is_empty() {
            return true;
        }
        let merges = self.api_merges.lock().unwrap_or_else(|e| e.into_inner());
        if !merges.is_empty() {
            return true;
        }
        drop(merges);
        self.store
            .find_orphaned_meetings()
            .map_or(true, |meetings| !meetings.is_empty())
    }

    async fn db<T, F>(&self, f: F) -> Result<T>
    where
        T: Send + 'static,
        F: FnOnce(&Store) -> Result<T> + Send + 'static,
    {
        let store = self.store.clone();
        tokio::task::spawn_blocking(move || f(&store))
            .await
            .map_err(|_| Error::internal())?
    }
}

pub fn router(state: AppState) -> Router {
    let data = meetings::routes()
        .merge(todos::routes())
        .merge(system::routes())
        .merge(auth::users_routes())
        .route_layer(middleware::from_fn(auth::require_password_changed));
    let api = data
        .merge(auth::routes())
        .fallback(auth::api_missing)
        .method_not_allowed_fallback(auth::api_missing)
        .layer(middleware::from_fn(request::same_origin));
    Router::new()
        .nest("/api", api)
        .merge(pages::routes())
        .fallback(pages::not_found)
        .with_state(state.clone())
        .layer(middleware::from_fn_with_state(state, request::prepare))
}

pub async fn serve(
    state: AppState,
    host: &str,
    port: u16,
) -> io::Result<(SocketAddr, JoinHandle<io::Result<()>>)> {
    let (listener, app) = prepare_server(state, host, port, 10).await?;
    let address = listener.local_addr()?;
    let server = tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
    });
    Ok((address, server))
}

async fn prepare_server(
    state: AppState,
    host: &str,
    port: u16,
    attempts: usize,
) -> io::Result<(TcpListener, Router)> {
    let default_password = blocking({
        let store = state.store.clone();
        move || {
            store.backfill_todos().map_err(io::Error::other)?;
            store.purge_expired_sessions().map_err(io::Error::other)?;
            store.default_password_active().map_err(io::Error::other)
        }
    })
    .await?;
    let app = router(state);
    let listener = bind(host, port, attempts).await?;
    if host != "localhost" && host != "127.0.0.1" && default_password {
        eprintln!(
            "[web] SECURITY: the dashboard is bound to {host} and an account still uses the seeded default password."
        );
    }
    Ok((listener, app))
}

async fn bind(host: &str, mut port: u16, attempts: usize) -> io::Result<TcpListener> {
    for _ in 1..attempts {
        match TcpListener::bind((host, port)).await {
            Err(error)
                if error.kind() == io::ErrorKind::AddrInUse && port != 0 && port < u16::MAX =>
            {
                eprintln!("[web] port {port} in use, trying {}", port + 1);
                port += 1;
            }
            result => return result,
        }
    }
    TcpListener::bind((host, port)).await
}

async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> io::Result<T> + Send + 'static,
) -> io::Result<T> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(io::Error::other)?
}

pub type Result<T> = std::result::Result<T, Error>;
type Reply = Result<Json<Value>>;

#[derive(Debug)]
pub struct Error {
    status: StatusCode,
    body: Value,
}

impl Error {
    fn new(status: StatusCode, message: impl Into<String>) -> Self {
        Self {
            status,
            body: json!({"error": message.into()}),
        }
    }

    fn bad(message: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, message)
    }

    fn missing(message: impl Into<String>) -> Self {
        Self::new(StatusCode::NOT_FOUND, message)
    }

    fn failed(message: impl Into<String>) -> Self {
        Self::new(StatusCode::INTERNAL_SERVER_ERROR, message)
    }

    fn internal() -> Self {
        Self::failed("Internal Server Error")
    }

    fn upstream(message: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_GATEWAY, message)
    }

    pub fn status(&self) -> StatusCode {
        self.status
    }

    /// The human-readable message, for pages that show the error inline.
    pub fn message(&self) -> &str {
        self.body["error"]
            .as_str()
            .unwrap_or("Something went wrong.")
    }
}

impl IntoResponse for Error {
    fn into_response(self) -> Response {
        (self.status, Json(self.body)).into_response()
    }
}

impl From<store::Error> for Error {
    fn from(error: store::Error) -> Self {
        match error {
            store::Error::MeetingBusy => Self::new(StatusCode::CONFLICT, error.to_string()),
            _ => Self::internal(),
        }
    }
}

// Pipeline functions mix synchronous store calls and async provider I/O.
async fn pipeline_task<T: Send + 'static>(
    f: impl FnOnce() -> Result<T> + Send + 'static,
) -> Result<T> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|_| Error::internal())?
}

fn audio_dir(data_dir: &Path, id: i64) -> PathBuf {
    data_dir.join("audio").join(id.to_string())
}

#[cfg(test)]
mod tests;

mod auth;
mod control;
mod meetings;
mod pages;
mod request;
mod system;
mod todos;

use std::{
    io,
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, RwLock},
    time::{SystemTime, UNIX_EPOCH},
};

use axum::{
    Json, Router,
    extract::Request,
    http::{Method, StatusCode},
    middleware,
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};
use store::{Store, secrets::Settings};
use stt_client::SttEnv;
use tokio::{net::TcpListener, task::JoinHandle};
use tower::ServiceExt;
use tower_http::services::{ServeDir, ServeFile};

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

    pub fn stt(&self) -> SttEnv<'_> {
        SttEnv {
            stt_url: Some(&self.settings.stt_url),
            openai_base_url: Some(&self.summarizers.openai.base_url),
            openai_api_key: self.summarizers.openai.api_key.as_deref(),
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
    pub env_file: PathBuf,
    pub dist: PathBuf,
    /// `PARLEY_DASHBOARD=next` serves the server-rendered dashboard instead of the React build.
    pub dashboard_next: bool,
    proxy: request::TrustedProxy,
    login_limiter: Arc<Mutex<auth::LoginLimiter>>,
    auth_writes: Arc<Mutex<()>>,
    /// Meetings a dashboard retry is reprocessing right now; the bot does not report these.
    retrying: Arc<Mutex<std::collections::HashSet<i64>>>,
    retry_failures: Arc<Mutex<std::collections::HashMap<i64, &'static str>>>,
    api_merges: Arc<Mutex<std::collections::HashMap<i64, usize>>>,
    clock: Arc<dyn Fn() -> u64 + Send + Sync>,
}

impl AppState {
    pub async fn new(
        store: Arc<Store>,
        env: Arc<RwLock<Env>>,
        data_dir: PathBuf,
    ) -> io::Result<Self> {
        let proxy =
            request::TrustedProxy::parse(&std::env::var("TRUSTED_PROXY").unwrap_or_default())?;
        blocking({
            let store = store.clone();
            move || store.install_users().map_err(io::Error::other)
        })
        .await?;
        let env_file = std::env::var_os("PARLEY_ENV_FILE")
            .filter(|s| !s.is_empty())
            .map_or_else(|| data_dir.join(".env"), PathBuf::from);
        Ok(Self {
            store,
            env,
            bot: None,
            sidecar: None,
            data_dir,
            env_file,
            dist: PathBuf::from("web/dist"),
            dashboard_next: std::env::var("PARLEY_DASHBOARD").is_ok_and(|v| v == "next"),
            proxy,
            login_limiter: Arc::default(),
            auth_writes: Arc::default(),
            retrying: Arc::default(),
            retry_failures: Arc::default(),
            api_merges: Arc::default(),
            clock: Arc::new(|| {
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_millis() as u64
            }),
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
    let mut app = Router::new().nest("/api", api);
    if state.dashboard_next {
        app = app.merge(pages::routes()).fallback(pages::not_found);
    } else if state.dist.exists() {
        let dist = state.dist.clone();
        app = app.fallback(move |req| static_file(dist, req));
    }
    app.with_state(state.clone())
        .layer(middleware::from_fn_with_state(state, request::prepare))
}

async fn static_file(dist: PathBuf, req: Request) -> Response {
    let files = ServeDir::new(&dist);
    // Express may serve an actual file at /api*, but that prefix never gets the SPA.
    if !matches!(*req.method(), Method::GET | Method::HEAD) {
        return StatusCode::NOT_FOUND.into_response();
    }
    if req.uri().path().starts_with("/api") {
        files.oneshot(req).await.unwrap().into_response()
    } else {
        files
            .fallback(ServeFile::new(dist.join("index.html")))
            .oneshot(req)
            .await
            .unwrap()
            .into_response()
    }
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

type Result<T> = std::result::Result<T, Error>;
type Reply = Result<Json<Value>>;

#[derive(Debug)]
struct Error {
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

    /// The human-readable message, for pages that show the error inline.
    fn message(&self) -> &str {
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

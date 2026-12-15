//! Server-rendered dashboard pages, served when `PARLEY_DASHBOARD=next`.

use std::sync::{Arc, LazyLock};

use askama::Template;
use axum::{
    Extension, Form, Router,
    extract::{Path, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    middleware,
    response::{Html, IntoResponse, Redirect, Response},
    routing::{get, post},
};
use store::users::PublicUser;

use crate::{
    AppState, Error, Result,
    auth::SessionUser,
    meetings::{Guild, guild_list},
    request::{self, Client},
};

const GUILD_COOKIE: &str = "parley_guild";

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/", get(meetings))
        .route("/guild", post(switch_guild))
        .route("/static/{file}", get(static_asset))
        .layer(middleware::from_fn(request::same_origin))
}

/// What every page's sidebar and top bar need.
struct Shell {
    user: Arc<PublicUser>,
    guilds: Vec<Guild>,
    current: usize,
    path: &'static str,
}

impl Shell {
    /// `None` means the visitor is signed out and should be sent to sign in.
    async fn load(
        state: &AppState,
        session: SessionUser,
        headers: &HeaderMap,
        path: &'static str,
    ) -> Result<Option<Self>> {
        let Some(user) = session.user else {
            return Ok(None);
        };
        let guilds = guild_list(state).await?;
        let chosen = cookie(headers, GUILD_COOKIE);
        let current = guilds
            .iter()
            .position(|g| Some(g.id.as_str()) == chosen)
            .unwrap_or(0);
        Ok(Some(Self {
            user,
            guilds,
            current,
            path,
        }))
    }

    fn guild(&self) -> Option<&Guild> {
        self.guilds.get(self.current)
    }

    fn initial(&self) -> char {
        self.guild()
            .and_then(|g| g.name.chars().next())
            .map_or('?', |c| c.to_ascii_uppercase())
    }
}

fn render(page: impl Template) -> Result<Response> {
    let html = page.render().map_err(|_| Error::internal())?;
    Ok(Html(html).into_response())
}

fn sign_in() -> Response {
    Redirect::to("/login").into_response()
}

#[derive(Template)]
#[template(path = "meetings.html")]
struct MeetingsPage {
    shell: Shell,
}

async fn meetings(
    State(state): State<AppState>,
    Extension(session): Extension<SessionUser>,
    headers: HeaderMap,
) -> Result<Response> {
    match Shell::load(&state, session, &headers, "/").await? {
        Some(shell) => render(MeetingsPage { shell }),
        None => Ok(sign_in()),
    }
}

#[derive(serde::Deserialize)]
struct SwitchGuild {
    guild: String,
    #[serde(default)]
    next: String,
}

/// Remembers the chosen server in a cookie, then returns to the page the switcher was on.
async fn switch_guild(
    State(state): State<AppState>,
    Extension(session): Extension<SessionUser>,
    Extension(client): Extension<Client>,
    Form(form): Form<SwitchGuild>,
) -> Result<Response> {
    if session.user.is_none() {
        return Ok(sign_in());
    }
    let back = Redirect::to(local_path(&form.next));
    if !guild_list(&state).await?.iter().any(|g| g.id == form.guild) {
        return Ok(back.into_response());
    }
    let cookie = format!(
        "{GUILD_COOKIE}={}; Path=/; HttpOnly; SameSite=Lax; Max-Age=31536000{}",
        form.guild,
        if client.secure { "; Secure" } else { "" }
    );
    let cookie = HeaderValue::from_str(&cookie).map_err(|_| Error::internal())?;
    Ok(([(header::SET_COOKIE, cookie)], back).into_response())
}

/// Only same-site paths; anything a browser could read as another origin becomes `/`.
fn local_path(next: &str) -> &str {
    let local = next.starts_with('/')
        && !next.starts_with("//")
        && !next.contains('\\')
        && !next.chars().any(char::is_control);
    if local { next } else { "/" }
}

fn cookie<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|line| line.to_str().ok())
        .flat_map(|line| line.split(';'))
        .filter_map(|pair| pair.split_once('='))
        .find(|(key, _)| key.trim() == name)
        .map(|(_, value)| value.trim())
}

struct Asset {
    url: String,
    mime: &'static str,
    bytes: &'static [u8],
}

macro_rules! asset {
    ($name:literal, $mime:literal) => {
        (
            $name,
            $mime,
            include_bytes!(concat!("../assets/", $name)) as &[u8],
        )
    };
}

/// Embedded files, served under a content hash so browsers can cache them forever.
static ASSETS: LazyLock<Vec<(&str, Asset)>> = LazyLock::new(|| {
    [
        asset!("app.css", "text/css; charset=utf-8"),
        asset!("htmx.min.js", "text/javascript; charset=utf-8"),
        asset!("hx-sse.min.js", "text/javascript; charset=utf-8"),
        asset!("InterVariable.woff2", "font/woff2"),
    ]
    .into_iter()
    .map(|(name, mime, bytes)| {
        let (stem, ext) = name.rsplit_once('.').unwrap();
        let hash = bytes.iter().fold(0xcbf2_9ce4_8422_2325_u64, |h, &b| {
            (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
        });
        let url = format!("/static/{stem}.{hash:016x}.{ext}");
        (name, Asset { url, mime, bytes })
    })
    .collect()
});

/// The hashed URL of an embedded file; templates call this for every asset link.
fn asset(name: &str) -> &'static str {
    let (_, asset) = ASSETS
        .iter()
        .find(|(n, _)| *n == name)
        .unwrap_or_else(|| panic!("no embedded asset named {name}"));
    &asset.url
}

async fn static_asset(Path(file): Path<String>) -> Response {
    let Some((_, asset)) = ASSETS
        .iter()
        .find(|(_, a)| a.url.strip_prefix("/static/") == Some(file.as_str()))
    else {
        return StatusCode::NOT_FOUND.into_response();
    };
    (
        [
            (header::CONTENT_TYPE, asset.mime),
            (header::CACHE_CONTROL, "public, max-age=31536000, immutable"),
        ],
        asset.bytes,
    )
        .into_response()
}

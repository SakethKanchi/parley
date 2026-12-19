//! Server-rendered dashboard pages.
//!
//! Every page handler takes a [`Shell`]: the extractor sends signed-out visitors to
//! `/login` and users who must replace a seeded password to `/password`.

mod account;
pub(crate) mod action_items;
pub(crate) mod analytics;
mod assets;
mod auth;
mod first_run;
pub(crate) mod format;
mod live;
pub(crate) mod meeting;
pub(crate) mod meetings;
pub(crate) mod search;
mod settings;
mod todos;

use std::sync::Arc;

use askama::Template;
use axum::{
    Extension, Form, Router,
    extract::{FromRequestParts, State},
    http::{HeaderMap, HeaderValue, Method, StatusCode, Uri, header, request::Parts},
    middleware,
    response::{Html, IntoResponse, Redirect, Response},
    routing::post,
};
use store::users::PublicUser;

pub(crate) use assets::asset;
pub(crate) use format::{Clock, duration, initials, offset, person_color};

use crate::{
    AppState, Error, Result,
    auth::SessionUser,
    meetings::{Guild, guild_list, is_recording},
    request::{self, Client},
};

const GUILD_COOKIE: &str = "parley_guild";

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/guild", post(switch_guild))
        .merge(assets::routes())
        .merge(auth::routes())
        .merge(meetings::routes())
        .merge(meeting::routes())
        .merge(live::routes())
        .merge(action_items::routes())
        .merge(search::routes())
        .merge(analytics::routes())
        .merge(settings::routes())
        .merge(account::routes())
        .merge(first_run::routes())
        .merge(todos::routes())
        .layer(middleware::from_fn(request::same_origin))
}

/// The signed-in user plus what every page's sidebar and top bar need.
pub(crate) struct Shell {
    pub user: Arc<PublicUser>,
    pub guilds: Vec<Guild>,
    pub current: usize,
    pub recording: bool,
    /// The request path, used to mark the current page and to return after a server switch.
    pub path: String,
    /// Formats dates in the viewer's time zone.
    pub clock: Clock,
    /// A newer Parley release, shown to admins because only they can update.
    pub update: Option<crate::updates::Release>,
}

impl Shell {
    pub fn guild(&self) -> Option<&Guild> {
        self.guilds.get(self.current)
    }

    /// Selects a server for this page without changing the stored selection.
    pub(super) fn select_guild(&mut self, id: &str, state: &AppState) -> bool {
        let Some(index) = self.guilds.iter().position(|guild| guild.id == id) else {
            return false;
        };
        self.current = index;
        self.recording = is_recording(state, id);
        true
    }

    pub fn initial(&self) -> char {
        self.guild()
            .and_then(|g| g.name.chars().next())
            .map_or('?', |c| c.to_ascii_uppercase())
    }

    /// Whether the sidebar link to `href` is the current section. Meeting pages belong to `/`.
    pub fn is_current(&self, href: &str) -> bool {
        match href {
            "/" => self.path == "/" || self.path.starts_with("/meetings/"),
            _ => self.path == href || self.path.starts_with(&format!("{href}/")),
        }
    }
}

impl FromRequestParts<AppState> for Shell {
    type Rejection = Response;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> std::result::Result<Self, Response> {
        let Some(session) = parts.extensions.get::<SessionUser>() else {
            return Err(Error::internal().into_response());
        };
        let navigation = matches!(parts.method, Method::GET | Method::HEAD);
        let user = match &session.user {
            Some(user) if !user.must_change_password => Arc::clone(user),
            user => {
                let page = if user.is_some() {
                    "/password"
                } else {
                    "/login"
                };
                let current = if is_htmx(&parts.headers) {
                    htmx_current_url(&parts.headers)
                } else {
                    None
                };
                let next = current
                    .as_ref()
                    .or(navigation.then_some(&parts.uri))
                    .and_then(Uri::path_and_query)
                    .map_or("/", |path| path.as_str());
                return Err(auth_redirect(&parts.headers, page, next));
            }
        };
        if navigation && crate::system::needs_onboarding(state) {
            return Err(first_run::gate(user.is_admin));
        }
        let guilds = guild_list(state)
            .await
            .map_err(IntoResponse::into_response)?;
        let chosen = cookie(&parts.headers, GUILD_COOKIE);
        let current = guilds
            .iter()
            .position(|g| Some(g.id.as_str()) == chosen)
            .unwrap_or(0);
        let recording = guilds
            .get(current)
            .is_some_and(|guild| is_recording(state, &guild.id));
        Ok(Self {
            update: user.is_admin.then(|| state.updates.available()).flatten(),
            user,
            guilds,
            current,
            recording,
            path: parts.uri.path().to_owned(),
            clock: Clock::new(cookie(&parts.headers, "parley_tz"), (state.clock)()),
        })
    }
}

pub(crate) fn render(page: impl Template) -> Result<Response> {
    let html = page.render().map_err(|_| Error::internal())?;
    Ok(Html(html).into_response())
}

pub(crate) fn to_login() -> Response {
    Redirect::to("/login").into_response()
}

pub(super) fn is_htmx(headers: &HeaderMap) -> bool {
    headers
        .get("hx-request")
        .is_some_and(|value| value == "true")
}

fn htmx_current_url(headers: &HeaderMap) -> Option<Uri> {
    headers.get("hx-current-url")?.to_str().ok()?.parse().ok()
}

fn auth_url<'a>(page: &'a str, next: &str) -> std::borrow::Cow<'a, str> {
    let next = local_path(next);
    if next == "/" {
        return page.into();
    }
    let query = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("next", next)
        .finish();
    format!("{page}?{query}").into()
}

pub(super) fn auth_redirect(headers: &HeaderMap, page: &str, next: &str) -> Response {
    let target = auth_url(page, next);
    let response = if is_htmx(headers) {
        (StatusCode::NO_CONTENT, [("hx-redirect", target.as_ref())]).into_response()
    } else {
        Redirect::to(&target).into_response()
    };
    (
        [
            (header::CACHE_CONTROL, "no-store"),
            (header::VARY, "HX-Request"),
        ],
        response,
    )
        .into_response()
}

#[derive(Template)]
#[template(path = "not_found.html")]
struct NotFound<'a> {
    shell: Shell,
    path: &'a str,
}

#[derive(Template)]
#[template(path = "not_found_bare.html")]
struct BareNotFound<'a> {
    path: &'a str,
}

pub(super) async fn not_found(
    uri: Uri,
    shell: std::result::Result<Shell, Response>,
) -> Result<Response> {
    let path = uri.path();
    let mut page = match shell {
        Ok(shell) => render(NotFound { shell, path })?,
        Err(_) => render(BareNotFound { path })?,
    };
    *page.status_mut() = StatusCode::NOT_FOUND;
    page.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(page)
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
    headers: HeaderMap,
    Form(form): Form<SwitchGuild>,
) -> Result<Response> {
    match &session.user {
        None => return Ok(auth_redirect(&headers, "/login", &form.next)),
        Some(user) if user.must_change_password => {
            return Ok(auth_redirect(&headers, "/password", &form.next));
        }
        Some(_) => {}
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
pub(crate) fn local_path(next: &str) -> &str {
    let local = next.starts_with('/')
        && !next.starts_with("//")
        && !next.contains('\\')
        && !next.chars().any(char::is_control);
    if local { next } else { "/" }
}

pub(crate) fn cookie<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|line| line.to_str().ok())
        .flat_map(|line| line.split(';'))
        .filter_map(|pair| pair.split_once('='))
        .find(|(key, _)| key.trim() == name)
        .map(|(_, value)| value.trim())
}

use std::{
    collections::HashMap,
    sync::Arc,
    time::{Duration, UNIX_EPOCH},
};

use axum::{
    Extension, Json, Router,
    extract::{Path, Request, State},
    http::{HeaderValue, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, patch, post},
};
use serde_json::{Value, json};
use setup::javascript::{js_trim, js_truthy};
use store::users::{NewUser, PublicUser, Session, UserPatch};

use crate::{
    AppState, Error, Reply, Result,
    request::{Client, js_string, path_id},
};

const PASSWORD_MIN: usize = 8;
const MAX_LOCKOUT_MS: u64 = 15 * 60_000;
const MAX_LOGIN_ENTRIES: usize = 10_000;

#[derive(Default)]
pub(crate) struct LoginLimiter(HashMap<String, Entry>);

#[derive(Default)]
struct Entry {
    failures: u8,
    strikes: u32,
    locked_until: u64,
    last_failure: u64,
}

#[cfg(test)]
#[test]
fn login_rate_limiter_caps_unlocked_entries_and_preserves_lockouts() {
    let mut limiter = LoginLimiter::default();
    for _ in 0..5 {
        limiter.fail("locked".into(), 1);
    }
    for i in 0..MAX_LOGIN_ENTRIES + 10 {
        limiter.fail(i.to_string(), 2 + i as u64);
    }
    assert!(limiter.0.len() <= MAX_LOGIN_ENTRIES);
    assert!(
        limiter
            .retry_after("locked", MAX_LOGIN_ENTRIES as u64 + 12)
            .is_some()
    );
    assert!(!limiter.0.contains_key("0"));
}

impl LoginLimiter {
    pub(crate) fn retry_after(&self, key: &str, now: u64) -> Option<u64> {
        self.0
            .get(key)
            .filter(|e| e.locked_until > now)
            .map(|e| (e.locked_until - now).div_ceil(1000))
    }

    pub(crate) fn fail(&mut self, key: String, now: u64) {
        if self.0.len() > 1000 {
            self.0.retain(|_, entry| {
                entry.locked_until > now || now.saturating_sub(entry.last_failure) <= MAX_LOCKOUT_MS
            });
        }
        let entry = self.0.entry(key).or_default();
        if now.saturating_sub(entry.last_failure) > MAX_LOCKOUT_MS {
            *entry = Entry::default();
        }
        entry.failures += 1;
        entry.last_failure = now;
        if entry.failures == 5 {
            entry.failures = 0;
            entry.locked_until = now + (30_000_u64 << entry.strikes.min(5)).min(MAX_LOCKOUT_MS);
            entry.strikes = entry.strikes.saturating_add(1);
        }
        if self.0.len() > MAX_LOGIN_ENTRIES
            && let Some(key) = self
                .0
                .iter()
                .filter(|(_, entry)| entry.locked_until <= now)
                .min_by_key(|(_, entry)| entry.last_failure)
                .map(|(key, _)| key.clone())
        {
            self.0.remove(&key);
        }
    }
}

#[derive(Clone)]
pub(crate) struct SessionUser {
    pub token: Option<String>,
    pub user: Option<Arc<PublicUser>>,
}

impl SessionUser {
    fn user(&self) -> Result<&PublicUser> {
        self.user
            .as_deref()
            .ok_or_else(|| Error::new(StatusCode::UNAUTHORIZED, "Not authenticated."))
    }

    fn changed(&self) -> Result<()> {
        if self.user()?.must_change_password {
            return Err(Error {
                status: StatusCode::FORBIDDEN,
                body: json!({
                    "error": "Set a new password before using the dashboard.",
                    "code": "PASSWORD_CHANGE_REQUIRED",
                }),
            });
        }
        Ok(())
    }
}

pub(crate) async fn require_password_changed(
    Extension(session): Extension<SessionUser>,
    req: Request,
    next: Next,
) -> Result<Response> {
    session.changed()?;
    Ok(next.run(req).await)
}

async fn require_auth(
    Extension(session): Extension<SessionUser>,
    req: Request,
    next: Next,
) -> Result<Response> {
    session.user()?;
    Ok(next.run(req).await)
}

pub(crate) async fn require_admin(
    Extension(session): Extension<SessionUser>,
    req: Request,
    next: Next,
) -> Result<Response> {
    if !session.user.as_ref().is_some_and(|u| u.is_admin) {
        return Err(Error::new(StatusCode::FORBIDDEN, "Admin access required."));
    }
    Ok(next.run(req).await)
}

pub(crate) async fn api_missing(Extension(session): Extension<SessionUser>) -> Result<Response> {
    session.changed()?;
    Err(Error::missing("Not Found"))
}

pub(crate) fn users_routes() -> Router<AppState> {
    Router::new()
        .route("/users", get(list_users).post(create_user))
        .route("/users/{id}/password", post(reset_password))
        .route("/users/{id}", patch(update_user).delete(delete_user))
        .route_layer(middleware::from_fn(require_admin))
}

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/auth/password", post(change_password))
        .route_layer(middleware::from_fn(require_auth))
        .route("/auth/login", post(login))
        .route("/auth/logout", post(logout))
        .route("/auth/me", get(me))
}

pub(crate) fn cookie(session: Option<Session>, secure: bool) -> Result<HeaderValue> {
    let (token, expires) = if let Some(session) = session {
        let expires = chrono::DateTime::parse_from_rfc3339(&session.expires_at)
            .map_err(|_| Error::internal())?;
        (
            session.token,
            UNIX_EPOCH + Duration::from_secs(expires.timestamp() as u64),
        )
    } else {
        (String::new(), UNIX_EPOCH)
    };
    HeaderValue::from_str(&format!(
        "parley_session={token}; Path=/; HttpOnly; SameSite=Lax; Expires={}{}",
        httpdate::fmt_http_date(expires),
        if secure { "; Secure" } else { "" }
    ))
    .map_err(|_| Error::internal())
}

fn with_cookie(value: Value, session: Option<Session>, secure: bool) -> Result<Response> {
    Ok((
        [(header::SET_COOKIE, cookie(session, secure)?)],
        Json(value),
    )
        .into_response())
}

pub(crate) enum SignInError {
    /// Too many failures from this address for this username; retry after this many seconds.
    Locked(u64),
    Failed(Error),
}

impl SignInError {
    pub(crate) fn into_error(self) -> Error {
        match self {
            Self::Locked(seconds) => Error::new(
                StatusCode::TOO_MANY_REQUESTS,
                format!("Too many failed login attempts. Try again in {seconds}s."),
            ),
            Self::Failed(error) => error,
        }
    }
}

/// Checks the login rate limit and the credentials, then opens a session.
pub(crate) async fn sign_in(
    state: &AppState,
    client: &Client,
    username: String,
    password: String,
) -> std::result::Result<(PublicUser, Session), SignInError> {
    if username.is_empty() || password.is_empty() {
        return Err(SignInError::Failed(Error::bad(
            "Username and password are required.",
        )));
    }
    let key = format!("{}|{}", client.ip, username.to_lowercase());
    let limiter = state.login_limiter.clone();
    let clock = state.clock.clone();
    let auth_writes = state.auth_writes.clone();
    state
        .db(move |db| {
            let _auth = auth_writes.lock().map_err(|_| Error::internal())?;
            let mut limiter = limiter.lock().map_err(|_| Error::internal())?;
            if let Some(seconds) = limiter.retry_after(&key, clock()) {
                return Ok(Err(SignInError::Locked(seconds)));
            }
            let Some(user) = db.authenticate(&username, &password)? else {
                limiter.fail(key, clock());
                return Err(Error::new(
                    StatusCode::UNAUTHORIZED,
                    "Invalid username or password.",
                ));
            };
            limiter.0.remove(&key);
            let session = db.create_session(user.id, None)?;
            Ok(Ok((user, session)))
        })
        .await
        .map_err(SignInError::Failed)?
}

async fn login(
    State(state): State<AppState>,
    Extension(client): Extension<Client>,
    Extension(body): Extension<Value>,
) -> Result<Response> {
    let username = js_trim(&js_string(&body["username"])).to_owned();
    let password = js_string(&body["password"]);
    match sign_in(&state, &client, username, password).await {
        Ok((user, session)) => {
            with_cookie(json!({"ok":true,"user":user}), Some(session), client.secure)
        }
        Err(SignInError::Locked(seconds)) => Ok((
            [(header::RETRY_AFTER, seconds.to_string())],
            SignInError::Locked(seconds).into_error(),
        )
            .into_response()),
        Err(SignInError::Failed(error)) => Err(error),
    }
}

/// Deletes the session behind `token`, if any.
pub(crate) async fn sign_out(state: &AppState, token: Option<String>) -> Result<()> {
    if let Some(token) = token.filter(|t| !t.is_empty()) {
        state.db(move |db| Ok(db.delete_session(&token)?)).await?;
    }
    Ok(())
}

async fn logout(
    State(state): State<AppState>,
    Extension(client): Extension<Client>,
    Extension(session): Extension<SessionUser>,
) -> Result<Response> {
    sign_out(&state, session.token).await?;
    with_cookie(json!({"ok":true}), None, client.secure)
}

async fn me(State(state): State<AppState>, Extension(session): Extension<SessionUser>) -> Reply {
    let active = state.db(|db| Ok(db.default_password_active()?)).await?;
    Ok(Json(
        json!({"authEnabled":true,"user":session.user.as_deref(),"defaultPasswordActive":active}),
    ))
}

pub(crate) fn min_password(password: &str, label: &str) -> Result<()> {
    if password.encode_utf16().count() < PASSWORD_MIN {
        return Err(Error::bad(format!(
            "{label} must be at least {PASSWORD_MIN} characters."
        )));
    }
    Ok(())
}

/// Sets the signed-in user's password, ends every other session and opens a new one.
/// A user who must change a seeded password skips the current-password check.
pub(crate) async fn set_own_password(
    state: &AppState,
    user: &PublicUser,
    current: String,
    next: String,
) -> Result<(Option<PublicUser>, Session)> {
    let id = user.id;
    let username = user.username.clone();
    min_password(&next, "New password")?;

    let auth_writes = state.auth_writes.clone();
    state
        .db(move |db| {
            let _auth = auth_writes.lock().map_err(|_| Error::internal())?;
            let must_change = db
                .get_user_by_username(&username)?
                .is_some_and(|u| u.must_change_password != 0);
            if !must_change && db.authenticate(&username, &current)?.is_none() {
                return Err(Error::bad("Current password is incorrect."));
            }
            db.set_password(id, &next)?;
            db.delete_user_sessions(id)?;
            Ok((db.get_user(id)?, db.create_session(id, None)?))
        })
        .await
}

async fn change_password(
    State(state): State<AppState>,
    Extension(client): Extension<Client>,
    Extension(session): Extension<SessionUser>,
    Extension(body): Extension<Value>,
) -> Result<Response> {
    let current = js_string(&body["currentPassword"]);
    let next = js_string(&body["newPassword"]);
    let (user, session) = set_own_password(&state, session.user()?, current, next).await?;
    with_cookie(json!({"ok":true,"user":user}), Some(session), client.secure)
}

async fn list_users(State(state): State<AppState>) -> Reply {
    Ok(Json(json!({"users": users(&state).await?})))
}

pub(crate) async fn users(state: &AppState) -> Result<Vec<PublicUser>> {
    state.db(|db| Ok(db.list_users()?)).await
}

fn email(body: &Value) -> Option<String> {
    js_truthy(body).then(|| js_trim(&js_string(body)).to_owned())
}

async fn create_user(
    State(state): State<AppState>,
    Extension(body): Extension<Value>,
) -> Result<Response> {
    let user = add_user(
        &state,
        js_trim(&js_string(&body["username"])).to_owned(),
        email(&body["email"]),
        js_string(&body["password"]),
        js_truthy(&body["isAdmin"]),
    )
    .await?;
    Ok((StatusCode::CREATED, Json(json!({"ok":true,"user":user}))).into_response())
}

pub(crate) async fn add_user(
    state: &AppState,
    username: String,
    email: Option<String>,
    password: String,
    is_admin: bool,
) -> Result<PublicUser> {
    if username.is_empty() || password.is_empty() {
        return Err(Error::bad("Username and password are required."));
    }
    min_password(&password, "Password")?;
    state
        .db(move |db| {
            let user = db
                .create_user(NewUser {
                    username: &username,
                    email: email.as_deref(),
                    password: &password,
                    is_admin,
                    must_change_password: false,
                })
                .map_err(|e| Error::new(StatusCode::CONFLICT, e.to_string()))?;
            Ok(user)
        })
        .await
}

fn user_id(path: &str) -> Result<i64> {
    path_id(path).ok_or_else(user_missing)
}

fn user_missing() -> Error {
    Error::missing("User not found.")
}

async fn reset_password(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Extension(body): Extension<Value>,
) -> Reply {
    let id = user_id(&id)?;
    set_user_password(&state, id, js_string(&body["password"])).await?;
    Ok(Json(json!({"ok":true})))
}

pub(crate) async fn set_user_password(state: &AppState, id: i64, password: String) -> Result<()> {
    let auth_writes = state.auth_writes.clone();
    state
        .db(move |db| {
            let _auth = auth_writes.lock().map_err(|_| Error::internal())?;
            db.get_user(id)?.ok_or_else(user_missing)?;
            min_password(&password, "Password")?;
            db.set_password(id, &password)?;
            db.delete_user_sessions(id)?;
            Ok(())
        })
        .await
}

async fn update_user(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Extension(body): Extension<Value>,
) -> Reply {
    let id = user_id(&id)?;
    let user = change_user(
        &state,
        id,
        body.get("email").map(email),
        body.get("isAdmin").map(js_truthy),
        None,
    )
    .await?;
    Ok(Json(json!({"ok":true,"user":user})))
}

pub(crate) async fn change_user(
    state: &AppState,
    id: i64,
    email: Option<Option<String>>,
    is_admin: Option<bool>,
    prevent_demoting: Option<i64>,
) -> Result<Option<PublicUser>> {
    let auth_writes = state.auth_writes.clone();
    state
        .db(move |db| {
            let _auth = auth_writes.lock().map_err(|_| Error::internal())?;
            let target = db.get_user(id)?.ok_or_else(user_missing)?;
            if is_admin == Some(false) && target.is_admin {
                if db.count_admins()? <= 1 {
                    return Err(Error::bad("Cannot remove the last admin."));
                }
                if prevent_demoting == Some(id) {
                    return Err(Error::bad(
                        "You cannot remove your own administrator access.",
                    ));
                }
            }
            Ok(db.update_user(
                id,
                UserPatch {
                    email: email.as_ref().map(|e| e.as_deref()),
                    is_admin,
                },
            )?)
        })
        .await
}

async fn delete_user(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Extension(session): Extension<SessionUser>,
) -> Reply {
    let id = user_id(&id)?;
    remove_user(&state, id, session.user()?.id).await?;
    Ok(Json(json!({"ok":true})))
}

pub(crate) async fn remove_user(state: &AppState, id: i64, requester: i64) -> Result<()> {
    let auth_writes = state.auth_writes.clone();
    state
        .db(move |db| {
            let _auth = auth_writes.lock().map_err(|_| Error::internal())?;
            let target = db.get_user(id)?.ok_or_else(user_missing)?;
            if requester == id {
                return Err(Error::bad("You cannot delete your own account."));
            }
            if target.is_admin && db.count_admins()? <= 1 {
                return Err(Error::bad("Cannot delete the last admin."));
            }
            db.delete_user(id)?;
            Ok(())
        })
        .await
}

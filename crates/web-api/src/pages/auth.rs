//! Sign in, sign out and the forced replacement of a seeded password.

use askama::Template;
use axum::{
    Extension, Form, Router,
    extract::{Query, State},
    http::{HeaderMap, HeaderValue, header},
    response::{IntoResponse, Redirect, Response},
    routing::{get, post},
};
use setup::javascript::js_trim;

use super::{auth_redirect, auth_url, local_path, render};
use crate::{
    AppState, Error, Result,
    auth::{SessionUser, SignInError, cookie, set_own_password, sign_in, sign_out},
    request::Client,
};

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/login", get(login_page).post(login))
        .route("/logout", post(logout))
        .route("/password", get(password_page).post(change_password))
}

#[derive(Template)]
#[template(path = "login.html")]
struct LoginPage<'a> {
    username: String,
    next: &'a str,
    error: Option<String>,
    /// An account still uses the seeded password, so point first-time owners at it.
    first_run: bool,
}

impl<'a> LoginPage<'a> {
    async fn new(
        state: &AppState,
        username: String,
        next: &'a str,
        error: Option<String>,
    ) -> Result<Self> {
        let first_run = state.db(|db| Ok(db.default_password_active()?)).await?;
        Ok(Self {
            username,
            next,
            error,
            first_run,
        })
    }
}

/// Renders `page` with the status of `error`.
fn failed(page: impl Template, error: &Error) -> Result<Response> {
    let mut response = render(page)?;
    *response.status_mut() = error.status;
    Ok(response)
}

fn with_session(session: store::users::Session, client: &Client, target: &str) -> Result<Response> {
    Ok((
        [(header::SET_COOKIE, cookie(Some(session), client.secure)?)],
        Redirect::to(target),
    )
        .into_response())
}

#[derive(serde::Deserialize)]
struct ReturnTo {
    #[serde(default)]
    next: String,
}

async fn login_page(
    State(state): State<AppState>,
    Extension(session): Extension<SessionUser>,
    headers: HeaderMap,
    Query(query): Query<ReturnTo>,
) -> Result<Response> {
    let next = local_path(&query.next);
    if let Some(user) = session.user {
        return Ok(if user.must_change_password {
            auth_redirect(&headers, "/password", next)
        } else {
            Redirect::to(next).into_response()
        });
    }
    render(LoginPage::new(&state, String::new(), next, None).await?)
}

#[derive(serde::Deserialize)]
struct Credentials {
    #[serde(default)]
    username: String,
    #[serde(default)]
    password: String,
    #[serde(default)]
    next: String,
}

async fn login(
    State(state): State<AppState>,
    Extension(client): Extension<Client>,
    Form(form): Form<Credentials>,
) -> Result<Response> {
    let username = js_trim(&form.username).to_owned();
    let next = local_path(&form.next);
    let failure = match sign_in(&state, &client, username.clone(), form.password).await {
        Ok((user, session)) if user.must_change_password => {
            return with_session(session, &client, &auth_url("/password", next));
        }
        Ok((_, session)) => return with_session(session, &client, next),
        Err(failure) => failure,
    };
    let retry_after = match failure {
        SignInError::Locked(seconds) => Some(seconds),
        SignInError::Failed(_) => None,
    };
    let error = failure.into_error();
    let page = LoginPage::new(&state, username, next, Some(error.message().to_owned())).await?;
    let mut response = failed(page, &error)?;
    if let Some(seconds) = retry_after {
        response
            .headers_mut()
            .insert(header::RETRY_AFTER, HeaderValue::from(seconds));
    }
    Ok(response)
}

async fn logout(
    State(state): State<AppState>,
    Extension(client): Extension<Client>,
    Extension(session): Extension<SessionUser>,
    headers: HeaderMap,
) -> Result<Response> {
    sign_out(&state, session.token).await?;
    Ok((
        [(header::SET_COOKIE, cookie(None, client.secure)?)],
        auth_redirect(&headers, "/login", "/"),
    )
        .into_response())
}

#[derive(Template)]
#[template(path = "password.html")]
struct PasswordPage<'a> {
    /// Lets password managers store the new password under the right account.
    username: String,
    next: &'a str,
    error: Option<String>,
}

async fn password_page(
    Extension(session): Extension<SessionUser>,
    headers: HeaderMap,
    Query(query): Query<ReturnTo>,
) -> Result<Response> {
    let next = local_path(&query.next);
    match session.user {
        None => Ok(auth_redirect(&headers, "/login", next)),
        Some(user) if !user.must_change_password => Ok(Redirect::to(next).into_response()),
        Some(user) => render(PasswordPage {
            username: user.username.clone(),
            next,
            error: None,
        }),
    }
}

#[derive(serde::Deserialize)]
struct NewPassword {
    #[serde(default)]
    password: String,
    #[serde(default)]
    confirm: String,
    #[serde(default)]
    next: String,
}

async fn change_password(
    State(state): State<AppState>,
    Extension(client): Extension<Client>,
    Extension(session): Extension<SessionUser>,
    headers: HeaderMap,
    Form(form): Form<NewPassword>,
) -> Result<Response> {
    let next = local_path(&form.next);
    let user = match session.user {
        None => return Ok(auth_redirect(&headers, "/login", next)),
        Some(user) if !user.must_change_password => return Ok(Redirect::to(next).into_response()),
        Some(user) => user,
    };
    let result = if form.password == form.confirm {
        set_own_password(&state, &user, String::new(), form.password).await
    } else {
        Err(Error::bad("Passwords do not match."))
    };
    match result {
        Ok((_, session)) => with_session(session, &client, next),
        Err(error) => failed(
            PasswordPage {
                username: user.username.clone(),
                next,
                error: Some(error.message().to_owned()),
            },
            &error,
        ),
    }
}

//! Connect a managed Discord bot before the dashboard is used for the first time.

use askama::Template;
use axum::{
    Form, Router,
    extract::{FromRequestParts, Query, State},
    http::{HeaderMap, StatusCode, request::Parts},
    response::{IntoResponse, Redirect, Response},
    routing::get,
};
use serde::Deserialize;
use serde_json::{Value, json};
use setup::{COMMAND_CATALOG, javascript::js_trim};
use store::secrets::{ConnectionStatus, connection_status};

use super::{is_htmx, render, to_login};
use crate::{
    AppState, Error, Result,
    auth::SessionUser,
    system::{self, CONNECTION_ERROR},
};

const SETUP: &str = "/setup";
const INVITE_STEP: &str = "/setup?step=3";

pub(super) fn routes() -> Router<AppState> {
    Router::new().route(SETUP, get(setup_page).post(connect))
}

#[derive(Template)]
#[template(path = "first_run/_waiting.html")]
struct Waiting;

pub(super) fn gate(is_admin: bool) -> Response {
    if is_admin {
        Redirect::to(SETUP).into_response()
    } else {
        render(Waiting).unwrap_or_else(IntoResponse::into_response)
    }
}

// Setup needs authentication without the Discord gate or guild data from `Shell`.
struct SetupUser {
    is_admin: bool,
}

impl FromRequestParts<AppState> for SetupUser {
    type Rejection = Response;

    async fn from_request_parts(
        parts: &mut Parts,
        _: &AppState,
    ) -> std::result::Result<Self, Response> {
        let Some(session) = parts.extensions.get::<SessionUser>() else {
            return Err(Error::internal().into_response());
        };
        let Some(user) = &session.user else {
            return Err(to_login());
        };
        if user.must_change_password {
            return Err(Redirect::to("/password").into_response());
        }
        Ok(Self {
            is_admin: user.is_admin,
        })
    }
}

#[derive(Deserialize)]
struct Step {
    step: Option<u8>,
}

#[derive(Template)]
#[template(path = "first_run.html")]
struct SetupPage<'a> {
    step: u8,
    token_set: bool,
    client_id: &'a str,
    stt_url: &'a str,
    invite: Option<String>,
    connected: bool,
    connecting: bool,
    connection_failed: bool,
    bot_tag: Option<String>,
    issue: Option<&'a SetupIssue>,
}

impl SetupPage<'_> {
    fn invalid(&self, field: &str) -> bool {
        self.issue.is_some_and(|issue| issue.field == field)
    }
}

struct SetupIssue {
    error: Error,
    field: &'static str,
}

impl SetupIssue {
    fn bad(message: &'static str, field: &'static str) -> Self {
        Self {
            error: Error::bad(message),
            field,
        }
    }
}

fn connection_settings(state: &AppState) -> Result<ConnectionStatus> {
    let env = state.env.read().map_err(|_| Error::internal())?;
    Ok(connection_status(&env.settings))
}

fn setup_view(
    state: &AppState,
    requested: Option<u8>,
    retry: Option<(&Credentials, &SetupIssue)>,
) -> Result<Response> {
    let connection = connection_settings(state)?;
    let invite = connection
        .discord_token
        .set
        .then(|| system::discord_invite_url(&connection.discord_client_id.value))
        .flatten();
    let step = match requested {
        Some(1) => 1,
        Some(2) => 2,
        _ if invite.is_some() => 3,
        _ => 1,
    };
    let bot = state.bot.as_ref().map_or(Value::Null, |bot| bot.status());
    let (form, issue) = retry.unzip();
    render(SetupPage {
        step,
        token_set: connection.discord_token.set,
        client_id: form.map_or(connection.discord_client_id.value.as_str(), |form| {
            &form.client_id
        }),
        stt_url: form
            .and_then(|form| form.stt_url.as_deref())
            .unwrap_or(&connection.stt_url.value),
        invite,
        connected: bot["connected"] == true,
        connecting: bot["state"] == "starting",
        connection_failed: bot["state"] == "error",
        bot_tag: bot["user"]["tag"].as_str().map(str::to_owned),
        issue,
    })
}

async fn setup_page(
    State(state): State<AppState>,
    user: SetupUser,
    Query(view): Query<Step>,
) -> Result<Response> {
    if !user.is_admin && system::needs_onboarding(&state) {
        return Ok(gate(false));
    }
    if !user.is_admin || state.bot.is_none() {
        return Ok(Redirect::to("/").into_response());
    }
    setup_view(&state, view.step, None)
}

#[derive(Deserialize)]
struct Credentials {
    #[serde(default)]
    token: String,
    #[serde(default)]
    client_id: String,
    stt_url: Option<String>,
}

async fn connect(
    State(state): State<AppState>,
    user: SetupUser,
    headers: HeaderMap,
    Form(form): Form<Credentials>,
) -> Result<Response> {
    if !user.is_admin {
        return Err(Error::new(StatusCode::FORBIDDEN, "Admin access required."));
    }
    if state.bot.is_none() {
        return Err(Error::bad("Bot is not managed by this server."));
    }
    let current = connection_settings(&state)?;
    let result = async {
        let patch = system::setup_credentials(&form.token, &form.client_id, current.discord_token.set)
            .map_err(|issue| SetupIssue::bad(issue.message, issue.field))?;

        // A saved URL may not have reached the sidecar. Retry when its running URL differs.
        if let Some(url) = form.stt_url.as_deref().map(js_trim).filter(|url| {
            *url != current.stt_url.value
                || state.sidecar.as_ref().is_some_and(|sidecar| {
                    sidecar.status()["url"] != current.stt_url.value.as_str()
                })
        }) {
            system::save_connection(state.clone(), json!({"sttUrl": url}))
                .await
                .map_err(|error| SetupIssue {
                    error: if error.status == StatusCode::BAD_REQUEST {
                        error
                    } else {
                        Error::new(error.status, "Could not apply the STT URL. Check the transcription service and try again.")
                    },
                    field: "stt_url",
                })?;
        }

        let result = system::save_connection(state.clone(), patch)
            .await
            .map_err(|error| {
                let status = error.status;
                if status == StatusCode::BAD_REQUEST {
                    let field = if error.message() == "Value contains illegal control characters." {
                        "token"
                    } else {
                        ""
                    };
                    SetupIssue { error, field }
                } else {
                    SetupIssue { error: Error::new(status, CONNECTION_ERROR), field: "" }
                }
            })?;
        if result.bot_result["ok"] != true {
            return Err(SetupIssue { error: Error::upstream(CONNECTION_ERROR), field: "" });
        }
        Ok(())
    }
    .await;

    match result {
        Ok(()) if is_htmx(&headers) => Ok(([("HX-Redirect", INVITE_STEP)], "").into_response()),
        Ok(()) => Ok(Redirect::to(INVITE_STEP).into_response()),
        Err(issue) => Ok((
            issue.error.status,
            setup_view(&state, Some(2), Some((&form, &issue)))?,
        )
            .into_response()),
    }
}

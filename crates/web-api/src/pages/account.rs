//! Account settings and dashboard user administration.

use askama::Template;
use axum::{
    Extension, Form, Router,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Redirect, Response},
    routing::{get, post},
};
use serde::Deserialize;
use setup::javascript::js_trim;
use store::users::PublicUser;

use super::{Shell, is_htmx, meeting::Admin, render};
use crate::{AppState, Error, Result, auth, request::Client};

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/account", get(account))
        .route("/account/password", post(password))
        .route("/account/users", post(add))
        .route("/account/users/{id}/role", post(role))
        .route("/account/users/{id}/password", post(reset))
        .route("/account/users/{id}/delete", post(delete))
}

#[derive(Default, Deserialize)]
struct View {
    manage: Option<Manage>,
    id: Option<i64>,
    saved: Option<Saved>,
    #[serde(skip)]
    add: AddUserValues,
}

#[derive(Default)]
struct AddUserValues {
    username: String,
    email: String,
    admin: bool,
    username_invalid: bool,
    password_invalid: bool,
}

#[derive(Clone, Copy, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Manage {
    Add,
    Reset,
    Delete,
}

#[derive(Clone, Copy, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Saved {
    Password,
    Added,
    Promoted,
    Demoted,
    Reset,
    Deleted,
}

impl Saved {
    fn message(self) -> &'static str {
        match self {
            Self::Password => "Password updated.",
            Self::Added => "User added.",
            Self::Promoted => "Administrator access granted.",
            Self::Demoted => "Administrator access removed.",
            Self::Reset => "Password reset.",
            Self::Deleted => "User deleted.",
        }
    }

    fn redirect(self) -> Response {
        Redirect::to(match self {
            Self::Password => "/account?saved=password#own-password",
            Self::Added => "/account?saved=added#users",
            Self::Promoted => "/account?saved=promoted#users",
            Self::Demoted => "/account?saved=demoted#users",
            Self::Reset => "/account?saved=reset#users",
            Self::Deleted => "/account?saved=deleted#users",
        })
        .into_response()
    }
}

#[derive(Template)]
#[template(path = "account.html")]
struct AccountPage<'a> {
    shell: Shell,
    own: PasswordPanel<'a>,
    users: Option<UsersPanel<'a>>,
}

#[derive(Template)]
#[template(path = "account/_password.html")]
struct PasswordFragment<'a> {
    own: PasswordPanel<'a>,
}

struct PasswordPanel<'a> {
    user: &'a PublicUser,
    issue: Option<&'a PasswordIssue>,
    saved: Option<Saved>,
    fragment: bool,
}

impl PasswordPanel<'_> {
    fn invalid(&self, field: &str) -> bool {
        self.issue.is_some_and(|issue| issue.field == field)
    }
}

struct PasswordIssue {
    error: Error,
    field: &'static str,
}

#[derive(Template)]
#[template(path = "account/_users.html")]
struct UsersFragment<'a> {
    panel: UsersPanel<'a>,
}

struct UsersPanel<'a> {
    viewer: i64,
    list: Result<Vec<PublicUser>>,
    view: View,
    error: Option<&'a Error>,
    fragment: bool,
}

impl UsersPanel<'_> {
    fn adding(&self) -> bool {
        self.view.manage == Some(Manage::Add)
    }

    fn resetting(&self, id: &i64) -> bool {
        self.view.id == Some(*id) && self.view.manage == Some(Manage::Reset)
    }

    fn deleting(&self, id: &i64) -> bool {
        self.view.id == Some(*id) && self.view.manage == Some(Manage::Delete)
    }

    fn error_for(&self, id: &i64) -> Option<&Error> {
        self.error.filter(|_| self.view.id == Some(*id))
    }

    fn reset_password_invalid(&self, id: &i64) -> bool {
        self.resetting(id)
            && *id != self.viewer
            && self
                .error_for(id)
                .is_some_and(|error| error.status == StatusCode::BAD_REQUEST)
    }

    fn delete_confirmation_invalid(&self, id: &i64) -> bool {
        self.deleting(id)
            && self
                .error_for(id)
                .is_some_and(|error| error.message() == "Confirm before deleting the user.")
    }

    fn general_error(&self) -> Option<&Error> {
        self.error.filter(|_| {
            !self.view.id.is_some_and(|id| {
                self.list
                    .as_ref()
                    .is_ok_and(|users| users.iter().any(|user| user.id == id))
            })
        })
    }
}

async fn account(
    State(state): State<AppState>,
    shell: Shell,
    Query(view): Query<View>,
) -> Result<Response> {
    let saved = view.saved.filter(|saved| *saved == Saved::Password);
    show(&state, shell, saved, None, view, None).await
}

async fn show(
    state: &AppState,
    shell: Shell,
    password_saved: Option<Saved>,
    password_issue: Option<&PasswordIssue>,
    mut view: View,
    user_error: Option<&Error>,
) -> Result<Response> {
    view.saved = view.saved.filter(|saved| *saved != Saved::Password);
    let users = if shell.user.is_admin {
        Some(UsersPanel {
            viewer: shell.user.id,
            list: auth::users(state).await,
            view,
            error: user_error,
            fragment: false,
        })
    } else {
        None
    };
    let user = shell.user.clone();
    let status = password_issue
        .map(|issue| &issue.error)
        .or(user_error)
        .map_or_else(
            || {
                if users.as_ref().is_some_and(|panel| panel.list.is_err()) {
                    StatusCode::INTERNAL_SERVER_ERROR
                } else {
                    StatusCode::OK
                }
            },
            |error| error.status,
        );
    Ok((
        status,
        render(AccountPage {
            own: PasswordPanel {
                user: &user,
                issue: password_issue,
                saved: password_saved,
                fragment: false,
            },
            shell,
            users,
        })?,
    )
        .into_response())
}

#[derive(Deserialize)]
struct ChangePassword {
    #[serde(default)]
    current: String,
    #[serde(default)]
    password: String,
    #[serde(default)]
    confirm: String,
}

async fn password(
    State(state): State<AppState>,
    shell: Shell,
    Extension(client): Extension<Client>,
    headers: HeaderMap,
    Form(form): Form<ChangePassword>,
) -> Result<Response> {
    let result = if form.password != form.confirm {
        Err(PasswordIssue {
            error: Error::bad("Passwords do not match."),
            field: "confirm",
        })
    } else {
        auth::set_own_password(&state, &shell.user, form.current, form.password)
            .await
            .map_err(|error| {
                let field = match (error.status, error.message()) {
                    (StatusCode::BAD_REQUEST, "Current password is incorrect.") => "current",
                    (StatusCode::BAD_REQUEST, _) => "password",
                    _ => "",
                };
                PasswordIssue { error, field }
            })
    };
    let htmx = is_htmx(&headers);
    match result {
        Ok((_, session)) => {
            let cookie = auth::cookie(Some(session), client.secure)?;
            let response = if htmx {
                render(PasswordFragment {
                    own: PasswordPanel {
                        user: &shell.user,
                        issue: None,
                        saved: Some(Saved::Password),
                        fragment: true,
                    },
                })?
            } else {
                Saved::Password.redirect()
            };
            Ok(([(header::SET_COOKIE, cookie)], response).into_response())
        }
        Err(issue) if htmx => Ok((
            issue.error.status,
            render(PasswordFragment {
                own: PasswordPanel {
                    user: &shell.user,
                    issue: Some(&issue),
                    saved: None,
                    fragment: true,
                },
            })?,
        )
            .into_response()),
        Err(issue) => show(&state, shell, None, Some(&issue), View::default(), None).await,
    }
}

#[derive(Deserialize)]
struct AddUser {
    #[serde(default)]
    username: String,
    #[serde(default)]
    email: String,
    #[serde(default)]
    password: String,
    admin: Option<String>,
}

async fn add(
    State(state): State<AppState>,
    Admin(shell): Admin,
    headers: HeaderMap,
    Form(form): Form<AddUser>,
) -> Result<Response> {
    let username = js_trim(&form.username);
    let email = js_trim(&form.email);
    let admin = form.admin.as_deref() == Some("on");
    let password_missing = form.password.is_empty();
    let result = auth::add_user(
        &state,
        username.to_owned(),
        (!email.is_empty()).then(|| email.to_owned()),
        form.password,
        admin,
    )
    .await
    .map(|_| Saved::Added);
    let username_invalid = result.as_ref().is_err_and(|error| {
        (error.status == StatusCode::BAD_REQUEST && username.is_empty())
            || (error.status == StatusCode::CONFLICT
                && error.message() == "That username is already taken.")
    });
    let password_invalid = result.as_ref().is_err_and(|error| {
        error.status == StatusCode::BAD_REQUEST && (password_missing || !username.is_empty())
    });
    users_result(
        &state,
        shell,
        &headers,
        result,
        View {
            manage: Some(Manage::Add),
            add: AddUserValues {
                username: form.username,
                email: form.email,
                admin,
                username_invalid,
                password_invalid,
            },
            ..View::default()
        },
    )
    .await
}

#[derive(Deserialize)]
struct Role {
    role: Option<String>,
}

async fn role(
    State(state): State<AppState>,
    Admin(shell): Admin,
    Path(id): Path<i64>,
    headers: HeaderMap,
    Form(form): Form<Role>,
) -> Result<Response> {
    let result = async {
        let promote = match form.role.as_deref() {
            Some("admin") => true,
            Some("member") => false,
            _ => return Err(Error::bad("Select a dashboard role.")),
        };
        auth::change_user(&state, id, None, Some(promote), Some(shell.user.id)).await?;
        Ok(if promote {
            Saved::Promoted
        } else {
            Saved::Demoted
        })
    }
    .await;
    users_result(
        &state,
        shell,
        &headers,
        result,
        View {
            id: Some(id),
            ..View::default()
        },
    )
    .await
}

#[derive(Deserialize)]
struct ResetPassword {
    #[serde(default)]
    password: String,
}

async fn reset(
    State(state): State<AppState>,
    Admin(shell): Admin,
    Path(id): Path<i64>,
    headers: HeaderMap,
    Form(form): Form<ResetPassword>,
) -> Result<Response> {
    let result = async {
        if id == shell.user.id {
            return Err(Error::bad("Use your account form to change your password."));
        }
        auth::set_user_password(&state, id, form.password).await?;
        Ok(Saved::Reset)
    }
    .await;
    users_result(
        &state,
        shell,
        &headers,
        result,
        View {
            id: Some(id),
            manage: Some(Manage::Reset),
            ..View::default()
        },
    )
    .await
}

#[derive(Deserialize)]
struct ConfirmDeletion {
    confirm: Option<String>,
}

async fn delete(
    State(state): State<AppState>,
    Admin(shell): Admin,
    Path(id): Path<i64>,
    headers: HeaderMap,
    Form(form): Form<ConfirmDeletion>,
) -> Result<Response> {
    let result = async {
        if form.confirm.as_deref() != Some("yes") {
            return Err(Error::bad("Confirm before deleting the user."));
        }
        auth::remove_user(&state, id, shell.user.id).await?;
        Ok(Saved::Deleted)
    }
    .await;
    users_result(
        &state,
        shell,
        &headers,
        result,
        View {
            id: Some(id),
            manage: Some(Manage::Delete),
            ..View::default()
        },
    )
    .await
}

async fn users_result(
    state: &AppState,
    shell: Shell,
    headers: &HeaderMap,
    result: Result<Saved>,
    failed_view: View,
) -> Result<Response> {
    let htmx = is_htmx(headers);
    let (view, error) = match result {
        Ok(saved) if !htmx => return Ok(saved.redirect()),
        Ok(saved) => (
            View {
                saved: Some(saved),
                ..View::default()
            },
            None,
        ),
        Err(error) => (failed_view, Some(error)),
    };
    if !htmx {
        return show(state, shell, None, None, view, error.as_ref()).await;
    }
    let list = auth::users(state).await;
    let status = error.as_ref().map_or_else(
        || {
            if list.is_err() {
                StatusCode::INTERNAL_SERVER_ERROR
            } else {
                StatusCode::OK
            }
        },
        |error| error.status,
    );
    Ok((
        status,
        render(UsersFragment {
            panel: UsersPanel {
                viewer: shell.user.id,
                list,
                view,
                error: error.as_ref(),
                fragment: true,
            },
        })?,
    )
        .into_response())
}

//! Action-item routes shared by the meeting page and the Action items page.

use askama::Template;
use axum::{
    Extension, Form, Router,
    extract::{
        Path, Query, RawForm, State,
        rejection::{FormRejection, RawFormRejection},
    },
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Redirect, Response},
    routing::post,
};
use serde::Deserialize;
use store::{Store, Todo, TodoPatch};
use url::form_urlencoded;

use super::{
    Shell,
    action_items::{Feedback, ItemsQuery, ItemsRequest, Undo, admin_denied, assignee_options},
    is_htmx, local_path, render,
};
use crate::{
    AppState, Error, Result,
    request::{Client, path_id},
    todos::{apply_patch, delete_item, merge_items, restore_item},
};

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/todos/{id}/done", post(done))
        .route("/todos/{id}/{action}", post(change_item))
        .route("/todos/merge", post(merge))
        .route("/todos/undo/dismiss", post(dismiss))
}

#[derive(Default, Deserialize)]
struct Toggle {
    done: Option<String>,
    #[serde(default)]
    next: String,
}

#[derive(Template)]
#[template(path = "todos/_item.html")]
struct TodoItem<'a> {
    todo: &'a Todo,
    next: &'a str,
    todo_error: Option<&'a Error>,
}

#[derive(Template)]
#[template(path = "todos/_error.html")]
struct InlineError<'a> {
    error: &'a Error,
}

#[derive(Template)]
#[template(path = "todos/error.html")]
struct TodoError<'a> {
    shell: Shell,
    error: &'a Error,
}

async fn done(
    State(state): State<AppState>,
    shell: Shell,
    Extension(client): Extension<Client>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Query(query): Query<ItemsQuery>,
    form: std::result::Result<Form<Toggle>, FormRejection>,
) -> Result<Response> {
    if query.guild.is_some() {
        let request = ItemsRequest::new(shell, &headers, query, client.secure);
        let mut feedback = Feedback::default();
        let result = async {
            let guild = request.write_guild()?;
            let id = parse_id(&id)?;
            feedback.error_item = Some(id);
            let Form(form) = form.map_err(|_| invalid_form())?;
            state
                .db(move |db| {
                    scoped_item(db, &guild, id, false)?;
                    apply_patch(db, id, &completion_patch(&form))?;
                    Ok(id)
                })
                .await
        }
        .await;
        feedback.focus_item = result.as_ref().ok().copied();
        return finish_action(
            request,
            &state,
            result.map(|_| ("Action item saved.", Undo::Keep)),
            feedback,
        )
        .await;
    }
    if !shell.user.is_admin {
        let error = admin_denied();
        let response = if is_htmx(&headers) {
            render(InlineError { error: &error })?
        } else {
            render(TodoError {
                shell,
                error: &error,
            })?
        };
        return Ok((error.status, response).into_response());
    }
    let Form(form) = match form {
        Ok(form) => form,
        Err(rejection) => return Ok(rejection.into_response()),
    };
    meeting_done(state, shell, id, headers, form).await
}

fn completion_patch(form: &Toggle) -> TodoPatch {
    TodoPatch {
        done: Some(form.done.as_deref() == Some("on")),
        ..TodoPatch::default()
    }
}

async fn meeting_done(
    state: AppState,
    shell: Shell,
    id: String,
    headers: HeaderMap,
    form: Toggle,
) -> Result<Response> {
    let update = async {
        let id = path_id(&id).ok_or_else(|| Error::missing("Action item not found."))?;
        let patch = completion_patch(&form);
        state
            .db(move |db| {
                let todo = db
                    .get_todo(id)?
                    .filter(|todo| todo.deleted_at.is_none())
                    .ok_or_else(|| Error::missing("Action item not found."))?;
                Ok(match apply_patch(db, id, &patch) {
                    Ok(todo) => (todo, None),
                    Err(error) => (todo, Some(error)),
                })
            })
            .await
    }
    .await;
    let (todo, error) = match update {
        Ok(item) => item,
        Err(error) => {
            let response = if is_htmx(&headers) {
                render(InlineError { error: &error })?
            } else {
                render(TodoError {
                    shell,
                    error: &error,
                })?
            };
            return Ok((error.status, response).into_response());
        }
    };
    let fallback;
    let next = if form.next.is_empty() {
        fallback = todo.meeting_id.map_or_else(
            || "/action-items".into(),
            |id| format!("/meetings/{id}#action-items"),
        );
        &fallback
    } else {
        local_path(&form.next)
    };
    if is_htmx(&headers) {
        let status = error.as_ref().map_or(StatusCode::OK, |error| error.status);
        Ok((
            status,
            render(TodoItem {
                todo: &todo,
                next,
                todo_error: error.as_ref(),
            })?,
        )
            .into_response())
    } else if let Some(error) = error {
        Ok((
            error.status,
            render(TodoError {
                shell,
                error: &error,
            })?,
        )
            .into_response())
    } else {
        Ok(Redirect::to(next).into_response())
    }
}

fn invalid_form() -> Error {
    Error::bad("Could not read the action item form.")
}

fn missing_item() -> Error {
    Error::missing("Action item not found.")
}

fn parse_id(id: &str) -> Result<i64> {
    id.parse::<i64>()
        .ok()
        .filter(|id| *id > 0)
        .ok_or_else(missing_item)
}

fn scoped_item(db: &Store, guild: &str, id: i64, deleted: bool) -> Result<Todo> {
    db.get_todo(id)?
        .filter(|todo| todo.guild_id == guild && todo.deleted_at.is_some() == deleted)
        .ok_or_else(missing_item)
}

async fn change_item(
    State(state): State<AppState>,
    shell: Shell,
    Extension(client): Extension<Client>,
    Path((id, action)): Path<(String, String)>,
    headers: HeaderMap,
    Query(query): Query<ItemsQuery>,
    form: std::result::Result<RawForm, RawFormRejection>,
) -> Result<Response> {
    let mut request = ItemsRequest::new(shell, &headers, query, client.secure);
    let mut feedback = Feedback::default();
    let result = async {
        let guild = request.write_guild()?;
        let id = parse_id(&id)?;
        feedback.error_item = Some(id);
        let RawForm(form) = form.map_err(|_| invalid_form())?;
        let fields = form_urlencoded::parse(&form);
        match action.as_str() {
            "edit" => {
                request.query.edit = Some(id);
                let task = fields.filter_map(|(key, value)| (key == "task").then_some(value))
                    .next().map(|value| value.into_owned()).ok_or_else(invalid_form)?;
                feedback.draft = Some(task.clone());
                state.db(move |db| {
                    scoped_item(db, &guild, id, false)?;
                    if store::javascript::js_trim(&task).is_empty() {
                        return Err(Error::bad("Action item text cannot be empty."));
                    }
                    apply_patch(db, id, &TodoPatch { task: Some(task), ..TodoPatch::default() })?;
                    Ok(())
                }).await?;
                Ok(("Action item saved.", Undo::Keep))
            }
            "reassign" => {
                request.query.reassign = Some(id);
                let mut chosen: std::collections::HashSet<_> = fields
                    .filter_map(|(key, value)| (key == "assignee").then(|| value.into_owned()))
                    .collect();
                state.db(move |db| {
                    let todo = scoped_item(db, &guild, id, false)?;
                    let assignees = if chosen.is_empty() {
                        Vec::new()
                    } else {
                        assignee_options(db, &todo)?.into_iter()
                            .filter_map(|option| chosen.remove(&option.key).then_some(option.assignee))
                            .collect()
                    };
                    if !chosen.is_empty() {
                        return Err(Error::bad("Choose past attendees or names already assigned to this action item."));
                    }
                    apply_patch(db, id, &TodoPatch { assignees: Some(assignees), ..TodoPatch::default() })?;
                    Ok(())
                }).await?;
                Ok(("Assignees updated.", Undo::Keep))
            }
            "delete" => {
                state.db(move |db| {
                    scoped_item(db, &guild, id, false)?;
                    delete_item(db, id)
                }).await?;
                Ok(("", Undo::Remember(id)))
            }
            "restore" => {
                if request.undo != Some(id) {
                    return Err(Error::missing("There is no deletion to undo for this action item."));
                }
                state.db(move |db| {
                    scoped_item(db, &guild, id, true)?;
                    restore_item(db, id)?;
                    Ok(())
                }).await?;
                feedback.focus_item = Some(id);
                Ok(("Action item restored.", Undo::Clear))
            }
            _ => Err(missing_item()),
        }
    }.await;
    finish_action(request, &state, result, feedback).await
}

async fn merge(
    State(state): State<AppState>,
    shell: Shell,
    Extension(client): Extension<Client>,
    headers: HeaderMap,
    Query(query): Query<ItemsQuery>,
    form: std::result::Result<RawForm, RawFormRejection>,
) -> Result<Response> {
    let mut request = ItemsRequest::new(shell, &headers, query, client.secure);
    let mut feedback = Feedback::default();
    request.query.merge = Some(1);
    let result = async {
        let guild = request.write_guild()?;
        let RawForm(form) = form.map_err(|_| invalid_form())?;
        for (_, id) in form_urlencoded::parse(&form).filter(|(name, _)| name == "ids") {
            feedback.selected.insert(parse_id(&id)?);
        }
        if feedback.selected.len() < 2 {
            return Err(Error::bad("Select at least two action items to merge."));
        }
        let mut ids: Vec<_> = feedback.selected.iter().copied().collect();
        ids.sort_unstable();
        state
            .db(move |db| {
                // The merge transaction checks that every other item belongs to the same server.
                scoped_item(db, &guild, ids[0], false)?;
                merge_items(db, &ids)?;
                Ok(())
            })
            .await?;
        Ok(("Action items merged.", Undo::Keep))
    }
    .await;
    finish_action(request, &state, result, feedback).await
}

async fn dismiss(
    State(state): State<AppState>,
    shell: Shell,
    Extension(client): Extension<Client>,
    headers: HeaderMap,
    Query(query): Query<ItemsQuery>,
) -> Result<Response> {
    let request = ItemsRequest::new(shell, &headers, query, client.secure);
    let result = request.write_guild().map(|_| ("", Undo::Clear));
    finish_action(request, &state, result, Feedback::default()).await
}

async fn finish_action(
    request: ItemsRequest,
    state: &AppState,
    result: Result<(&'static str, Undo)>,
    mut feedback: Feedback,
) -> Result<Response> {
    match result {
        Ok((notice, undo)) => {
            request
                .finish(state, notice, undo, feedback.focus_item)
                .await
        }
        Err(error) => {
            feedback.error = Some(error);
            request.render(state, feedback).await
        }
    }
}

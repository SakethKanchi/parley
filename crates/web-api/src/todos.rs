use axum::{
    Extension, Json, Router,
    extract::{Path, RawQuery, State},
    http::StatusCode,
    middleware,
    routing::{get, patch, post},
};
use serde_json::{Value, json};
use setup::javascript::{js_string, js_truthy};
use store::{Store, Todo, TodoAssignee, TodoFilter, TodoPatch};

use crate::{
    AppState, Error, Reply, Result,
    auth::require_admin,
    request::{integer_id, js_number, path_id, query},
};

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/todos/{id}", patch(update).delete(delete))
        .route("/todos/{id}/restore", post(restore))
        .route("/todos/merge", post(merge))
        .route_layer(middleware::from_fn(require_admin))
        .route("/guilds/{guild}/todos", get(list))
        .route("/guilds/{guild}/assignees", get(assignees))
        .route("/guilds/{guild}/people", get(people))
}

async fn list(
    State(state): State<AppState>,
    Path(guild): Path<String>,
    RawQuery(raw): RawQuery,
) -> Reply {
    let assignee = query(raw.as_deref(), "assignee");
    let open = query(raw.as_deref(), "open") == "1";
    state
        .db(move |db| {
            let assignee = match &assignee {
                Value::Null => None,
                Value::String(name) => Some((name != "__unassigned__").then_some(name.as_str())),
                _ => return Err(Error::internal()),
            };
            let filter = TodoFilter {
                open,
                assignee,
                ..TodoFilter::default()
            };
            Ok(Json(json!(db.list_todos(&guild, filter)?)))
        })
        .await
}

async fn assignees(State(state): State<AppState>, Path(guild): Path<String>) -> Reply {
    state
        .db(move |db| Ok(Json(json!(db.list_assignees(&guild)?))))
        .await
}

async fn people(State(state): State<AppState>, Path(guild): Path<String>) -> Reply {
    state
        .db(move |db| Ok(Json(json!(db.list_people(&guild)?))))
        .await
}

fn missing() -> Error {
    Error::missing("action item not found")
}

fn todo_error(error: store::Error) -> Error {
    let status = match error.code() {
        Some("INVALID") => StatusCode::BAD_REQUEST,
        Some("NOT_FOUND") => StatusCode::NOT_FOUND,
        Some("DUPLICATE") => StatusCode::CONFLICT,
        _ => return Error::internal(),
    };
    Error::new(status, error.to_string())
}

async fn update(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Extension(body): Extension<Value>,
) -> Reply {
    let assignees = if let Some(value) = body.get("assignees") {
        Some(
            value
                .as_array()
                .ok_or_else(|| Error::bad("assignees must be an array"))?
                .iter()
                .map(|a| TodoAssignee {
                    user_id: js_truthy(&a["userId"]).then(|| js_string(&a["userId"])),
                    name: (!a["name"].is_null()).then(|| js_string(&a["name"])),
                })
                .collect(),
        )
    } else {
        None
    };
    let id = path_id(&id).ok_or_else(missing)?;
    let patch = TodoPatch {
        done: body.get("done").map(js_truthy),
        task: body.get("task").map(js_string),
        assignees,
    };
    let todo = state.db(move |db| apply_patch(db, id, &patch)).await?;
    Ok(Json(json!({"ok":true,"todo":todo})))
}

pub(crate) fn apply_patch(db: &Store, id: i64, patch: &TodoPatch) -> Result<Todo> {
    db.update_todo(id, patch)
        .map_err(todo_error)?
        .ok_or_else(missing)
}

async fn delete(State(state): State<AppState>, Path(id): Path<String>) -> Reply {
    let id = path_id(&id).ok_or_else(missing)?;
    state
        .db(move |db| {
            delete_item(db, id)?;
            Ok(Json(json!({"ok":true})))
        })
        .await
}

pub(crate) fn delete_item(db: &Store, id: i64) -> Result<()> {
    if !db.delete_todo(id)? {
        return Err(missing());
    }
    Ok(())
}

async fn restore(State(state): State<AppState>, Path(id): Path<String>) -> Reply {
    let id = path_id(&id).ok_or_else(missing)?;
    state
        .db(move |db| Ok(Json(json!({"ok":true,"todo":restore_item(db, id)?}))))
        .await
}

pub(crate) fn restore_item(db: &Store, id: i64) -> Result<Option<Todo>> {
    if !db.restore_todo(id)? {
        return Err(missing());
    }
    Ok(db.get_todo(id)?)
}

async fn merge(State(state): State<AppState>, Extension(body): Extension<Value>) -> Reply {
    let mut unique = Vec::new();
    if js_truthy(&body["ids"]) {
        for id in body["ids"]
            .as_array()
            .ok_or_else(Error::internal)?
            .iter()
            .map(js_number)
        {
            if id != 0.0 && !id.is_nan() && !unique.contains(&id) {
                unique.push(id);
            }
        }
    }
    if unique.len() < 2 {
        return Err(Error::bad("Pick at least two action items to merge."));
    }
    let ids = unique
        .into_iter()
        .map(integer_id)
        .collect::<Option<Vec<_>>>()
        .ok_or_else(|| Error::missing("Some action items no longer exist."))?;
    state
        .db(move |db| Ok(Json(json!({"ok":true,"todo":merge_items(db, &ids)?}))))
        .await
}

pub(crate) fn merge_items(db: &Store, ids: &[i64]) -> Result<Todo> {
    db.merge_todos(ids).map_err(todo_error)
}

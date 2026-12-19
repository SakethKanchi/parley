//! The selected server's action items and their filtered dashboard view.

use std::collections::{HashMap, HashSet};

use askama::Template;
use axum::{
    Extension, Router,
    extract::{Query, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Redirect, Response},
    routing::get,
};
use serde::Deserialize;
use store::{Store, Todo, TodoAssignee, TodoFilter};
use url::form_urlencoded::Serializer;

use super::{Shell, cookie, is_htmx, render};
use crate::{AppState, Error, Result, request::Client};

const PAGE: &str = "/action-items";
pub const UNASSIGNED_ASSIGNEE: &str = "unassigned";
const DISCORD_KEY: &str = "discord:";
const NAME_KEY: &str = "name:";
const UNDO_COOKIE: &str = "parley_todo_undo";

pub(super) fn routes() -> Router<AppState> {
    Router::new().route(PAGE, get(index))
}

#[derive(Default, Deserialize)]
pub(super) struct ItemsQuery {
    completed: Option<u8>,
    person: Option<String>,
    pub(super) merge: Option<u8>,
    pub(super) edit: Option<i64>,
    pub(super) reassign: Option<i64>,
    pub(super) guild: Option<String>,
}

impl ItemsQuery {
    fn completed(&self) -> bool {
        self.completed == Some(1)
    }

    fn link(&self, mode: Option<(&str, i64)>) -> String {
        page_url(PAGE, self.completed(), self.person.as_deref(), mode, None)
    }

    fn clear_mode(&mut self) {
        self.merge = None;
        self.edit = None;
        self.reassign = None;
    }
}

fn page_url(
    path: &str,
    completed: bool,
    person: Option<&str>,
    mode: Option<(&str, i64)>,
    guild: Option<&str>,
) -> String {
    let mut query = Serializer::new(String::new());
    if completed {
        query.append_pair("completed", "1");
    }
    if let Some(person) = person {
        query.append_pair("person", person);
    }
    if let Some((name, id)) = mode {
        query.append_pair(name, &id.to_string());
    }
    if let Some(guild) = guild {
        query.append_pair("guild", guild);
    }
    let query = query.finish();
    if query.is_empty() {
        path.to_owned()
    } else {
        format!("{path}?{query}")
    }
}

pub(super) struct ItemsRequest {
    pub(super) query: ItemsQuery,
    pub(super) undo: Option<i64>,
    shell: Shell,
    htmx: bool,
    secure: bool,
}

#[derive(Default)]
pub(super) struct Feedback {
    pub(super) error: Option<Error>,
    pub(super) error_item: Option<i64>,
    pub(super) draft: Option<String>,
    pub(super) selected: HashSet<i64>,
    pub(super) focus_item: Option<i64>,
    focus_undo: bool,
    notice: &'static str,
}

pub(super) enum Undo {
    Keep,
    Remember(i64),
    Clear,
}

impl ItemsRequest {
    pub(super) fn new(
        mut shell: Shell,
        headers: &HeaderMap,
        query: ItemsQuery,
        secure: bool,
    ) -> Self {
        let undo = shell
            .user
            .is_admin
            .then(|| {
                let (user, item) = cookie(headers, UNDO_COOKIE)?.split_once('.')?;
                (user.parse::<i64>().ok()? == shell.user.id)
                    .then(|| item.parse().ok())
                    .flatten()
            })
            .flatten();
        if shell.path != PAGE {
            PAGE.clone_into(&mut shell.path);
        }
        Self {
            shell,
            undo,
            query,
            htmx: is_htmx(headers),
            secure,
        }
    }

    pub(super) fn write_guild(&self) -> Result<String> {
        if !self.shell.user.is_admin {
            return Err(admin_denied());
        }
        let guild = self
            .shell
            .guild()
            .ok_or_else(|| Error::bad("No server selected."))?;
        if self.query.guild.as_ref().is_some_and(|id| id != &guild.id) {
            return Err(Error::new(
                StatusCode::CONFLICT,
                "The selected server changed. Try again.",
            ));
        }
        Ok(guild.id.clone())
    }

    pub(super) async fn finish(
        mut self,
        state: &AppState,
        notice: &'static str,
        undo: Undo,
        focus_item: Option<i64>,
    ) -> Result<Response> {
        self.query.clear_mode();
        let next = self.query.link(None);
        let secure = if self.secure { "; Secure" } else { "" };
        let set_cookie = match undo {
            Undo::Keep => None,
            Undo::Remember(id) => {
                self.undo = Some(id);
                Some(format!(
                    "{UNDO_COOKIE}={}.{id}; Path=/; HttpOnly; SameSite=Lax; Max-Age=600{secure}",
                    self.shell.user.id,
                ))
            }
            Undo::Clear => {
                self.undo = None;
                Some(format!(
                    "{UNDO_COOKIE}=; Path=/; Max-Age=0; HttpOnly; SameSite=Lax{secure}"
                ))
            }
        };
        let mut res = if self.htmx {
            let response = self
                .render(
                    state,
                    Feedback {
                        notice,
                        focus_item,
                        focus_undo: matches!(undo, Undo::Remember(_)),
                        ..Feedback::default()
                    },
                )
                .await?;
            ([("HX-Replace-Url", next)], response).into_response()
        } else {
            Redirect::to(&next).into_response()
        };
        if let Some(cookie) = set_cookie {
            res.headers_mut().append(
                header::SET_COOKIE,
                HeaderValue::from_str(&cookie).map_err(|_| Error::internal())?,
            );
        }
        Ok(res)
    }

    pub(super) async fn render(self, state: &AppState, mut feedback: Feedback) -> Result<Response> {
        let mut data = None;
        if let Some(guild) = self.shell.guild() {
            match self.load(state, guild.id.clone()).await {
                Ok(items) => data = Some(items),
                Err(_) => {
                    feedback
                        .error
                        .get_or_insert_with(|| Error::failed("Could not load action items."));
                }
            }
        }
        let status = feedback
            .error
            .as_ref()
            .map_or(StatusCode::OK, |err| err.status);
        let panel = Panel {
            data,
            query: self.query,
            feedback,
            guild_values: serde_json::json!({"guild": self.shell.guild().map(|guild| &guild.id)})
                .to_string(),
        };
        let mut response = if self.htmx {
            render(PanelFragment {
                shell: &self.shell,
                panel,
            })?
        } else {
            render(ActionItems {
                shell: self.shell,
                panel,
            })?
        };
        *response.status_mut() = status;
        response
            .headers_mut()
            .insert(header::VARY, HeaderValue::from_static("HX-Request"));
        response
            .headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        Ok(response)
    }

    async fn load(&self, state: &AppState, guild: String) -> Result<ItemList> {
        let undo = self.undo;
        let pick = self
            .shell
            .user
            .is_admin
            .then_some(self.query.reassign)
            .flatten();
        let (todos, undo, options) = state
            .db(move |db| {
                let todos = db.list_todos(&guild, TodoFilter::default())?;
                let undo = match undo {
                    Some(id) => db
                        .get_todo(id)?
                        .filter(|todo| todo.guild_id == guild && todo.deleted_at.is_some())
                        .map(|todo| todo.id),
                    None => None,
                };
                let options = todos
                    .iter()
                    .find(|todo| Some(todo.id) == pick && pick.is_some())
                    .map(|todo| assignee_options(db, todo))
                    .transpose()?
                    .unwrap_or_default();
                Ok((todos, undo, options))
            })
            .await?;
        Ok(ItemList::new(todos, undo, options, &self.query))
    }
}

pub(super) fn admin_denied() -> Error {
    Error::new(StatusCode::FORBIDDEN, "Only admins can edit action items.")
}

pub(super) fn assignee_options(db: &Store, todo: &Todo) -> Result<Vec<AssigneeOption>> {
    let mut assigned: HashSet<_> = todo.assignees.iter().map(assignee_key).collect();
    let mut options = Vec::new();
    for person in db.list_people(&todo.guild_id)? {
        let assignee = TodoAssignee {
            user_id: Some(person.user_id),
            name: person.name,
        };
        let key = assignee_key(&assignee);
        let selected = assigned.remove(&key);
        options.push(AssigneeOption {
            key,
            assignee,
            selected,
        });
    }
    for assignee in &todo.assignees {
        let key = assignee_key(assignee);
        if assigned.remove(&key) {
            options.push(AssigneeOption {
                key,
                assignee: assignee.clone(),
                selected: true,
            });
        }
    }
    Ok(options)
}

pub fn assignee_key(assignee: &TodoAssignee) -> String {
    match &assignee.user_id {
        Some(id) => format!("{DISCORD_KEY}{id}"),
        None => format!("{NAME_KEY}{}", assignee_name_key(assignee)),
    }
}

pub fn assignee_matches(todo: &Todo, key: &str) -> bool {
    if key == UNASSIGNED_ASSIGNEE {
        todo.assignees.is_empty()
    } else if let Some(id) = key.strip_prefix(DISCORD_KEY) {
        todo.assignees
            .iter()
            .any(|assignee| assignee.user_id.as_deref() == Some(id))
    } else if let Some(name) = key.strip_prefix(NAME_KEY) {
        todo.assignees
            .iter()
            .any(|assignee| assignee.user_id.is_none() && assignee_name_key(assignee) == name)
    } else {
        false
    }
}

fn assignee_name_key(assignee: &TodoAssignee) -> String {
    assignee_name(assignee).to_lowercase()
}

pub fn assignee_name(assignee: &TodoAssignee) -> &str {
    assignee
        .name
        .as_deref()
        .filter(|name| !name.is_empty())
        .or(assignee.user_id.as_deref())
        .unwrap_or("Unknown assignee")
}

#[derive(Default)]
pub struct AssigneeCounts<'a> {
    pub people: HashMap<String, AssigneeCount<'a>>,
    pub total: usize,
    pub unassigned: usize,
    pub open: usize,
    pub open_people: usize,
}

pub struct AssigneeCount<'a> {
    pub first_name: &'a str,
    pub last_name: &'a str,
    pub count: usize,
    pub unlinked: bool,
    last_item: Option<i64>,
    has_open: bool,
}

/// Count each task once per assignee among the rows shown by the completion filter.
pub fn assignee_counts(todos: &[Todo], completed: bool) -> AssigneeCounts<'_> {
    let mut counts = AssigneeCounts::default();
    for todo in todos {
        let is_open = todo.done == 0;
        counts.open += usize::from(is_open);
        if !is_open && !completed {
            continue;
        }
        counts.total += 1;
        counts.unassigned += usize::from(todo.assignees.is_empty());
        for assignee in &todo.assignees {
            let name = assignee_name(assignee);
            let person = counts
                .people
                .entry(assignee_key(assignee))
                .or_insert(AssigneeCount {
                    first_name: name,
                    last_name: name,
                    count: 0,
                    unlinked: assignee.user_id.is_none(),
                    last_item: None,
                    has_open: false,
                });
            if person.last_item != Some(todo.id) {
                person.count += 1;
                person.last_item = Some(todo.id);
                person.last_name = name;
            }
            if is_open && !person.has_open {
                person.has_open = true;
                counts.open_people += 1;
            }
        }
    }
    counts
}

pub(super) struct AssigneeOption {
    pub(super) key: String,
    pub(super) assignee: TodoAssignee,
    selected: bool,
}

struct PersonFilter {
    name: String,
    href: String,
    count: usize,
    current: bool,
    unlinked: bool,
}

struct ItemList {
    rows: Vec<Todo>,
    filters: Vec<PersonFilter>,
    open: usize,
    open_people: usize,
    has_items: bool,
    undo: Option<i64>,
    options: Vec<AssigneeOption>,
}

impl ItemList {
    fn new(
        todos: Vec<Todo>,
        undo: Option<i64>,
        options: Vec<AssigneeOption>,
        query: &ItemsQuery,
    ) -> Self {
        let current = query.person.as_deref();
        let completed = query.completed();
        let has_items = !todos.is_empty();
        let AssigneeCounts {
            people,
            total,
            unassigned,
            open,
            open_people,
        } = assignee_counts(&todos, completed);
        let mut filters: Vec<_> = people
            .into_iter()
            .map(|(key, person)| PersonFilter {
                name: person.first_name.to_owned(),
                href: page_url(PAGE, completed, Some(&key), None, None),
                count: person.count,
                current: current == Some(key.as_str()),
                unlinked: person.unlinked,
            })
            .collect();
        filters.sort_by_cached_key(|filter| (filter.name.to_lowercase(), filter.href.clone()));
        filters.insert(
            0,
            PersonFilter {
                name: "Everyone".into(),
                href: page_url(PAGE, completed, None, None, None),
                count: total,
                current: current.is_none(),
                unlinked: false,
            },
        );
        if unassigned != 0 || current == Some(UNASSIGNED_ASSIGNEE) {
            filters.push(PersonFilter {
                name: "Unassigned".into(),
                href: page_url(PAGE, completed, Some(UNASSIGNED_ASSIGNEE), None, None),
                count: unassigned,
                current: current == Some(UNASSIGNED_ASSIGNEE),
                unlinked: false,
            });
        }
        Self {
            rows: todos
                .into_iter()
                .filter(|todo| {
                    (completed || todo.done == 0)
                        && current.is_none_or(|key| assignee_matches(todo, key))
                })
                .collect(),
            filters,
            open,
            open_people,
            has_items,
            undo,
            options,
        }
    }
}

struct Panel {
    data: Option<ItemList>,
    query: ItemsQuery,
    feedback: Feedback,
    guild_values: String,
}

impl Panel {
    fn inline_error_item(&self) -> Option<i64> {
        let id = self.feedback.error_item?;
        self.data
            .as_ref()?
            .rows
            .iter()
            .any(|todo| todo.id == id)
            .then_some(id)
    }

    fn focus_item(&self, items: &ItemList) -> Option<i64> {
        let id = self.feedback.focus_item?;
        if items.rows.iter().any(|row| row.id == id) {
            Some(id)
        } else {
            items.rows.first().map(|row| row.id)
        }
    }

    fn merge(&self, shell: &Shell) -> bool {
        shell.user.is_admin && self.query.merge == Some(1)
    }

    fn base_url(&self) -> String {
        self.query.link(None)
    }

    fn edit_url(&self, id: &i64) -> String {
        self.query.link(Some(("edit", *id)))
    }

    fn reassign_url(&self, id: &i64) -> String {
        self.query.link(Some(("reassign", *id)))
    }

    fn merge_url(&self) -> String {
        self.query.link(Some(("merge", 1)))
    }

    fn write_url(&self, path: impl AsRef<str>, guild: &str) -> String {
        page_url(
            path.as_ref(),
            self.query.completed(),
            self.query.person.as_deref(),
            None,
            Some(guild),
        )
    }
}

#[derive(Template)]
#[template(path = "action_items.html")]
struct ActionItems {
    shell: Shell,
    panel: Panel,
}

#[derive(Template)]
#[template(path = "action_items/_fragment.html")]
struct PanelFragment<'a> {
    shell: &'a Shell,
    panel: Panel,
}

async fn index(
    State(state): State<AppState>,
    shell: Shell,
    Extension(client): Extension<Client>,
    headers: HeaderMap,
    Query(query): Query<ItemsQuery>,
) -> Result<Response> {
    if is_htmx(&headers)
        && query
            .guild
            .as_ref()
            .is_some_and(|expected| shell.guild().is_none_or(|guild| &guild.id != expected))
    {
        return Ok((
            StatusCode::NO_CONTENT,
            [("hx-refresh", "true"), ("cache-control", "no-store")],
        )
            .into_response());
    }
    ItemsRequest::new(shell, &headers, query, client.secure)
        .render(&state, Feedback::default())
        .await
}

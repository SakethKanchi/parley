use crate::meetings::list_attendees;
use crate::people::{ResolvedAssignee, assignee_key, resolve_assignees};
use crate::{
    Error, Result, Store, all, columns_of, js_trim, normalized_text, one, placeholders, sql_json,
    timestamp, transaction, truthy,
};
use rusqlite::{Connection, Row, params, params_from_iter, types::Value as SqlValue};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{HashMap, HashSet};

const INSERT_ASSIGNEE: &str =
    "INSERT INTO todo_assignees (todo_id, user_id, display_name) VALUES (?, ?, ?)";
const TODO_SELECT: &str = "SELECT t.*, json_extract(s.notes_json, '$.title') AS meeting_title
    FROM todos t LEFT JOIN summaries s ON s.meeting_id = t.meeting_id";

#[derive(Debug, Serialize)]
pub struct Todo {
    pub id: i64,
    pub guild_id: String,
    pub meeting_id: Option<i64>,
    pub assignee: Option<String>,
    pub task: String,
    pub done: i64,
    pub created_at: String,
    pub source_task: Option<String>,
    pub touched: i64,
    pub deleted_at: Option<String>,
    pub meeting_title: Value,
    pub assignees: Vec<TodoAssignee>,
}

impl Todo {
    fn row(r: &Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            id: r.get("id")?,
            guild_id: r.get("guild_id")?,
            meeting_id: r.get("meeting_id")?,
            assignee: r.get("assignee")?,
            task: r.get("task")?,
            done: r.get("done")?,
            created_at: r.get("created_at")?,
            source_task: r.get("source_task")?,
            touched: r.get("touched")?,
            deleted_at: r.get("deleted_at")?,
            meeting_title: sql_json(r.get_ref("meeting_title")?),
            assignees: Vec::new(),
        })
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TodoAssignee {
    pub user_id: Option<String>,
    pub name: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct Assignee {
    pub assignee: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ActionItem {
    pub assignee: Option<String>,
    #[serde(default)]
    pub task: String,
}

#[derive(Default)]
pub struct TodoFilter<'a> {
    pub open: bool,
    pub assignee: Option<Option<&'a str>>,
    pub include_deleted: bool,
}

#[derive(Default)]
pub struct TodoPatch {
    pub done: Option<bool>,
    pub task: Option<String>,
    pub assignees: Option<Vec<TodoAssignee>>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Person {
    pub user_id: String,
    pub name: Option<String>,
}

fn insert_assignees(db: &Connection, todo_id: i64, assignees: Vec<ResolvedAssignee>) -> Result<()> {
    let mut insert = db.prepare(INSERT_ASSIGNEE)?;
    for a in assignees {
        insert.execute(params![todo_id, a.user_id, a.display_name])?;
    }
    Ok(())
}

pub(crate) fn migrate_editable_todos(db: &Connection) -> Result<()> {
    let cols = columns_of(db, "todos")?;
    transaction(db, |db| {
        for (name, sql) in [
            (
                "source_task",
                "ALTER TABLE todos ADD COLUMN source_task TEXT;
                UPDATE todos SET source_task = task",
            ),
            (
                "touched",
                "ALTER TABLE todos ADD COLUMN touched INTEGER NOT NULL DEFAULT 0;
                UPDATE todos SET touched = 1 WHERE done = 1",
            ),
            ("deleted_at", "ALTER TABLE todos ADD COLUMN deleted_at TEXT"),
        ] {
            if !cols.iter().any(|col| col == name) {
                db.execute_batch(sql)?;
            }
        }
        let unlinked = all(
            db,
            "SELECT id, meeting_id, assignee FROM todos
              WHERE assignee IS NOT NULL
                AND NOT EXISTS (SELECT 1 FROM todo_assignees ta WHERE ta.todo_id = todos.id)",
            [],
            |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, Option<i64>>(1)?,
                    r.get::<_, String>(2)?,
                ))
            },
        )?;
        let mut cache = HashMap::new();
        for (id, meeting_id, assignee) in unlinked {
            let attendees = match cache.entry(meeting_id) {
                std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
                std::collections::hash_map::Entry::Vacant(entry) => entry.insert(all(
                    db,
                    "SELECT user_id, display_name FROM attendees WHERE meeting_id = ?",
                    [meeting_id],
                    |r| {
                        Ok(crate::Attendee {
                            meeting_id,
                            user_id: r.get(0)?,
                            display_name: r.get(1)?,
                        })
                    },
                )?),
            };
            insert_assignees(db, id, resolve_assignees(Some(&assignee), attendees))?;
        }
        Ok(())
    })
}

fn seed_todos(
    db: &Connection,
    meeting_id: i64,
    guild_id: &str,
    items: &[ActionItem],
    created_at: &str,
) -> Result<usize> {
    let mut insert = db.prepare(
        "INSERT OR IGNORE INTO todos (guild_id, meeting_id, assignee, task, source_task, created_at)
         VALUES (?, ?, ?, ?, ?, ?)",
    )?;
    let attendees = list_attendees(db, meeting_id)?;
    let mut count = 0;
    for item in items.iter().filter(|item| !item.task.is_empty()) {
        let changes = insert.execute(params![
            guild_id,
            meeting_id,
            item.assignee,
            item.task,
            item.task,
            created_at
        ])?;
        if changes != 0 {
            insert_assignees(
                db,
                db.last_insert_rowid(),
                resolve_assignees(item.assignee.as_deref(), &attendees),
            )?;
            count += 1;
        }
    }
    Ok(count)
}

fn seed_missing_todos(
    db: &Connection,
    meeting_id: i64,
    guild_id: &str,
    items: &[ActionItem],
    created_at: &str,
) -> Result<usize> {
    let mut kept = HashSet::new();
    for (task, source) in all(
        db,
        "SELECT task, source_task FROM todos WHERE meeting_id = ?",
        [meeting_id],
        |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?)),
    )? {
        kept.insert(normalized_text(&task));
        if let Some(source) = source.filter(|s| !s.is_empty()) {
            kept.insert(normalized_text(&source));
        }
    }
    let fresh: Vec<_> = items
        .iter()
        .filter(|a| !a.task.is_empty() && !kept.contains(&normalized_text(&a.task)))
        .cloned()
        .collect();
    seed_todos(db, meeting_id, guild_id, &fresh, created_at)
}

pub(crate) fn list_people(db: &Connection, guild_id: &str) -> Result<Vec<Person>> {
    let rows = all(
        db,
        "SELECT a.user_id, a.display_name FROM attendees a JOIN meetings m ON m.id = a.meeting_id
          WHERE m.guild_id = ? AND a.user_id IS NOT NULL ORDER BY m.id",
        [guild_id],
        |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?)),
    )?;
    let mut indices = HashMap::new();
    let mut people: Vec<Person> = Vec::new();
    for (user_id, name) in rows {
        let next = people.len();
        let index = *indices.entry(user_id.clone()).or_insert(next);
        if index == next {
            people.push(Person { user_id, name });
        } else {
            people[index].name = name;
        }
    }
    // shortcut: case-insensitive ordering covers ASCII names; use ICU when Unicode collation is available.
    people.sort_by_cached_key(|p| {
        let name = p.name.as_deref().unwrap_or_default();
        (
            name.to_lowercase(),
            name.chars().map(char::is_uppercase).collect::<Vec<_>>(),
        )
    });
    Ok(people)
}

pub(crate) fn people_names(db: &Connection, guild_id: &str) -> Result<HashMap<String, String>> {
    Ok(list_people(db, guild_id)?
        .into_iter()
        .filter_map(|p| {
            p.name
                .filter(|name| !name.is_empty())
                .map(|name| (p.user_id, name))
        })
        .collect())
}

fn attach_assignees(db: &Connection, guild_id: &str, todos: &mut [Todo]) -> Result<()> {
    let names = people_names(db, guild_id)?;
    if todos.is_empty() {
        return Ok(());
    }
    let slots = placeholders(todos.len());
    let mut by_id: HashMap<_, _> = todos
        .iter_mut()
        .map(|todo| (todo.id, &mut todo.assignees))
        .collect();
    let rows = all(
        db,
        &format!(
            "SELECT todo_id, user_id, display_name FROM todo_assignees
          WHERE todo_id IN ({slots}) ORDER BY rowid"
        ),
        params_from_iter(by_id.keys()),
        |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, Option<String>>(1)?,
                r.get::<_, String>(2)?,
            ))
        },
    )?;
    for (id, user_id, name) in rows {
        let name = user_id
            .as_deref()
            .filter(|id| !id.is_empty())
            .and_then(|id| names.get(id))
            .cloned()
            .unwrap_or(name);
        if let Some(assignees) = by_id.get_mut(&id) {
            assignees.push(TodoAssignee {
                user_id,
                name: Some(name),
            });
        }
    }
    Ok(())
}

fn get_todo(db: &Connection, id: i64) -> Result<Option<Todo>> {
    let mut todo = one(
        db,
        &format!("{TODO_SELECT} WHERE t.id = ?"),
        [id],
        Todo::row,
    )?;
    if let Some(todo) = &mut todo {
        attach_assignees(db, &todo.guild_id.clone(), std::slice::from_mut(todo))?;
    }
    Ok(todo)
}

fn update_todo(db: &Connection, id: i64, patch: &TodoPatch) -> Result<()> {
    let Some(guild_id) = one(db, "SELECT * FROM todos WHERE id = ?", [id], |r| {
        r.get::<_, String>("guild_id")
    })?
    else {
        return Ok(());
    };
    let mut sets = vec!["touched = 1"];
    let mut args = Vec::new();
    if let Some(done) = patch.done {
        sets.push("done = ?");
        args.push(SqlValue::Integer(done.into()));
    }
    if let Some(task) = &patch.task {
        let task = js_trim(task);
        if task.is_empty() {
            return Err(Error::Invalid("Task text cannot be empty."));
        }
        sets.push("task = ?");
        args.push(SqlValue::Text(task.to_owned()));
    }
    let mut resolved = None;
    if let Some(assignees) = &patch.assignees {
        let names = people_names(db, &guild_id)?;
        let assignees: Vec<_> = assignees
            .iter()
            .filter_map(|a| {
                let user_id = a.user_id.clone().filter(|id| !id.is_empty());
                let display_name = match &user_id {
                    Some(id) => names
                        .get(id)
                        .or(a.name.as_ref().filter(|name| !name.is_empty()))
                        .unwrap_or(id)
                        .clone(),
                    None => js_trim(a.name.as_deref().unwrap_or_default()).to_owned(),
                };
                (!display_name.is_empty()).then_some(ResolvedAssignee {
                    user_id,
                    display_name: Some(display_name),
                })
            })
            .collect();
        sets.push("assignee = ?");
        let joined = assignees
            .iter()
            .filter_map(|a| a.display_name.as_deref())
            .collect::<Vec<_>>()
            .join(", ");
        args.push(if assignees.is_empty() {
            SqlValue::Null
        } else {
            SqlValue::Text(joined)
        });
        resolved = Some(assignees);
    }
    args.push(SqlValue::Integer(id));
    let result = db.execute(
        &format!("UPDATE todos SET {} WHERE id = ?", sets.join(", ")),
        params_from_iter(args),
    );
    if matches!(&result, Err(rusqlite::Error::SqliteFailure(e, _)) if e.extended_code == rusqlite::ffi::SQLITE_CONSTRAINT_UNIQUE)
    {
        return Err(Error::Duplicate(
            "Another action item in this meeting already says that.",
        ));
    }
    result?;
    if let Some(resolved) = resolved {
        db.execute("DELETE FROM todo_assignees WHERE todo_id = ?", [id])?;
        insert_assignees(db, id, resolved)?;
    }
    Ok(())
}

fn delete_todo(db: &Connection, id: i64) -> Result<bool> {
    Ok(db.execute(
        "UPDATE todos SET deleted_at = ?, touched = 1 WHERE id = ? AND deleted_at IS NULL",
        params![timestamp(), id],
    )? > 0)
}

fn realign_todo_dates(db: &Connection) -> Result<usize> {
    Ok(db.execute(
        "UPDATE todos
            SET created_at = COALESCE(
              (SELECT s.created_at FROM summaries s WHERE s.meeting_id = todos.meeting_id),
              (SELECT m.started_at FROM meetings m WHERE m.id = todos.meeting_id),
              created_at
            )
          WHERE meeting_id IS NOT NULL
            AND created_at IS NOT (
              SELECT COALESCE(s.created_at, m.started_at)
                FROM meetings m LEFT JOIN summaries s ON s.meeting_id = m.id
               WHERE m.id = todos.meeting_id
            )",
        [],
    )?)
}

impl Store {
    pub fn seed_todos(
        &self,
        meeting_id: i64,
        guild_id: &str,
        items: &[ActionItem],
        created_at: Option<&str>,
    ) -> Result<usize> {
        let date = created_at.map_or_else(timestamp, str::to_owned);
        self.with_connection(|db| {
            transaction(db, |db| seed_todos(db, meeting_id, guild_id, items, &date))
        })
    }

    pub fn replace_auto_todos(
        &self,
        meeting_id: i64,
        guild_id: &str,
        items: &[ActionItem],
        created_at: Option<&str>,
    ) -> Result<usize> {
        let date = created_at.map_or_else(timestamp, str::to_owned);
        self.with_connection(|db| transaction(db, |db| {
            db.execute("DELETE FROM todo_assignees WHERE todo_id IN (SELECT id FROM todos WHERE meeting_id = ? AND touched = 0)", [meeting_id])?;
            db.execute("DELETE FROM todos WHERE meeting_id = ? AND touched = 0", [meeting_id])?;
            seed_missing_todos(db, meeting_id, guild_id, items, &date)
        }))
    }

    pub fn seed_missing_todos(
        &self,
        meeting_id: i64,
        guild_id: &str,
        items: &[ActionItem],
        created_at: Option<&str>,
    ) -> Result<usize> {
        let date = created_at.map_or_else(timestamp, str::to_owned);
        self.with_connection(|db| {
            transaction(db, |db| {
                seed_missing_todos(db, meeting_id, guild_id, items, &date)
            })
        })
    }

    pub fn list_todos(&self, guild_id: &str, filter: TodoFilter<'_>) -> Result<Vec<Todo>> {
        let mut conditions = vec!["t.guild_id = ?"];
        let mut args = vec![guild_id];
        if !filter.include_deleted {
            conditions.push("t.deleted_at IS NULL");
        }
        if filter.open {
            conditions.push("t.done = 0");
        }
        match filter.assignee {
            Some(Some(assignee)) => {
                conditions.push("t.assignee = ?");
                args.push(assignee);
            }
            Some(None) => conditions.push("t.assignee IS NULL"),
            None => {}
        }
        self.with_connection(|db| {
            let mut todos = all(
                db,
                &format!(
                    "{TODO_SELECT} WHERE {} ORDER BY t.id DESC",
                    conditions.join(" AND ")
                ),
                params_from_iter(args),
                Todo::row,
            )?;
            attach_assignees(db, guild_id, &mut todos)?;
            Ok(todos)
        })
    }

    pub fn get_todo(&self, id: i64) -> Result<Option<Todo>> {
        self.with_connection(|db| get_todo(db, id))
    }

    pub fn list_assignees(&self, guild_id: &str) -> Result<Vec<Assignee>> {
        self.with_connection(|db| all(db,
            "SELECT DISTINCT assignee FROM todos WHERE guild_id = ? AND deleted_at IS NULL ORDER BY assignee IS NOT NULL, assignee",
            [guild_id], |r| Ok(Assignee { assignee: r.get(0)? }),
        ))
    }

    pub fn list_people(&self, guild_id: &str) -> Result<Vec<Person>> {
        self.with_connection(|db| list_people(db, guild_id))
    }

    pub fn set_todo_done(&self, id: i64, done: bool) -> Result<()> {
        self.with_connection(|db| {
            db.execute(
                "UPDATE todos SET done = ?, touched = 1 WHERE id = ?",
                params![done, id],
            )?;
            Ok(())
        })
    }

    pub fn update_todo(&self, id: i64, patch: &TodoPatch) -> Result<Option<Todo>> {
        self.with_connection(|db| {
            transaction(db, |db| update_todo(db, id, patch))?;
            get_todo(db, id)
        })
    }

    pub fn delete_todo(&self, id: i64) -> Result<bool> {
        self.with_connection(|db| delete_todo(db, id))
    }

    pub fn restore_todo(&self, id: i64) -> Result<bool> {
        self.with_connection(|db| {
            Ok(db.execute("UPDATE todos SET deleted_at = NULL WHERE id = ?", [id])? > 0)
        })
    }

    pub fn merge_todos(&self, ids: &[i64]) -> Result<Todo> {
        let uniq: HashSet<_> = ids.iter().copied().filter(|id| *id != 0).collect();
        if uniq.len() < 2 {
            return Err(Error::Invalid("Pick at least two action items to merge."));
        }
        let sql = format!(
            "SELECT * FROM todos WHERE deleted_at IS NULL AND id IN ({}) ORDER BY id",
            placeholders(uniq.len())
        );
        self.with_connection(|db| {
            let keep = transaction(db, |db| {
                let rows = all(db, &sql, params_from_iter(&uniq), |r| {
                    Ok((
                        r.get::<_, i64>("id")?,
                        r.get::<_, String>("guild_id")?,
                        r.get::<_, bool>("done")?,
                    ))
                })?;
                if rows.len() != uniq.len() {
                    return Err(Error::NotFound("Some action items no longer exist."));
                }
                let (keep, guild, _) = &rows[0];
                if rows.iter().any(|(_, other, _)| other != guild) {
                    return Err(Error::Invalid("Action items belong to different servers."));
                }
                let mut merged = get_todo(db, *keep)?
                    .ok_or(Error::NotFound("Some action items no longer exist."))?
                    .assignees;
                let mut seen: HashSet<_> = merged
                    .iter()
                    .map(|a| {
                        assignee_key(a.user_id.as_deref(), a.name.as_deref().unwrap_or_default())
                    })
                    .collect();
                for (id, _, _) in &rows[1..] {
                    let todo = get_todo(db, *id)?
                        .ok_or(Error::NotFound("Some action items no longer exist."))?;
                    merged.extend(todo.assignees.into_iter().filter(|a| {
                        seen.insert(assignee_key(
                            a.user_id.as_deref(),
                            a.name.as_deref().unwrap_or_default(),
                        ))
                    }));
                }
                for (id, _, _) in &rows[1..] {
                    delete_todo(db, *id)?;
                }
                update_todo(
                    db,
                    *keep,
                    &TodoPatch {
                        done: Some(rows.iter().all(|(_, _, done)| *done)),
                        assignees: Some(merged),
                        task: None,
                    },
                )?;
                Ok(*keep)
            })?;
            get_todo(db, keep)?.ok_or(Error::NotFound("Some action items no longer exist."))
        })
    }

    pub fn backfill_todos(&self) -> Result<usize> {
        self.with_connection(|db| {
            let rows = all(
                db,
                "SELECT s.meeting_id, m.guild_id, s.notes_json,
                        COALESCE(s.created_at, m.started_at) AS created_at
                   FROM summaries s JOIN meetings m ON m.id = s.meeting_id",
                [],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, Option<String>>(1)?,
                        r.get::<_, Option<String>>(2)?,
                        r.get::<_, Option<String>>(3)?,
                    ))
                },
            )?;
            let mut count = 0;
            for (id, guild, notes, date) in rows {
                let notes: Value = serde_json::from_str(notes.as_deref().unwrap_or("null"))?;
                if notes.is_null() {
                    return Err(Error::Invalid("Cannot read action items from null notes."));
                }
                let action_items = &notes["actionItems"];
                let Some(items) = action_items.as_array() else {
                    if truthy(action_items) {
                        return Err(Error::Invalid("Stored action items must be an array."));
                    }
                    continue;
                };
                let items = items
                    .iter()
                    .filter_map(|item| {
                        let task = item["task"].as_str()?;
                        Some(ActionItem {
                            task: task.to_owned(),
                            assignee: item["assignee"].as_str().map(str::to_owned),
                        })
                    })
                    .collect::<Vec<_>>();
                // The original insert ignores rows with NULL guild or creation date.
                if let (Some(guild), Some(date)) = (guild, date) {
                    count +=
                        transaction(db, |db| seed_missing_todos(db, id, &guild, &items, &date))?;
                }
            }
            realign_todo_dates(db)?;
            Ok(count)
        })
    }

    pub fn realign_todo_dates(&self) -> Result<usize> {
        self.with_connection(realign_todo_dates)
    }
}

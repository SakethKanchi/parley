use std::collections::HashMap;

use gpui::SharedString;
use store::{Store, Todo, TodoAssignee, TodoFilter, TodoPatch};
use web_api::ops;

#[derive(Clone, Debug, Eq, Hash, PartialEq, Ord, PartialOrd)]
pub(super) enum PersonKey {
    Discord(String),
    Name(String),
    Unassigned,
}

impl PersonKey {
    pub(super) fn of(person: &TodoAssignee) -> Self {
        match &person.user_id {
            Some(id) => Self::Discord(id.clone()),
            None => Self::Name(person_name(person).to_lowercase()),
        }
    }

    pub(super) fn matches(&self, todo: &Todo) -> bool {
        match self {
            Self::Unassigned => todo.assignees.is_empty(),
            Self::Discord(id) => todo
                .assignees
                .iter()
                .any(|person| person.user_id.as_ref() == Some(id)),
            Self::Name(_) => todo
                .assignees
                .iter()
                .any(|person| Self::of(person) == *self),
        }
    }
}

pub(super) fn person_name(person: &TodoAssignee) -> &str {
    person
        .name
        .as_deref()
        .filter(|name| !name.trim().is_empty())
        .or(person.user_id.as_deref())
        .unwrap_or("Unknown assignee")
}

pub(super) struct Filter {
    pub key: Option<PersonKey>,
    pub name: SharedString,
    pub count: usize,
}

pub(super) fn filters(rows: &[Todo], completed: bool, current: Option<&Filter>) -> Vec<Filter> {
    let mut people = HashMap::new();
    let mut total = 0;
    let mut unassigned = 0;
    for todo in rows.iter().filter(|todo| completed || todo.done == 0) {
        total += 1;
        unassigned += usize::from(todo.assignees.is_empty());
        for person in &todo.assignees {
            let (name, count, last_item) =
                people
                    .entry(PersonKey::of(person))
                    .or_insert((person_name(person), 0, None));
            if *last_item != Some(todo.id) {
                *count += 1;
                *last_item = Some(todo.id);
                *name = person_name(person);
            }
        }
    }
    let mut chips = Vec::with_capacity(people.len() + 2);
    chips.push(Filter {
        key: None,
        name: "Everyone".into(),
        count: total,
    });
    for (key, (name, count, _)) in people {
        chips.push(Filter {
            key: Some(key),
            name: name.to_owned().into(),
            count,
        });
    }
    if let Some(current) = current
        && !chips.iter().any(|chip| chip.key == current.key)
        && current.key != Some(PersonKey::Unassigned)
    {
        chips.push(Filter {
            key: current.key.clone(),
            name: current.name.clone(),
            count: 0,
        });
    }
    chips[1..].sort_by_cached_key(|chip| (chip.name.to_lowercase(), chip.key.clone()));
    if unassigned > 0 || current.is_some_and(|chip| chip.key == Some(PersonKey::Unassigned)) {
        chips.push(Filter {
            key: Some(PersonKey::Unassigned),
            name: "Unassigned".into(),
            count: unassigned,
        });
    }
    chips
}

#[derive(Default)]
pub(super) struct Items {
    pub rows: Vec<Todo>,
    pub people: Vec<TodoAssignee>,
}

impl Items {
    pub(super) fn load(store: &Store, guild: &str) -> store::Result<Self> {
        let rows = store.list_todos(guild, TodoFilter::default())?;
        let people = store
            .list_people(guild)?
            .into_iter()
            .map(|p| TodoAssignee {
                user_id: Some(p.user_id),
                name: p.name,
            })
            .collect();
        Ok(Self { rows, people })
    }

    pub(super) fn upsert(&mut self, todo: Todo) {
        match self.rows.binary_search_by(|row| todo.id.cmp(&row.id)) {
            Ok(index) => self.rows[index] = todo,
            Err(index) => self.rows.insert(index, todo),
        }
    }
}

pub(super) enum Mutation {
    Patch(i64, TodoPatch),
    Delete(i64),
    Restore(i64),
    Merge(Vec<i64>),
}

pub(super) enum Change {
    Patch(Todo),
    Delete(i64),
    Restore(Option<Todo>),
    Merge(Todo, Vec<i64>),
}

impl Mutation {
    pub(super) fn apply(self, store: &Store) -> ops::Result<Change> {
        Ok(match self {
            Self::Patch(id, patch) => Change::Patch(ops::apply_patch(store, id, &patch)?),
            Self::Delete(id) => {
                ops::delete_item(store, id)?;
                Change::Delete(id)
            }
            Self::Restore(id) => Change::Restore(ops::restore_item(store, id)?),
            Self::Merge(ids) => Change::Merge(ops::merge_items(store, &ids)?, ids),
        })
    }
}

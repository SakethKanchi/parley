use gpui::SharedString;
use store::{Store, Todo, TodoAssignee, TodoFilter, TodoPatch};
use web_api::ops::{self, UNASSIGNED_ASSIGNEE};

pub(super) struct Filter {
    pub key: Option<String>,
    pub name: SharedString,
    pub count: usize,
}

pub(super) fn filters(rows: &[Todo], completed: bool, current: Option<&Filter>) -> Vec<Filter> {
    let counts = ops::assignee_counts(rows, completed);
    let mut chips = Vec::with_capacity(counts.people.len() + 2);
    chips.push(Filter {
        key: None,
        name: "Everyone".into(),
        count: counts.total,
    });
    chips.extend(counts.people.into_iter().map(|(key, person)| Filter {
        key: Some(key),
        name: person.last_name.to_owned().into(),
        count: person.count,
    }));
    let current_key = current.and_then(|chip| chip.key.as_deref());
    if let Some(current) = current
        && !chips.iter().any(|chip| chip.key == current.key)
        && current_key != Some(UNASSIGNED_ASSIGNEE)
    {
        chips.push(Filter {
            key: current.key.clone(),
            name: current.name.clone(),
            count: 0,
        });
    }
    chips[1..].sort_by_cached_key(|chip| (chip.name.to_lowercase(), chip.key.clone()));
    if counts.unassigned > 0 || current_key == Some(UNASSIGNED_ASSIGNEE) {
        chips.push(Filter {
            key: Some(UNASSIGNED_ASSIGNEE.into()),
            name: "Unassigned".into(),
            count: counts.unassigned,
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

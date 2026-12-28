use std::time::Duration;

mod model;
mod row;

use gpui::{
    AnyWindowHandle, Context, Div, Entity, EventEmitter, FocusHandle, IntoElement, Render, Role,
    SharedString, Subscription, Window, div, prelude::*, px, rgb,
};
use gpui_component::{
    Disableable, Icon, WindowExt,
    input::{InputEvent, InputState},
    notification::Notification,
    scroll::ScrollableElement,
    switch::Switch,
};
use store::{Todo, TodoAssignee, TodoPatch};
use web_api::ops::{assignee_key, assignee_matches};

use crate::{AppData, actions::Id, theme, ui};

use self::model::{Change, Filter, Items, Mutation, filters};
use super::{Navigate, Screen};

pub struct ActionItems {
    data: AppData,
    items: Items,
    chips: Vec<Filter>,
    person: Option<Filter>,
    show_completed: bool,
    loading: bool,
    load_failed: bool,
    pending: bool,
    window: Option<AnyWindowHandle>,
    next_undo: usize,
    error: Option<SharedString>,
    mode: Mode,
    selected: Option<i64>,
    pub(crate) selection_focus: FocusHandle,
    reveal: ui::RevealRow,
}

enum Mode {
    Browse,
    Edit {
        id: i64,
        input: Entity<InputState>,
        _submit: Subscription,
    },
    Assign {
        id: i64,
        options: Vec<TodoAssignee>,
        checked: Vec<bool>,
    },
    Merge(Vec<i64>),
}

#[cfg(test)]
mod tests;

impl ActionItems {
    pub fn new(data: AppData, _route: Screen, cx: &mut Context<Self>) -> Self {
        let mut screen = Self {
            data,
            items: Items::default(),
            chips: Vec::new(),
            person: None,
            show_completed: false,
            loading: false,
            load_failed: false,
            pending: false,
            window: None,
            next_undo: 0,
            error: None,
            mode: Mode::Browse,
            selected: None,
            selection_focus: cx.focus_handle(),
            reveal: ui::RevealRow::default(),
        };
        screen.load(cx);
        screen
    }

    fn visible_items(&self) -> impl Iterator<Item = &Todo> {
        let person = self
            .person
            .as_ref()
            .and_then(|filter| filter.key.as_deref());
        self.items.rows.iter().filter(move |row| {
            (self.show_completed || row.done == 0)
                && person.is_none_or(|key| assignee_matches(row, key))
        })
    }

    fn selection_position(&self) -> Option<usize> {
        let selected = self.selected?;
        self.visible_items().position(|row| row.id == selected)
    }

    fn restore_selection(&mut self, position: Option<usize>) {
        let selected = ui::keep_selection(
            self.visible_items().map(|row| row.id),
            self.selected,
            position,
        );
        if selected != self.selected
            && let Some(id) = selected
        {
            self.reveal.select(id);
        }
        self.selected = selected;
    }

    pub(crate) fn action_available(&self, id: Id) -> bool {
        if self.pending || !matches!(self.mode, Mode::Browse) {
            return false;
        }
        match id {
            Id::Next | Id::Previous => self.visible_items().next().is_some(),
            Id::OpenMeeting => self
                .visible_items()
                .any(|row| Some(row.id) == self.selected && row.meeting_id.is_some()),
            Id::Open | Id::ToggleItem | Id::EditItem | Id::ReassignItem | Id::DeleteItem => self
                .visible_items()
                .any(|row| Some(row.id) == self.selected),
            _ => false,
        }
    }

    pub(crate) fn run_action(&mut self, id: Id, window: &mut Window, cx: &mut Context<Self>) {
        if !self.action_available(id) {
            return;
        }
        if matches!(id, Id::Next | Id::Previous) {
            let next = ui::move_selection(
                self.visible_items().map(|item| item.id).enumerate(),
                self.selected,
                id == Id::Next,
            );
            if let Some((_, id)) = next {
                self.selected = Some(id);
                self.selection_focus.focus(window, cx);
                self.reveal.select(id);
                cx.notify();
            }
        } else if let Some(item) = self.selected {
            if id == Id::DeleteItem {
                let Some(task) = self
                    .items
                    .rows
                    .iter()
                    .find(|row| row.id == item)
                    .map(|row| row.task.clone())
                else {
                    return;
                };
                let view = cx.weak_entity();
                window.open_dialog(cx, move |dialog, _, _| {
                    let view = view.clone();
                    dialog
                        .title("Delete this action item?")
                        .child(ui::meta(task.clone()))
                        .shadow_none()
                        .close_button(false)
                        .footer(ui::confirm_footer(
                            "Delete action item",
                            ui::Variant::Danger,
                        ))
                        .on_ok(move |_, window, cx| {
                            let _ =
                                view.update(cx, |view, cx| view.row_action(item, id, window, cx));
                            true
                        })
                });
            } else {
                self.row_action(item, id, window, cx);
            }
        }
    }

    fn row_action(&mut self, id: i64, action: Id, window: &mut Window, cx: &mut Context<Self>) {
        if self.pending || !matches!(self.mode, Mode::Browse) {
            return;
        }
        let Some(row) = self.items.rows.iter().find(|row| row.id == id) else {
            return;
        };
        self.selected = Some(id);
        match action {
            Id::ToggleItem => self.mutate(
                Mutation::Patch(
                    id,
                    TodoPatch {
                        done: Some(row.done == 0),
                        ..Default::default()
                    },
                ),
                None,
                cx,
            ),
            Id::Open | Id::EditItem => self.edit(id, window, cx),
            Id::OpenMeeting => {
                if let Some(id) = row.meeting_id {
                    cx.emit(Navigate(Screen::Meeting(id)));
                }
            }
            Id::ReassignItem => self.assign(id, cx),
            Id::DeleteItem => self.mutate(Mutation::Delete(id), None, cx),
            _ => {}
        }
    }

    fn load(&mut self, cx: &mut Context<Self>) {
        let Some(guild) = self.data.guild_id.clone() else {
            return;
        };
        self.loading = true;
        self.load_failed = false;
        let store = self.data.store.clone();
        let task = cx.background_spawn(async move { Items::load(&store, &guild) });
        cx.spawn(async move |view, cx| {
            let result = task.await;
            let _ = view.update(cx, |view, cx| {
                view.loading = false;
                match result {
                    Ok(items) => {
                        let position = view.selection_position();
                        let exists = |id| items.rows.iter().any(|row| row.id == id);
                        match &mut view.mode {
                            Mode::Edit { id, .. } | Mode::Assign { id, .. } if !exists(*id) => {
                                view.mode = Mode::Browse;
                            }
                            Mode::Merge(ids) => ids.retain(|id| exists(*id)),
                            _ => {}
                        }
                        view.items = items;
                        view.restore_selection(position);
                        view.update_filters();
                    }
                    Err(_) => view.load_failed = true,
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn update_filters(&mut self) {
        self.chips = filters(&self.items.rows, self.show_completed, self.person.as_ref());
    }

    fn set_show_completed(&mut self, show: bool, cx: &mut Context<Self>) {
        let position = self.selection_position();
        self.show_completed = show;
        self.restore_selection(position);
        self.update_filters();
        cx.notify();
    }

    fn select_filter(&mut self, index: usize, cx: &mut Context<Self>) {
        let position = self.selection_position();
        let filter = &self.chips[index];
        self.person = filter.key.as_ref().map(|_| Filter {
            key: filter.key.clone(),
            name: filter.name.clone(),
            count: filter.count,
        });
        self.restore_selection(position);
        cx.notify();
    }

    fn browse(&mut self, cx: &mut Context<Self>) {
        self.mode = Mode::Browse;
        self.error = None;
        cx.notify();
    }

    fn edit(&mut self, id: i64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(item) = self.items.rows.iter().find(|item| item.id == id) else {
            return;
        };
        let value = item.task.clone();
        let input = cx.new(|cx| InputState::new(window, cx).default_value(value));
        let submit = cx.subscribe(&input, |view, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                view.save_edit(cx);
            }
        });
        input.update(cx, |state, cx| state.focus(window, cx));
        self.mode = Mode::Edit {
            id,
            input,
            _submit: submit,
        };
        self.error = None;
        cx.notify();
    }

    fn save_edit(&mut self, cx: &mut Context<Self>) {
        if let Mode::Edit { id, input, .. } = &self.mode {
            let task = input.read(cx).value().to_string();
            self.mutate(
                Mutation::Patch(
                    *id,
                    TodoPatch {
                        task: Some(task),
                        ..Default::default()
                    },
                ),
                Some("Action item text saved."),
                cx,
            );
        }
    }

    fn assign(&mut self, id: i64, cx: &mut Context<Self>) {
        let Some(item) = self.items.rows.iter().find(|item| item.id == id) else {
            return;
        };
        let mut options = self.items.people.clone();
        let mut remaining: std::collections::HashSet<_> =
            item.assignees.iter().map(assignee_key).collect();
        let mut checked: Vec<_> = options
            .iter()
            .map(|person| remaining.remove(&assignee_key(person)))
            .collect();
        for person in &item.assignees {
            if remaining.remove(&assignee_key(person)) {
                options.push(person.clone());
                checked.push(true);
            }
        }
        self.mode = Mode::Assign {
            id,
            options,
            checked,
        };
        self.error = None;
        cx.notify();
    }

    fn save_assignees(&mut self, cx: &mut Context<Self>) {
        if let Mode::Assign {
            id,
            options,
            checked,
        } = &self.mode
        {
            let assignees = options
                .iter()
                .zip(checked)
                .filter(|(_, selected)| **selected)
                .map(|(person, _)| person.clone())
                .collect();
            self.mutate(
                Mutation::Patch(
                    *id,
                    TodoPatch {
                        assignees: Some(assignees),
                        ..Default::default()
                    },
                ),
                Some("Assignees saved."),
                cx,
            );
        }
    }

    fn confirm_merge(&self, window: &mut Window, cx: &mut Context<Self>) {
        let Mode::Merge(ids) = &self.mode else {
            return;
        };
        if ids.len() < 2 {
            return;
        }
        let ids = ids.clone();
        let title: SharedString = format!("Merge {} action items?", ids.len()).into();
        let view = cx.weak_entity();
        window.open_alert_dialog(cx, move |dialog, _, _| {
            let view = view.clone();
            let ids = ids.clone();
            dialog.confirm()
                .title(title.clone())
                .description("The oldest item keeps its text and meeting and gets every assignee. It is complete only if all selected items are complete.")
                .footer(ui::confirm_footer("Merge selected", ui::Variant::Primary))
                .on_ok(move |_, _, cx| {
                    let _ = view.update(cx, |view, cx| {
                        view.mutate(Mutation::Merge(ids.clone()), Some("Action items merged."), cx);
                    });
                    true
                })
        });
    }

    fn mutate(&mut self, mutation: Mutation, notice: Option<&'static str>, cx: &mut Context<Self>) {
        if self.pending {
            return;
        }
        self.pending = true;
        self.error = None;
        let store = self.data.store.clone();
        let task = cx.background_spawn(async move { mutation.apply(&store) });
        cx.spawn(async move |view, cx| {
            let result = task.await;
            let _ = view.update(cx, |view, cx| {
                view.pending = false;
                match result {
                    Ok(change) => {
                        let position = view.selection_position();
                        match change {
                            Change::Patch(todo) => view.items.upsert(todo),
                            Change::Delete(id) => {
                                view.items.rows.retain(|row| row.id != id);
                                view.deleted_toast(id, cx);
                            }
                            Change::Restore(todo) => {
                                if let Some(todo) = todo {
                                    view.items.upsert(todo);
                                }
                            }
                            Change::Merge(todo, removed) => {
                                view.items.rows.retain(|row| !removed.contains(&row.id));
                                view.items.upsert(todo);
                            }
                        }
                        view.mode = Mode::Browse;
                        view.restore_selection(position);
                        if let Some(message) = notice {
                            ui::notify(view.window, Notification::success(message), cx);
                        }
                        view.update_filters();
                    }
                    Err(error) => {
                        view.error = Some(error.message().into());
                        view.load(cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn deleted_toast(&mut self, id: i64, cx: &mut Context<Self>) {
        struct UndoActionItem;
        const UNDO_TIME: Duration = Duration::from_secs(6);
        let Some(window) = self.window else { return };
        self.next_undo += 1;
        let key: SharedString = format!("{:?}-{}", cx.entity_id(), self.next_undo).into();
        let view = cx.entity();
        cx.defer(move |cx| {
            let _ = window.update(cx, |_, window, cx| {
                let clock = cx.background_executor().clone();
                let deadline = clock.now() + UNDO_TIME;
                let timeout = clock.timer(UNDO_TIME);
                window.push_notification(
                    Notification::info("Action item deleted")
                        .id1::<UndoActionItem>(key.clone())
                        .action(move |_, _, toast| {
                            let view = view.clone();
                            let clock = clock.clone();
                            ui::button("undo-delete", ui::Variant::Quiet)
                                .label("Undo")
                                .debug_selector(|| "Undo".to_owned())
                                .on_click(toast.listener(move |note, _, window, cx| {
                                    if clock.now() >= deadline {
                                        return;
                                    }
                                    let restored = view.update(cx, |view, cx| {
                                        if view.pending {
                                            return false;
                                        }
                                        view.mutate(
                                            Mutation::Restore(id),
                                            Some("Action item restored."),
                                            cx,
                                        );
                                        true
                                    });
                                    if restored {
                                        note.dismiss(window, cx);
                                    }
                                }))
                        }),
                    cx,
                );
                window
                    .spawn(cx, async move |cx| {
                        timeout.await;
                        let _ = cx.update(|window, cx| {
                            window.remove_notification1::<UndoActionItem>(key, cx)
                        });
                    })
                    .detach();
            });
        });
    }

    fn error_banner(&self) -> Option<gpui::Stateful<Div>> {
        self.error
            .clone()
            .map(|error| ui::callout("action-error", error, ui::Severity::Error))
    }

    fn filter_chip(&self, index: usize, filter: &Filter, cx: &Context<Self>) -> impl IntoElement {
        let selected = filter.key.as_ref()
            == self
                .person
                .as_ref()
                .and_then(|current| current.key.as_ref());
        let enabled = matches!(self.mode, Mode::Browse) && !self.pending;
        ui::filter_chip(
            ("action-filter", index),
            format!("{}: {}", filter.name, filter.count),
            selected,
        )
        .child(filter.name.clone())
        .child(ui::meta(filter.count.to_string()))
        .tab_stop(enabled)
        .when_else(
            enabled,
            |chip| chip.on_click(cx.listener(move |view, _, _, cx| view.select_filter(index, cx))),
            |chip| chip.opacity(0.5),
        )
    }

    fn toolbar(&self, cx: &Context<Self>) -> Div {
        div()
            .flex()
            .flex_wrap()
            .items_start()
            .justify_between()
            .gap(px(theme::SPACE_3))
            .child(
                div()
                    .id("assignee-filters")
                    .role(Role::Group)
                    .aria_label("Filter by assignee")
                    .flex()
                    .flex_wrap()
                    .gap(px(theme::SPACE_2))
                    .children(
                        self.chips
                            .iter()
                            .enumerate()
                            .map(|(index, filter)| self.filter_chip(index, filter, cx)),
                    ),
            )
            .child(
                div()
                    .id("completed-control")
                    .debug_selector(|| "Show completed".to_owned())
                    .h(px(32.))
                    .flex()
                    .items_center()
                    .px(px(theme::SPACE_1))
                    .child(
                        Switch::new("show-completed")
                            .label("Show completed")
                            .checked(self.show_completed)
                            .disabled(!matches!(self.mode, Mode::Browse) || self.pending)
                            .on_change(
                                cx.listener(|view, show, _, cx| view.set_show_completed(*show, cx)),
                            ),
                    ),
            )
    }

    fn merge_controls(&self, selected: &[i64], cx: &Context<Self>) -> Div {
        theme::panel()
            .p(px(theme::SPACE_3))
            .flex()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap(px(theme::SPACE_3))
            .child(
                div()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(
                        theme::TITLE
                            .style(div())
                            .child("Select at least two action items to merge"),
                    )
                    .child(
                        theme::META
                            .style(div())
                            .text_color(rgb(theme::active().muted))
                            .child(format!(
                                "{} selected · Cancel to change filters.",
                                selected.len()
                            )),
                    ),
            )
            .child(
                div()
                    .flex()
                    .gap(px(theme::SPACE_2))
                    .child(
                        ui::button("merge-selected", ui::Variant::Primary)
                            .label("Merge selected")
                            .debug_selector(|| "Merge selected".to_owned())
                            .disabled(selected.len() < 2 || self.pending)
                            .on_click(
                                cx.listener(|view, _, window, cx| view.confirm_merge(window, cx)),
                            ),
                    )
                    .child(
                        ui::button("cancel-merge", ui::Variant::Default)
                            .label("Cancel")
                            .disabled(self.pending)
                            .on_click(cx.listener(|view, _, _, cx| view.browse(cx))),
                    ),
            )
    }

    pub(crate) fn toolbar_actions(&self, cx: &Context<Self>) -> impl IntoElement {
        let visible = self
            .chips
            .iter()
            .find(|chip| chip.key.as_ref() == self.person.as_ref().and_then(|p| p.key.as_ref()));
        div().when(
            matches!(self.mode, Mode::Browse) && visible.is_some_and(|chip| chip.count >= 2),
            |toolbar| {
                toolbar.child(
                    ui::button("begin-merge", ui::Variant::Default)
                        .icon(Icon::empty().path("icons/merge.svg"))
                        .label("Merge duplicates")
                        .debug_selector(|| "Merge duplicates".to_owned())
                        .disabled(self.pending)
                        .on_click(cx.listener(|view, _, _, cx| {
                            view.mode = Mode::Merge(Vec::new());
                            view.error = None;
                            cx.notify();
                        })),
                )
            },
        )
    }
}

impl EventEmitter<Navigate> for ActionItems {}

impl Render for ActionItems {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.window = Some(window.window_handle());
        let screen = ui::scroll_page("action-items-screen").track_focus(&self.selection_focus);
        if self.data.guild_id.is_none() {
            return screen
                .child(ui::empty_state(
                    "action-items",
                    "No Discord server selected",
                    "Choose a server to see its action items.",
                    None,
                ))
                .overflow_y_scroll()
                .track_scroll(&self.reveal.scroll)
                .vertical_scrollbar(&self.reveal.scroll);
        }
        if self.loading {
            return screen
                .children(self.error_banner())
                .child(ui::loading("action-items", "Fetching action items", 5))
                .overflow_y_scroll()
                .track_scroll(&self.reveal.scroll)
                .vertical_scrollbar(&self.reveal.scroll);
        }
        if self.load_failed {
            return screen
                .children(self.error_banner())
                .child(ui::empty_state(
                    "action-items",
                    "Could not load action items",
                    "Try loading the list again.",
                    Some(
                        ui::button("retry-action-items", ui::Variant::Default)
                            .label("Retry")
                            .on_click(cx.listener(|view, _, _, cx| view.load(cx)))
                            .into_any_element(),
                    ),
                ))
                .overflow_y_scroll()
                .track_scroll(&self.reveal.scroll)
                .vertical_scrollbar(&self.reveal.scroll);
        }

        let person = self
            .person
            .as_ref()
            .and_then(|filter| filter.key.as_deref());
        let visible = self
            .chips
            .iter()
            .find(|chip| chip.key.as_deref() == person)
            .map_or(0, |chip| chip.count);
        let open = self.items.rows.iter().filter(|row| row.done == 0).count();
        let wide = window.viewport_size().width >= px(theme::COMPACT);
        screen
            .child(ui::meta(format!("{open} open")))
            .child(self.toolbar(cx))
            .children(self.error_banner())
            .when(self.pending, |screen| {
                screen.child(
                    theme::META
                        .style(div().id("action-saving").role(Role::Status))
                        .child("Saving…"),
                )
            })
            .when_some(
                if let Mode::Merge(selected) = &self.mode {
                    Some(selected)
                } else {
                    None
                },
                |screen, selected| screen.child(self.merge_controls(selected, cx)),
            )
            .when(visible == 0, |screen| {
                screen.child(if self.items.rows.is_empty() {
                    ui::empty_state(
                        "action-items",
                        "No action items yet",
                        "Action items appear here once meetings are summarized.",
                        None,
                    )
                } else if !self.show_completed {
                    ui::empty_state(
                        "action-items",
                        "No open action items in this view",
                        "Turn on Show completed to see finished action items.",
                        None,
                    )
                } else {
                    ui::empty_state(
                        "action-items",
                        "No action items for this assignee",
                        "Choose Everyone to see other action items.",
                        None,
                    )
                })
            })
            .when(visible != 0, |screen| {
                screen.child(
                    theme::panel()
                        .id("action-items-list")
                        .role(Role::List)
                        .flex_shrink_0()
                        .flex()
                        .flex_col()
                        .children(
                            self.visible_items()
                                .enumerate()
                                .map(|(index, row)| self.row(row, index == 0, wide, cx)),
                        ),
                )
            })
            .overflow_y_scroll()
            .track_scroll(&self.reveal.scroll)
            .vertical_scrollbar(&self.reveal.scroll)
    }
}

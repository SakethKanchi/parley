mod model;
mod row;

use gpui::{
    Context, Div, Entity, EventEmitter, IntoElement, Render, Role, SharedString, Subscription,
    Window, div, prelude::*, px, rgb,
};
use gpui_component::{
    Disableable, Sizable, WindowExt,
    button::{Button, ButtonVariants},
    dialog::DialogButtonProps,
    input::{InputEvent, InputState},
    switch::Switch,
};
use store::{TodoAssignee, TodoPatch};
use web_api::ops::{assignee_key, assignee_matches};

use crate::{AppData, theme};

use self::model::{Change, Filter, Items, Mutation, filters};
use super::{Navigate, Screen, coming, heading};

pub struct ActionItems {
    data: AppData,
    items: Items,
    chips: Vec<Filter>,
    person: Option<Filter>,
    show_completed: bool,
    loading: bool,
    load_failed: bool,
    pending: bool,
    undo: Option<i64>,
    notice: Option<&'static str>,
    error: Option<SharedString>,
    mode: Mode,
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
            undo: None,
            notice: None,
            error: None,
            mode: Mode::Browse,
        };
        screen.load(cx);
        screen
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
                        let exists = |id| items.rows.iter().any(|row| row.id == id);
                        match &mut view.mode {
                            Mode::Edit { id, .. } | Mode::Assign { id, .. } if !exists(*id) => {
                                view.mode = Mode::Browse;
                            }
                            Mode::Merge(ids) => ids.retain(|id| exists(*id)),
                            _ => {}
                        }
                        view.items = items;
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
        self.show_completed = show;
        self.update_filters();
        cx.notify();
    }

    fn select_filter(&mut self, index: usize, cx: &mut Context<Self>) {
        let filter = &self.chips[index];
        self.person = filter.key.as_ref().map(|_| Filter {
            key: filter.key.clone(),
            name: filter.name.clone(),
            count: filter.count,
        });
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
        self.notice = None;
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
                "Action item text saved.",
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
        self.notice = None;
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
                "Assignees saved.",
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
                .button_props(DialogButtonProps::default().ok_text("Merge selected"))
                .on_ok(move |_, _, cx| {
                    let _ = view.update(cx, |view, cx| {
                        view.mutate(Mutation::Merge(ids.clone()), "Action items merged.", cx);
                    });
                    true
                })
        });
    }

    fn mutate(&mut self, mutation: Mutation, notice: &'static str, cx: &mut Context<Self>) {
        if self.pending {
            return;
        }
        self.pending = true;
        self.error = None;
        self.notice = None;
        let store = self.data.store.clone();
        let task = cx.background_spawn(async move { mutation.apply(&store) });
        cx.spawn(async move |view, cx| {
            let result = task.await;
            let _ = view.update(cx, |view, cx| {
                view.pending = false;
                match result {
                    Ok(change) => {
                        match change {
                            Change::Patch(todo) => view.items.upsert(todo),
                            Change::Delete(id) => {
                                view.items.rows.retain(|row| row.id != id);
                                view.undo = Some(id);
                            }
                            Change::Restore(todo) => {
                                view.undo = None;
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
                        view.notice = Some(notice);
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

    fn error_banner(&self) -> Option<Div> {
        self.error.clone().map(|error| {
            theme::panel()
                .p(px(theme::SPACE_3))
                .child(div().id("action-error").role(Role::Alert).child(error))
        })
    }

    fn filter_chip(&self, index: usize, filter: &Filter, cx: &Context<Self>) -> impl IntoElement {
        let selected = filter.key.as_ref()
            == self
                .person
                .as_ref()
                .and_then(|current| current.key.as_ref());
        let enabled = matches!(self.mode, Mode::Browse) && !self.pending;
        Button::new(("action-filter", index))
            .label(filter.name.clone())
            .small()
            .outline()
            .disabled(!enabled)
            .toggled(selected)
            .when(selected, |chip| chip.primary())
            .accessibility_label(format!("{}: {}", filter.name, filter.count))
            .child(
                theme::META
                    .style(div())
                    .text_color(rgb(theme::MUTED))
                    .child(filter.count.to_string()),
            )
            .on_click(cx.listener(move |view, _, _, cx| view.select_filter(index, cx)))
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
                            .text_color(rgb(theme::MUTED))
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
                        Button::new("merge-selected")
                            .label("Merge selected")
                            .primary()
                            .small()
                            .debug_selector(|| "Merge selected".to_owned())
                            .disabled(selected.len() < 2 || self.pending)
                            .on_click(
                                cx.listener(|view, _, window, cx| view.confirm_merge(window, cx)),
                            ),
                    )
                    .child(
                        Button::new("cancel-merge")
                            .label("Cancel")
                            .outline()
                            .small()
                            .disabled(self.pending)
                            .on_click(cx.listener(|view, _, _, cx| view.browse(cx))),
                    ),
            )
    }

    fn undo_notice(&self, id: i64, cx: &Context<Self>) -> Div {
        theme::panel()
            .px(px(theme::SPACE_3))
            .py(px(theme::SPACE_1))
            .flex()
            .items_center()
            .gap(px(theme::SPACE_2))
            .w_auto()
            .child(
                div()
                    .id("action-delete-notice")
                    .role(Role::Status)
                    .child("Action item deleted."),
            )
            .child(
                Button::new("undo-delete")
                    .label("Undo")
                    .link()
                    .small()
                    .debug_selector(|| "Undo".to_owned())
                    .disabled(self.pending || !matches!(self.mode, Mode::Browse))
                    .on_click(cx.listener(move |view, _, _, cx| {
                        view.mutate(Mutation::Restore(id), "Action item restored.", cx)
                    })),
            )
            .child(
                Button::new("dismiss-undo")
                    .label("Dismiss")
                    .ghost()
                    .small()
                    .disabled(self.pending)
                    .on_click(cx.listener(|view, _, _, cx| {
                        view.undo = None;
                        cx.notify();
                    })),
            )
    }
}

impl EventEmitter<Navigate> for ActionItems {}

impl Render for ActionItems {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let screen = div()
            .id("action-items-screen")
            .size_full()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(theme::SPACE_4));
        if self.data.guild_id.is_none() {
            return screen.child(heading("Action items")).child(coming(
                "No Discord server selected",
                "Choose a server to see its action items.",
            ));
        }
        if self.loading {
            return screen
                .child(heading("Action items"))
                .children(self.error_banner())
                .child(coming("Loading action items…", ""));
        }
        if self.load_failed {
            return screen
                .child(heading("Action items"))
                .children(self.error_banner())
                .child(
                    coming("Could not load action items", "Try loading the list again.").child(
                        Button::new("retry-action-items")
                            .label("Retry")
                            .outline()
                            .small()
                            .on_click(cx.listener(|view, _, _, cx| view.load(cx))),
                    ),
                );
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
        let wide = window.viewport_size().width >= px(1090.);
        screen
            .child(
                div()
                    .flex()
                    .items_start()
                    .justify_between()
                    .flex_wrap()
                    .gap(px(theme::SPACE_2))
                    .child(
                        div().child(heading("Action items")).child(
                            theme::META
                                .style(div())
                                .text_color(rgb(theme::SECONDARY))
                                .child(format!("{open} open")),
                        ),
                    )
                    .when(
                        matches!(self.mode, Mode::Browse) && visible >= 2,
                        |header| {
                            header.child(
                                Button::new("begin-merge")
                                    .label("Merge duplicates")
                                    .small()
                                    .outline()
                                    .debug_selector(|| "Merge duplicates".to_owned())
                                    .disabled(self.pending)
                                    .on_click(cx.listener(|view, _, _, cx| {
                                        view.mode = Mode::Merge(Vec::new());
                                        view.error = None;
                                        view.notice = None;
                                        cx.notify();
                                    })),
                            )
                        },
                    ),
            )
            .child(self.toolbar(cx))
            .when_some(self.undo, |screen, id| {
                screen.child(self.undo_notice(id, cx))
            })
            .children(self.error_banner())
            .when_some(
                self.notice.filter(|_| self.undo.is_none()),
                |screen, notice| {
                    screen.child(
                        theme::META
                            .style(div().id("action-notice").role(Role::Status))
                            .text_color(rgb(theme::SECONDARY))
                            .child(notice),
                    )
                },
            )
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
                    coming(
                        "No action items yet",
                        "Action items appear here once meetings are summarized.",
                    )
                } else if !self.show_completed {
                    coming(
                        "No open action items in this view",
                        "Turn on Show completed to see finished action items.",
                    )
                } else {
                    coming(
                        "No action items for this assignee",
                        "Choose Everyone to see other action items.",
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
                            self.items
                                .rows
                                .iter()
                                .filter(|row| {
                                    (self.show_completed || row.done == 0)
                                        && person.is_none_or(|key| assignee_matches(row, key))
                                })
                                .enumerate()
                                .map(|(index, row)| self.row(row, index == 0, wide, cx)),
                        ),
                )
            })
    }
}

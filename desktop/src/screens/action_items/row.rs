use chrono::{Datelike, Local};
use gpui::{
    Context, Div, FontWeight, InteractiveElement, IntoElement, Role, div, prelude::*, px, rgb,
};
use gpui_component::{
    Disableable, Sizable,
    button::{Button, ButtonVariants},
    checkbox::Checkbox,
    input::Input,
};
use store::{Todo, TodoAssignee, TodoPatch};
use web_api::ops::{assignee_name, parse_utc};

use crate::{
    icons::icon,
    meeting_rows::person_color,
    screens::{button, live::dot},
    theme,
};

use super::{ActionItems, Mode, Mutation, Navigate, Screen};

impl ActionItems {
    pub(super) fn row(
        &self,
        item: &Todo,
        first: bool,
        wide: bool,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let id = item.id;
        let done = item.done != 0;
        let busy = self.pending || !matches!(self.mode, Mode::Browse);
        let merging = matches!(self.mode, Mode::Merge(_));
        let selected = matches!(&self.mode, Mode::Merge(ids) if ids.contains(&id));
        let editors = matches!(self.mode, Mode::Edit { id: current, .. } | Mode::Assign { id: current, .. } if current == id);
        let assignees = div()
            .flex()
            .flex_wrap()
            .gap_x(px(theme::SPACE_2))
            .gap_y(px(theme::SPACE_1))
            .text_color(rgb(theme::SECONDARY))
            .min_w_0()
            .when(item.assignees.is_empty(), |group| {
                group.child(div().text_color(rgb(theme::MUTED)).child("Unassigned"))
            })
            .children(item.assignees.iter().map(assignee));
        let mut details = div()
            .flex_1()
            .min_w_0()
            .flex()
            .gap(px(theme::SPACE_2))
            .when(wide, |row| row.items_center().gap(px(theme::SPACE_3)))
            .when(!wide, |row| row.flex_col());
        details = details
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .font_weight(if done {
                        FontWeight::NORMAL
                    } else {
                        FontWeight::MEDIUM
                    })
                    .when(done, |task| {
                        task.line_through().text_color(rgb(theme::MUTED))
                    })
                    .child(item.task.clone()),
            )
            .child(assignees.when(wide, |group| group.w(px(142.)).flex_shrink_0()))
            .child(self.source(item, wide, cx));
        if !merging {
            details = details.child(
                div()
                    .flex()
                    .flex_shrink_0()
                    .flex_wrap()
                    .gap(px(theme::SPACE_1))
                    .child(
                        Button::new("edit")
                            .label("Edit")
                            .ghost()
                            .small()
                            .compact()
                            .debug_selector(|| format!("edit-{id}"))
                            .accessibility_label(format!("Edit text: {}", item.task))
                            .disabled(busy)
                            .on_click(
                                cx.listener(move |view, _, window, cx| view.edit(id, window, cx)),
                            ),
                    )
                    .child(
                        Button::new("reassign")
                            .label("Reassign")
                            .ghost()
                            .small()
                            .compact()
                            .debug_selector(|| format!("reassign-{id}"))
                            .accessibility_label(format!("Reassign: {}", item.task))
                            .disabled(busy)
                            .on_click(cx.listener(move |view, _, _, cx| view.assign(id, cx))),
                    )
                    .child(
                        Button::new("delete")
                            .label("Delete")
                            .ghost()
                            .small()
                            .compact()
                            .debug_selector(|| format!("delete-{id}"))
                            .accessibility_label(format!("Delete: {}", item.task))
                            .disabled(busy)
                            .on_click(cx.listener(move |view, _, _, cx| {
                                view.mutate(Mutation::Delete(id), "Action item deleted.", cx)
                            })),
                    ),
            );
        }
        div()
            .id(("action-item", id as u64))
            .role(Role::ListItem)
            .debug_selector(|| item.task.clone())
            .flex()
            .flex_col()
            .gap(px(theme::SPACE_2))
            .when(!first, |row| {
                row.border_t_1().border_color(rgb(theme::RULE))
            })
            .when(selected, |row| row.bg(rgb(theme::HOVER)))
            .px(px(theme::SPACE_3))
            .py(px(theme::SPACE_2))
            .child(
                div()
                    .flex()
                    .items_start()
                    .gap(px(theme::SPACE_3))
                    .min_h(px(36.))
                    .when(wide, |row| row.items_center())
                    .child(
                        div()
                            .size(px(24.))
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                Checkbox::new("item-checkbox")
                                    .debug_selector(|| format!("check-{id}"))
                                    .accessibility_label(format!(
                                        "{}: {}",
                                        if merging {
                                            "Select"
                                        } else if done {
                                            "Reopen"
                                        } else {
                                            "Complete"
                                        },
                                        item.task
                                    ))
                                    .checked(if merging { selected } else { done })
                                    .disabled(self.pending || (busy && !merging))
                                    .on_change(cx.listener(move |view, checked, _, cx| {
                                        if let Mode::Merge(ids) = &mut view.mode {
                                            if *checked {
                                                ids.push(id);
                                            } else {
                                                ids.retain(|selected| *selected != id);
                                            }
                                            cx.notify();
                                        } else {
                                            view.mutate(
                                                Mutation::Patch(
                                                    id,
                                                    TodoPatch {
                                                        done: Some(*checked),
                                                        ..Default::default()
                                                    },
                                                ),
                                                if *checked {
                                                    "Action item completed."
                                                } else {
                                                    "Action item reopened."
                                                },
                                                cx,
                                            );
                                        }
                                    })),
                            ),
                    )
                    .child(details),
            )
            .when(editors, |row| row.child(self.editor(cx)))
    }

    fn source(&self, item: &Todo, wide: bool, cx: &Context<Self>) -> Div {
        let title = item
            .meeting_title
            .as_str()
            .filter(|title| !title.trim().is_empty());
        let meeting_date = item
            .meeting_started_at
            .as_deref()
            .and_then(parse_utc)
            .or_else(|| parse_utc(&item.created_at))
            .map(|date| date.with_timezone(&Local));
        let date = meeting_date.map_or_else(String::new, |date| {
            date.format(if date.year() == Local::now().year() {
                "%b %-d"
            } else {
                "%b %-d, %Y"
            })
            .to_string()
        });
        let wrapper = theme::META
            .style(div())
            .min_w_0()
            .text_color(rgb(theme::MUTED))
            .when(wide, |source| source.w(px(215.)).flex_shrink_0());
        let Some(id) = item.meeting_id else {
            return wrapper.child(date);
        };
        let title = title.unwrap_or("Untitled meeting");
        wrapper.child(
            button("source-meeting", format!("Open meeting: {title}"))
                .w_full()
                .h(px(30.))
                .flex()
                .items_center()
                .gap(px(theme::SPACE_1))
                .rounded(px(theme::CONTROL))
                .child(icon("meetings", 14., theme::MUTED))
                .child(div().truncate().child(title.to_owned()))
                .when(!date.is_empty(), |source| {
                    source.child(div().flex_shrink_0().child(format!("· {date}")))
                })
                .on_click(cx.listener(move |_, _, _, cx| cx.emit(Navigate(Screen::Meeting(id))))),
        )
    }

    fn editor(&self, cx: &Context<Self>) -> Div {
        let editor = div()
            .pl(px(theme::SPACE_8))
            .pb(px(theme::SPACE_1))
            .flex()
            .flex_col()
            .gap(px(theme::SPACE_2));
        let cancel = Button::new("cancel-row-edit")
            .label("Cancel")
            .small()
            .outline()
            .disabled(self.pending)
            .on_click(cx.listener(|view, _, _, cx| view.browse(cx)));
        match &self.mode {
            Mode::Edit { input, .. } => editor.child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(theme::SPACE_2))
                    .child(
                        div().flex_1().min_w(px(140.)).child(
                            Input::new(input)
                                .small()
                                .aria_label("Action item text")
                                .disabled(self.pending),
                        ),
                    )
                    .child(
                        Button::new("save-text")
                            .label("Save")
                            .small()
                            .primary()
                            .disabled(self.pending)
                            .on_click(cx.listener(|view, _, _, cx| view.save_edit(cx))),
                    )
                    .child(cancel),
            ),
            Mode::Assign {
                id,
                options,
                checked,
            } => editor
                .child(theme::TITLE.style(div()).child("Assign to"))
                .child(
                    theme::META
                        .style(div())
                        .text_color(rgb(theme::MUTED))
                        .child(if options.is_empty() {
                            "Nobody has attended a meeting yet."
                        } else {
                            "Clear all selections to leave this item unassigned."
                        }),
                )
                .child(
                    div()
                        .id("assignee-options")
                        .max_h(px(224.))
                        .overflow_y_scroll()
                        .flex()
                        .flex_wrap()
                        .gap(px(theme::SPACE_2))
                        .children(options.iter().zip(checked).enumerate().map(
                            |(index, (person, checked))| {
                                Checkbox::new(("assignee-option", index))
                                    .label(assignee_name(person).to_owned())
                                    .debug_selector(|| format!("assign-{id}-{index}"))
                                    .checked(*checked)
                                    .disabled(self.pending)
                                    .on_change(cx.listener(move |view, value, _, cx| {
                                        if let Mode::Assign { checked, .. } = &mut view.mode {
                                            checked[index] = *value;
                                            cx.notify();
                                        }
                                    }))
                            },
                        )),
                )
                .child(
                    div()
                        .flex()
                        .gap(px(theme::SPACE_2))
                        .child(
                            Button::new("save-assignees")
                                .label("Save assignees")
                                .small()
                                .primary()
                                .debug_selector(|| "Save assignees".to_owned())
                                .disabled(self.pending)
                                .on_click(cx.listener(|view, _, _, cx| view.save_assignees(cx))),
                        )
                        .child(cancel),
                ),
            _ => editor,
        }
    }
}

fn assignee(person: &TodoAssignee) -> Div {
    let name = assignee_name(person);
    div()
        .flex()
        .items_center()
        .gap(px(theme::SPACE_1))
        .min_w_0()
        .child(dot(person_color(name), 7.))
        .child(div().truncate().child(name.to_owned()))
}

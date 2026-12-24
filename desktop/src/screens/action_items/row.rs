use chrono::{Datelike, Local};
use gpui::{
    Context, Div, FontWeight, InteractiveElement, IntoElement, Role, div, prelude::*, px, rgb,
};
use gpui_component::{Disableable, checkbox::Checkbox, input::Input};
use store::{Todo, TodoAssignee};
use web_api::ops::{assignee_name, parse_utc};

use crate::{actions::Id, icons::icon, meeting_rows::person_color, screens::live::dot, theme, ui};

use super::{ActionItems, Mode, Navigate, Screen};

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
            .text_color(rgb(theme::active().secondary))
            .min_w_0()
            .when(item.assignees.is_empty(), |group| {
                group.child(
                    div()
                        .text_color(rgb(theme::active().muted))
                        .child("Unassigned"),
                )
            })
            .children(item.assignees.iter().map(assignee));
        let task = div()
            .flex_1()
            .min_w_0()
            .font_weight(if done {
                FontWeight::NORMAL
            } else {
                FontWeight::MEDIUM
            })
            .when(done, |task| {
                task.line_through().text_color(rgb(theme::active().muted))
            })
            .child(item.task.clone());
        let source = self.source(item, wide, cx);
        let details = div()
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .gap(px(theme::SPACE_3));
        let details = if wide {
            details
                .child(task)
                .child(
                    assignees
                        .w(px(theme::ACTION_ASSIGNEE_WIDTH))
                        .flex_shrink_0(),
                )
                .child(source)
        } else {
            details.child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(task)
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap_x(px(theme::SPACE_2))
                            .child(assignees)
                            .child(source),
                    ),
            )
        };
        let line = div()
            .id(("action-item-main", id as u64))
            .flex()
            .items_center()
            .gap(px(theme::SPACE_3))
            .min_h(px(theme::NAV_HEIGHT))
            .px(px(theme::SPACE_3))
            .py(px(theme::SPACE_2))
            .border_1()
            .border_color(gpui::transparent_black())
            .rounded(px(theme::CONTROL))
            .child(details);
        let line = if merging {
            line.child(
                ui::checkbox(
                    "item-checkbox",
                    format!("Select: {}", item.task),
                    selected,
                    self.pending,
                    None,
                    cx.listener(move |view, _, _, cx| {
                        if let Mode::Merge(ids) = &mut view.mode {
                            if selected {
                                ids.retain(|selected| *selected != id);
                            } else {
                                ids.push(id);
                            }
                            cx.notify();
                        }
                    }),
                )
                .debug_selector(|| format!("check-{id}")),
            )
            .into_any_element()
        } else {
            let view = cx.weak_entity();
            let mut actions = [
                Id::ToggleItem,
                Id::EditItem,
                Id::ReassignItem,
                Id::DeleteItem,
            ]
            .map(|id| ui::RowAction {
                disabled: busy,
                label: if id == Id::ToggleItem {
                    if done { "Reopen" } else { "Complete" }
                } else {
                    crate::actions::entry(id).label
                },
                ..ui::RowAction::new(id)
            })
            .to_vec();
            if item.meeting_id.is_some() {
                actions.insert(
                    0,
                    ui::RowAction {
                        disabled: busy,
                        ..ui::RowAction::new(Id::OpenMeeting)
                    },
                );
            }
            ui::row_actions(
                line,
                (id, item.task.clone().into()),
                self.selected == Some(id),
                actions,
                &self.selection_focus,
                ui::StripPlacement::Item { wide },
                move |action, window, cx| {
                    let _ = view.update(cx, |view, cx| view.row_action(id, action, window, cx));
                },
            )
            .into_any_element()
        };
        div()
            .id(("action-item", id as u64))
            .role(Role::ListItem)
            .debug_selector(|| item.task.clone())
            .flex()
            .flex_col()
            .gap(px(theme::SPACE_2))
            .when(!first, |row| {
                row.border_t_1().border_color(rgb(theme::active().rule))
            })
            .when(selected, |row| row.bg(rgb(theme::active().selected)))
            .child(self.reveal.track(id, div().child(line)))
            .when(editors, |row| {
                row.child(
                    div()
                        .px(px(theme::SPACE_3))
                        .pb(px(theme::SPACE_2))
                        .child(self.editor(cx)),
                )
            })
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
            .text_color(rgb(theme::active().muted))
            .when(wide, |source| {
                source.w(px(theme::ACTION_SOURCE_WIDTH)).flex_shrink_0()
            });
        let Some(id) = item.meeting_id else {
            return wrapper.child(date);
        };
        let title = title.unwrap_or("Untitled meeting");
        wrapper.child(
            ui::control("source-meeting", format!("Open meeting: {title}"))
                .w_full()
                .h(px(30.))
                .flex()
                .items_center()
                .gap(px(theme::SPACE_1))
                .rounded(px(theme::CONTROL))
                .child(icon("meetings", 14., theme::active().muted))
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
        let cancel = ui::button("cancel-row-edit", ui::Variant::Default)
            .label("Cancel")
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
                            theme::BODY
                                .style(Input::new(input))
                                .py_0()
                                .bg(rgb(theme::active().rail))
                                .aria_label("Action item text")
                                .disabled(self.pending),
                        ),
                    )
                    .child(
                        ui::button("save-text", ui::Variant::Primary)
                            .label("Save")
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
                        .text_color(rgb(theme::active().muted))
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
                            ui::button("save-assignees", ui::Variant::Primary)
                                .label("Save assignees")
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

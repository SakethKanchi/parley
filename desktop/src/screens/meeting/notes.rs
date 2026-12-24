use gpui::{
    Context, Div, FontWeight, Pixels, Role, SharedString, div, prelude::*, px, relative, rgb,
};
use gpui_component::{Disableable, input::Input};
use store::Todo;
use web_api::ops::{duration, offset};

use crate::{meeting_rows::person_color, screens::meetings::row::avatar, theme, ui};

use super::{
    Meeting,
    model::{Detail, Timeline, bar_extent},
    secondary,
};

const SUGGESTIONS: [&str; 3] = [
    "What was decided?",
    "Who owns what?",
    "Summarize in 3 bullets",
];

impl Meeting {
    pub(super) fn notes(
        &self,
        detail: &Detail,
        width: Pixels,
        side_by_side: bool,
        cx: &Context<Self>,
    ) -> Div {
        let wide = width >= px(theme::NOTES_COLUMNS_MIN);
        let mut layout = div().flex().flex_col().gap(px(theme::SPACE_6));
        if !detail.timeline.lanes.is_empty() {
            layout = layout.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(theme::SPACE_2))
                    .child(timeline(&detail.timeline, wide))
                    .children(
                        detail
                            .also_present(|name| {
                                detail.timeline.lanes.iter().any(|lane| &lane.name == name)
                            })
                            .map(ui::meta),
                    ),
            );
        }
        let notes = &detail.notes;
        let mut reader = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .w_full()
            .max_w(px(theme::MEETING_NOTE_WIDTH))
            .gap(px(theme::SPACE_6));
        if notes.is_empty() {
            reader = reader.child(
                ui::empty_state(
                    "icons/book-open.svg",
                    "Notes",
                    if detail.status.pending() {
                        "Notes appear when processing finishes."
                    } else {
                        "No notes are available for this meeting."
                    },
                    (!side_by_side && !detail.lines.is_empty()).then(|| {
                        ui::button("read-transcript", ui::Variant::Default)
                            .label("Read the transcript")
                            .debug_selector(|| "read-transcript".into())
                            .on_click(cx.listener(|view, _, _, cx| view.show_transcript(cx)))
                            .into_any_element()
                    }),
                )
                .p(px(theme::SPACE_4)),
            );
        }
        if !notes.summary.is_empty() {
            reader = reader.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(theme::SPACE_2))
                    .child(ui::section("Summary"))
                    .child(theme::READING.style(div()).child(notes.summary.clone())),
            );
        }
        if !notes.topics.is_empty() {
            reader = reader.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(theme::SPACE_2))
                    .child(ui::section("Topics"))
                    .children(notes.topics.iter().enumerate().map(|(topic_index, topic)| {
                        div()
                            .id(("topic", topic_index))
                            .flex()
                            .flex_col()
                            .gap(px(theme::SPACE_1))
                            .pb(px(theme::SPACE_2))
                            .child(
                                theme::LEAD
                                    .style(
                                        div().id("topic-title").role(Role::Heading).aria_level(3),
                                    )
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(topic.title.clone()),
                            )
                            .children(topic.points.iter().enumerate().map(
                                |(point_index, point)| {
                                    let jump = point.jump.and_then(|(index, related)| {
                                        Some((index, related, detail.lines.get(index)?.time?))
                                    });
                                    bullet(point.text.clone(), theme::active().secondary).when_some(
                                        jump,
                                        |row, (index, related, time)| {
                                            let offset = offset(time);
                                            let label = if related {
                                                format!("Related transcript at {offset}")
                                            } else {
                                                format!("Transcript at {offset}")
                                            };
                                            row.child(
                                                theme::META
                                                    .style(
                                                        ui::control(
                                                            ("topic-time", point_index),
                                                            label,
                                                        )
                                                        .role(Role::Link),
                                                    )
                                                    .flex_shrink_0()
                                                    .h(px(24.))
                                                    .rounded(px(theme::CONTROL))
                                                    .px(px(theme::SPACE_1))
                                                    .flex()
                                                    .items_center()
                                                    .text_color(rgb(theme::active().amber))
                                                    .underline()
                                                    .debug_selector(|| {
                                                        "topic-transcript-jump".into()
                                                    })
                                                    .child(if related {
                                                        format!("≈{offset}")
                                                    } else {
                                                        offset
                                                    })
                                                    .on_click(cx.listener(
                                                        move |view, _, window, cx| {
                                                            view.jump(index, window, cx)
                                                        },
                                                    )),
                                            )
                                        },
                                    )
                                },
                            ))
                    })),
            );
        }
        if !notes.decisions.is_empty() {
            reader = reader.child(lines("Decisions", &notes.decisions, theme::active().paper));
        }
        if !notes.questions.is_empty() {
            reader = reader.child(lines(
                "Open questions",
                &notes.questions,
                theme::active().secondary,
            ));
        }
        let rail = div()
            .flex()
            .flex_col()
            .gap(px(theme::SPACE_6))
            .min_w_0()
            .when(!wide, |rail| rail.w_full())
            .when(wide, |rail| {
                rail.w(relative(theme::MEETING_RAIL_SHARE))
                    .min_w(px(theme::MEETING_RAIL_MIN))
                    .max_w(px(theme::MEETING_RAIL_MAX))
                    .flex_shrink_0()
            })
            .children((!detail.todos.is_empty()).then(|| self.action_items(&detail.todos, cx)))
            .children(self.ask_panel(cx));
        layout.child(
            div()
                .flex()
                .items_start()
                .gap(px(theme::MEETING_COLUMN_GAP))
                .when(!wide, |columns| columns.flex_col())
                .child(div().flex_1().min_w_0().w_full().child(reader))
                .when(
                    !detail.todos.is_empty() || self.input.is_some(),
                    |columns| columns.child(rail),
                ),
        )
    }

    fn action_items(&self, todos: &[Todo], cx: &Context<Self>) -> Div {
        let open = todos.iter().filter(|todo| todo.done == 0).count();
        div()
            .min_w_0()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(theme::SPACE_2))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(ui::section("Action items"))
                    .child(
                        theme::META
                            .style(div())
                            .text_color(rgb(theme::active().muted))
                            .child(format!("{open} open")),
                    ),
            )
            .child(
                theme::panel()
                    .overflow_hidden()
                    .children(todos.iter().enumerate().map(|(index, todo)| {
                        let id = todo.id;
                        let done = todo.done != 0;
                        let pending = self.pending_todos.contains(&id);
                        let names = todo
                            .assignees
                            .iter()
                            .filter_map(|assignee| assignee.name.as_deref())
                            .collect::<Vec<_>>();
                        let owner = if names.is_empty() {
                            todo.assignee.as_deref().unwrap_or("Unassigned").to_owned()
                        } else {
                            names.join(", ")
                        };
                        let label = format!("{}; {owner}", todo.task);
                        let content = div()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(theme::SPACE_1))
                            .child(
                                theme::BODY
                                    .style(div())
                                    .when(done, |task| {
                                        task.line_through()
                                            .text_color(rgb(theme::active().secondary))
                                    })
                                    .child(todo.task.clone()),
                            )
                            .child(
                                theme::META
                                    .style(div())
                                    .text_color(rgb(theme::active().muted))
                                    .child(if pending {
                                        format!("{owner} · Saving…")
                                    } else {
                                        owner
                                    }),
                            )
                            .into_any_element();
                        ui::checkbox(
                            ("meeting-action-item", id as u64),
                            label,
                            done,
                            pending,
                            Some(content),
                            cx.listener(move |view, _, _, cx| view.toggle(id, !done, cx)),
                        )
                        .w_full()
                        .min_w_0()
                        .px(px(theme::SPACE_3))
                        .py(px(theme::SPACE_2))
                        .when(index > 0, |row| {
                            row.border_t_1().border_color(rgb(theme::active().rule))
                        })
                        .debug_selector(|| format!("meeting-todo-{id}"))
                    })),
            )
    }

    fn ask_panel(&self, cx: &Context<Self>) -> Option<Div> {
        let (input, _) = self.input.as_ref()?;
        Some(
            div()
                .w_full()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(theme::SPACE_2))
                .border_t_1()
                .border_color(rgb(theme::active().rule))
                .pt(px(theme::SPACE_4))
                .child(ui::section("Ask"))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(theme::SPACE_2))
                        .child(
                            div().min_w_0().flex_1().child(
                                theme::BODY
                                    .style(Input::new(input))
                                    .py_0()
                                    .bg(rgb(theme::active().rail))
                                    .aria_label("Ask about this meeting")
                                    .disabled(self.ask.pending),
                            ),
                        )
                        .child(
                            ui::button("ask-submit", ui::Variant::Primary)
                                .label("Ask")
                                .loading(self.ask.pending)
                                .on_click(cx.listener(|view, _, _, cx| {
                                    if let Some((input, _)) = &view.input {
                                        view.ask_question(
                                            input.read(cx).value().trim().to_owned(),
                                            cx,
                                        );
                                    }
                                })),
                        ),
                )
                .child(div().flex().flex_wrap().gap(px(theme::SPACE_1)).children(
                    SUGGESTIONS.into_iter().enumerate().map(|(index, prompt)| {
                        ui::button(("ask-suggestion", index), ui::Variant::Default)
                            .label(prompt)
                            .disabled(self.ask.pending)
                            .on_click(cx.listener(move |view, _, window, cx| {
                                if let Some((input, _)) = &view.input {
                                    input.update(cx, |input, cx| {
                                        input.set_value(prompt, window, cx)
                                    });
                                }
                                view.ask_question(prompt.to_owned(), cx);
                            }))
                    }),
                ))
                .when(self.ask.pending, |panel| panel.child(secondary("Asking…")))
                .children(self.ask.answer.as_ref().map(|answer| {
                    match answer {
                        Ok(text) => div()
                            .id("meeting-answer")
                            .role(Role::Status)
                            .flex()
                            .flex_col()
                            .gap(px(theme::SPACE_2))
                            .child(ui::section("Answer"))
                            .child(theme::READING.style(div()).child(text.clone()))
                            .into_any_element(),
                        Err(error) => ui::callout("ask-error", error.clone(), ui::Severity::Error)
                            .into_any_element(),
                    }
                })),
        )
    }
}

fn bullet(text: SharedString, color: u32) -> Div {
    div()
        .flex()
        .items_start()
        .gap(px(theme::SPACE_2))
        .child(
            div()
                .size(px(4.))
                .mt(px(10.))
                .flex_shrink_0()
                .rounded_full()
                .bg(rgb(theme::active().control_edge)),
        )
        .child(
            theme::LEAD
                .style(div())
                .min_w_0()
                .text_color(rgb(color))
                .child(text),
        )
}

fn lines(heading: &'static str, entries: &[SharedString], color: u32) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(theme::SPACE_2))
        .child(ui::section(heading))
        .children(entries.iter().map(|text| bullet(text.clone(), color)))
}

fn timeline(timeline: &Timeline, wide: bool) -> Div {
    let head_width = if wide {
        theme::STEM_LABEL_WIDTH
    } else {
        theme::COMPACT_STEM_LABEL_WIDTH
    };
    let ticks = if wide { 4 } else { 2 };
    theme::panel()
        .p(px(theme::SPACE_4))
        .flex()
        .flex_col()
        .gap(px(theme::SPACE_2))
        .child(
            div()
                .flex()
                .items_end()
                .gap(px(theme::SPACE_4))
                .child(
                    theme::COLUMN_HEAD
                        .style(div())
                        .w(px(head_width))
                        .flex_shrink_0()
                        .text_color(rgb(theme::active().muted))
                        .child("Speaker"),
                )
                .child(
                    theme::META
                        .style(div())
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .justify_between()
                        .border_b_1()
                        .border_color(rgb(theme::active().rule))
                        .pb(px(theme::SPACE_1))
                        .text_color(rgb(theme::active().muted))
                        .children((0..=ticks).map(|tick| offset(timeline.span * tick / ticks))),
                ),
        )
        .children(timeline.lanes.iter().map(|lane| {
            let color = person_color(&lane.name);
            div()
                .flex()
                .items_center()
                .gap(px(theme::SPACE_4))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(theme::SPACE_2))
                        .w(px(head_width))
                        .flex_shrink_0()
                        .child(avatar(&lane.name, 20.))
                        .child(
                            theme::SPEAKER
                                .style(div())
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .child(lane.name.clone()),
                        )
                        .child(
                            theme::META
                                .style(div())
                                .flex_shrink_0()
                                .text_color(rgb(theme::active().muted))
                                .child(format!("{} · {}%", duration(lane.time), lane.share)),
                        ),
                )
                .child(
                    div()
                        .relative()
                        .flex_1()
                        .min_w_0()
                        .h(px(18.))
                        .overflow_hidden()
                        .rounded(px(theme::MARK))
                        .bg(rgb(theme::active().rail))
                        .children(lane.blocks.iter().map(|&(start, end)| {
                            let (left, width) = bar_extent(start, end, timeline.span);
                            div()
                                .absolute()
                                .left(relative(left))
                                .w(relative(width))
                                .min_w(px(2.))
                                .h_full()
                                .rounded(px(theme::MARK))
                                .bg(rgb(color).opacity(0.9))
                        })),
                )
        }))
}

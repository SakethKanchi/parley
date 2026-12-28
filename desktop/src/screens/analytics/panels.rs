use gpui::{Div, Role, div, prelude::*, px, relative, rgb};
use web_api::ops::{percent, talk_duration};

use gpui_component::Icon;

use crate::{meeting_rows::person_color, theme, ui};

use super::super::live::dot;
use super::{
    Analytics,
    model::{Person, Report},
};

pub(super) fn summary(report: &Report) -> Div {
    let stats = &report.stats;
    let rate = if report.active_days == 0 {
        "0".into()
    } else {
        format!(
            "{:.1}",
            report.dated_meetings as f64 / report.active_days as f64
        )
    };
    let items = [
        (
            "Meetings",
            stats.total_meetings.to_string(),
            Some(counted(
                report.active_days as i64,
                "active day",
                "active days",
            )),
        ),
        (
            "Talk time",
            talk_duration(report.total_ms),
            Some(counted(stats.total_utterances, "utterance", "utterances")),
        ),
        ("Meetings per active day", rate, None),
        (
            "Action items",
            stats.todos.total.to_string(),
            Some(format!(
                "{} open · {}% done",
                stats.todos.open,
                percent(stats.todos.done, stats.todos.total).min(100)
            )),
        ),
    ];
    theme::panel()
        .flex()
        .overflow_hidden()
        .children(
            items
                .into_iter()
                .enumerate()
                .map(|(index, (label, value, detail))| {
                    div()
                        .flex_1()
                        .min_w_0()
                        .p(px(theme::SPACE_4))
                        .border_color(rgb(theme::active().rule))
                        .when(index > 0, |tile| tile.border_l_1())
                        .child(theme::HEADLINE.style(div()).child(value))
                        .child(
                            div()
                                .text_color(rgb(theme::active().secondary))
                                .child(label),
                        )
                        .when_some(detail, |tile, detail| tile.child(ui::meta(detail)))
                }),
        )
}

pub(super) fn timeline(
    report: &Report,
    wide: bool,
    expanded: bool,
    cx: &gpui::Context<Analytics>,
) -> Div {
    let height = px(if wide {
        theme::ANALYTICS_CHART_HEIGHT
    } else {
        theme::COMPACT_ANALYTICS_CHART_HEIGHT
    });
    let counts_label = if expanded {
        "Hide daily meeting counts"
    } else {
        "View daily meeting counts"
    };
    let max = report.days.iter().map(|day| day.count).max().unwrap_or(0);
    let bars = div()
        .flex()
        .items_end()
        .gap(px(theme::SPACE_1))
        .h(height)
        .border_t_1()
        .border_b_1()
        .border_color(rgb(theme::active().rule))
        .children(report.days.iter().map(|day| {
            let bar = div().min_w_0().flex_1().rounded_t(px(theme::MARK));
            if day.count == 0 {
                bar.h(px(2.)).bg(rgb(theme::active().rule))
            } else {
                bar.h(relative(day.count as f32 / max as f32))
                    .bg(rgb(theme::active().secondary))
            }
        }));

    let labels = div()
        .flex()
        .justify_between()
        .gap(px(theme::SPACE_1))
        .children(
            [0, 6, 12, 18, 24, 29]
                .into_iter()
                .map(|index| ui::meta(report.days[index].date.format("%b %-d").to_string())),
        );
    div()
        .flex()
        .flex_col()
        .gap(px(theme::SPACE_3))
        .child(
            div()
                .flex()
                .items_baseline()
                .gap(px(theme::SPACE_3))
                .child(ui::section("Meetings per day"))
                .child(ui::meta("Last 30 days")),
        )
        .when(max == 0, |content| {
            content.child(ui::meta(if report.stats.total_meetings == 0 {
                "No meetings yet."
            } else {
                "No meetings in the last 30 days."
            }))
        })
        .child(
            theme::panel()
                .flex()
                .flex_col()
                .gap(px(theme::SPACE_2))
                .p(px(theme::SPACE_4))
                .child(
                    div()
                        .flex()
                        .gap(px(theme::SPACE_3))
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .justify_between()
                                .h(height)
                                .text_right()
                                .child(ui::meta(max.max(1).to_string()))
                                .child(ui::meta("0")),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap(px(theme::SPACE_2))
                                .child(bars)
                                .child(labels),
                        ),
                )
                .child(
                    ui::button("daily-meeting-counts", ui::Variant::Quiet)
                        .aria_expanded(expanded)
                        .self_start()
                        .icon(Icon::empty().path(if expanded {
                            "icons/chevron-down.svg"
                        } else {
                            "icons/chevron-right.svg"
                        }))
                        .label(counts_label)
                        .on_click(cx.listener(|view, _, _, cx| {
                            view.daily_counts = !view.daily_counts;
                            cx.notify();
                        })),
                )
                .when(expanded, |panel| panel.child(daily_counts(report, max > 0))),
        )
}

fn daily_counts(report: &Report, has_meetings: bool) -> Div {
    div()
        .pl(px(theme::SPACE_2))
        .when(has_meetings, |counts| {
            counts.child(ui::meta("Days not listed had no meetings."))
        })
        .child(
            div()
                .id("meeting-count-list")
                .role(Role::List)
                .aria_label("Days with meetings")
                .flex()
                .flex_wrap()
                .gap_x(px(theme::SPACE_6))
                .gap_y(px(theme::SPACE_1))
                .text_color(rgb(theme::active().secondary))
                .when(!has_meetings, |list| {
                    list.child(
                        div()
                            .id("no-counts")
                            .role(Role::ListItem)
                            .child("No meetings in this period."),
                    )
                })
                .children(
                    report
                        .days
                        .iter()
                        .enumerate()
                        .filter(|(_, day)| day.count > 0)
                        .map(|(index, day)| {
                            div()
                                .id(("meeting-count", index))
                                .role(Role::ListItem)
                                .child(format!(
                                    "{} · {}",
                                    day.date.format("%b %-d, %Y"),
                                    counted(day.count, "meeting", "meetings")
                                ))
                        }),
                ),
        )
}

pub(super) fn people(report: &Report, wide: bool) -> Div {
    let content = div().flex().flex_col().gap(px(theme::SPACE_3)).child(
        div()
            .flex()
            .items_baseline()
            .gap(px(theme::SPACE_3))
            .child(ui::section("People"))
            .child(ui::meta(counted(
                report.people.len() as i64,
                "person",
                "people",
            ))),
    );
    if report.people.is_empty() {
        return content.child(ui::empty_state(
            "icons/users.svg",
            "No participation data yet",
            "People appear here after they attend meetings or receive action items.",
            None,
        ));
    }
    content.child(
        theme::panel()
            .id("people-table")
            .role(Role::Table)
            .aria_label("People")
            .child(
                theme::COLUMN_HEAD
                    .style(table_row(0))
                    .text_color(rgb(theme::active().muted))
                    .children(
                        [
                            "Person",
                            "Talk time",
                            "Words",
                            "Meetings",
                            "Action items done",
                        ]
                        .into_iter()
                        .enumerate()
                        .map(|(index, label)| {
                            cell(index, wide).role(Role::ColumnHeader).child(label)
                        }),
                    ),
            )
            .children(report.people.iter().enumerate().map(|(index, person)| {
                let share = percent(person.ms, report.total_ms).min(100);
                table_row(index + 1)
                    .border_t_1()
                    .border_color(rgb(theme::active().rule))
                    .child(
                        cell(0, wide)
                            .role(Role::RowHeader)
                            .child(person_mark(person)),
                    )
                    .child(
                        cell(1, wide)
                            .role(Role::Cell)
                            .flex()
                            .items_center()
                            .gap(px(theme::SPACE_2))
                            .child(
                                ui::meta(format!("{} · {share}%", talk_duration(person.ms)))
                                    .flex_shrink_0(),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .h(px(theme::TALK_SHARE_HEIGHT))
                                    .rounded(px(theme::MARK))
                                    .bg(rgb(theme::active().rail))
                                    .child(
                                        div()
                                            .h_full()
                                            .w(relative(share as f32 / 100.))
                                            .rounded(px(theme::MARK))
                                            .bg(rgb(person_color(&person.name))),
                                    ),
                            ),
                    )
                    .child(
                        cell(2, wide)
                            .role(Role::Cell)
                            .child(person.words.to_string()),
                    )
                    .child(
                        cell(3, wide)
                            .role(Role::Cell)
                            .child(person.meetings.to_string()),
                    )
                    .child(
                        cell(4, wide)
                            .role(Role::Cell)
                            .child(format!("{} / {}", person.actions_done, person.actions)),
                    )
            })),
    )
}

fn table_row(index: usize) -> gpui::Stateful<Div> {
    div()
        .id(("person-row", index))
        .role(Role::Row)
        .flex()
        .items_center()
        .gap(px(theme::SPACE_3))
        .px(px(theme::SPACE_4))
        .py(px(theme::SPACE_2))
}

fn cell(index: usize, wide: bool) -> gpui::Stateful<Div> {
    let cell = div().id(("person-cell", index)).min_w_0();
    match index {
        0 => cell.w(relative(0.24)).flex_none(),
        1 => cell.flex_1(),
        _ => cell
            .w(px(theme::analytics_column_width(index, wide)))
            .flex_none()
            .text_right(),
    }
}

fn person_mark(person: &Person) -> Div {
    theme::SPEAKER
        .style(div())
        .flex()
        .items_center()
        .gap(px(theme::SPACE_2))
        .min_w_0()
        .child(dot(person_color(&person.name), 8.))
        .child(div().min_w_0().child(person.name.clone()))
}

fn counted(count: i64, singular: &str, plural: &str) -> String {
    format!("{count} {}", if count == 1 { singular } else { plural })
}

use gpui::{Div, Role, div, prelude::*, px, relative, rgb};

use crate::{icons::icon, screens::button, theme};

use super::super::live::{dot, person_color};
use super::{
    Analytics,
    model::{Person, Report},
};

pub(super) fn summary(report: &Report, wide: bool) -> Div {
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
            duration(report.total_ms),
            Some(counted(stats.total_utterances, "utterance", "utterances")),
        ),
        ("Meetings per active day", rate, None),
        (
            "Action items",
            stats.todos.total.to_string(),
            Some(format!(
                "{} open · {}% done",
                stats.todos.open,
                percent(stats.todos.done, stats.todos.total)
            )),
        ),
    ];
    let mut items = items.into_iter();
    let mut panel = theme::panel().flex().flex_col().overflow_hidden();
    let columns = if wide { 4 } else { 2 };
    for row in 0..4 / columns {
        panel = panel.child(
            div()
                .flex()
                .border_color(rgb(theme::RULE))
                .when(row > 0, |row| row.border_t_1())
                .children(items.by_ref().take(columns).enumerate().map(
                    |(index, (label, value, detail))| {
                        div()
                            .flex_1()
                            .min_w_0()
                            .p(px(theme::SPACE_4))
                            .border_color(rgb(theme::RULE))
                            .when(index > 0, |tile| tile.border_l_1())
                            .child(theme::HEADLINE.style(div()).child(value))
                            .child(div().text_color(rgb(theme::SECONDARY)).child(label))
                            .when_some(detail, |tile, detail| tile.child(meta(detail)))
                    },
                )),
        );
    }
    panel
}

pub(super) fn timeline(report: &Report, expanded: bool, cx: &gpui::Context<Analytics>) -> Div {
    let height = px(108.);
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
        .border_color(rgb(theme::RULE))
        .children(report.days.iter().map(|day| {
            let bar = div().min_w_0().flex_1().rounded_t(px(theme::MARK));
            if day.count == 0 {
                bar.h(px(2.)).bg(rgb(theme::RULE))
            } else {
                bar.h(relative(day.count as f32 / max as f32))
                    .bg(rgb(theme::SECONDARY))
            }
        }));

    let labels = div()
        .flex()
        .justify_between()
        .gap(px(theme::SPACE_1))
        .children(
            [0, 6, 12, 18, 24, 29]
                .into_iter()
                .map(|index| meta(report.days[index].date.format("%b %-d").to_string())),
        );
    div()
        .flex()
        .flex_col()
        .gap(px(theme::SPACE_3))
        .child(section(
            "meetings-per-day",
            "Meetings per day",
            Some("Last 30 days".into()),
        ))
        .when(max == 0, |content| {
            content.child(meta(if report.stats.total_meetings == 0 {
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
                                .child(meta(max.max(1).to_string()))
                                .child(meta("0")),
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
                    button("daily-meeting-counts", counts_label)
                        .aria_expanded(expanded)
                        .self_start()
                        .flex()
                        .items_center()
                        .gap(px(theme::SPACE_2))
                        .rounded(px(theme::CONTROL))
                        .px(px(theme::SPACE_2))
                        .py(px(theme::SPACE_1))
                        .text_color(rgb(theme::SECONDARY))
                        .child(icon("chevron", 14., theme::MUTED))
                        .child(counts_label)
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
            counts.child(meta("Days not listed had no meetings."))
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
                .text_color(rgb(theme::SECONDARY))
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

pub(super) fn talk_time(report: &Report, wide: bool) -> Div {
    let people = report
        .people
        .iter()
        .take_while(|person| person.ms > 0)
        .take(8);
    div()
        .flex()
        .flex_col()
        .gap(px(theme::SPACE_3))
        .child(section("talk-time", "Talk time by person", None))
        .when_else(
            people.clone().next().is_some(),
            |content| {
                content.child(
                    theme::panel()
                        .id("talk-time-list")
                        .role(Role::List)
                        .aria_label("Talk time by person")
                        .flex()
                        .flex_col()
                        .gap(px(theme::SPACE_2))
                        .p(px(theme::SPACE_4))
                        .children(people.enumerate().map(|(index, person)| {
                            let share = percent(person.ms, report.total_ms);
                            let label = format!(
                                "{} · {share}% · {}",
                                duration(person.ms),
                                counted(person.words, "word", "words")
                            );
                            let color = person_color(&person.name);
                            div()
                                .id(("talk-time-person", index))
                                .role(Role::ListItem)
                                .flex()
                                .gap(px(if wide { theme::SPACE_4 } else { theme::SPACE_1 }))
                                .when_else(wide, |row| row.items_center(), |row| row.flex_col())
                                .child(person_mark(person, wide))
                                .child(
                                    div()
                                        .flex_1()
                                        .h(px(16.))
                                        .overflow_hidden()
                                        .rounded(px(theme::MARK))
                                        .bg(rgb(theme::RAIL))
                                        .child(
                                            div()
                                                .h_full()
                                                .w(relative(share as f32 / 100.))
                                                .rounded(px(theme::MARK))
                                                .bg(rgb(color)),
                                        ),
                                )
                                .child(
                                    meta(label).when(wide, |label| label.w(px(132.)).text_right()),
                                )
                        })),
                )
            },
            |content| content.child(meta("No speaker data yet.")),
        )
}

pub(super) fn participation(report: &Report) -> Div {
    let count = report.people.len();
    div()
        .flex()
        .flex_col()
        .gap(px(theme::SPACE_3))
        .child(section(
            "participation",
            "Participation",
            Some(counted(count as i64, "person", "people")),
        ))
        .when_else(
            count == 0,
            |content| content.child(meta("No participation data yet.")),
            |content| {
                content.child(
                    theme::panel()
                        .id("participation-table")
                        .role(Role::Table)
                        .aria_label("Participation")
                        .child(
                            theme::COLUMN_HEAD.style(table_row(0)).children(
                                ["Person", "Meetings attended", "Talk time", "Words spoken"]
                                    .into_iter()
                                    .enumerate()
                                    .map(|(index, label)| {
                                        cell(index).role(Role::ColumnHeader).child(label)
                                    }),
                            ),
                        )
                        .children(report.people.iter().enumerate().map(|(index, person)| {
                            table_row(index + 1)
                                .border_t_1()
                                .border_color(rgb(theme::RULE))
                                .child(
                                    cell(0)
                                        .role(Role::RowHeader)
                                        .child(person_mark(person, false)),
                                )
                                .child(cell(1).role(Role::Cell).child(person.meetings.to_string()))
                                .child(cell(2).role(Role::Cell).child(duration(person.ms)))
                                .child(cell(3).role(Role::Cell).child(person.words.to_string()))
                        })),
                )
            },
        )
}

fn table_row(index: usize) -> gpui::Stateful<Div> {
    div()
        .id(("participant-row", index))
        .role(Role::Row)
        .flex()
        .items_center()
        .gap(px(theme::SPACE_2))
        .px(px(theme::SPACE_4))
        .py(px(theme::SPACE_2))
}

fn cell(index: usize) -> gpui::Stateful<Div> {
    div()
        .id(("participant-cell", index))
        .min_w_0()
        .flex_1()
        .when_else(
            index == 0,
            |cell| cell.w(relative(0.34)).flex_none(),
            |cell| cell.text_right(),
        )
}

fn person_mark(person: &Person, wide: bool) -> Div {
    theme::SPEAKER
        .style(div())
        .flex()
        .items_center()
        .gap(px(theme::SPACE_2))
        .when(wide, |name| name.w(px(108.)))
        .min_w_0()
        .child(dot(person_color(&person.name), 8.))
        .child(div().min_w_0().child(person.name.clone()))
}

fn section(id: &'static str, title: &'static str, note: Option<String>) -> Div {
    div()
        .flex()
        .items_baseline()
        .gap(px(theme::SPACE_3))
        .child(
            theme::TITLE
                .style(div().id(id).role(Role::Heading).aria_level(2))
                .child(title),
        )
        .when_some(note, |header, note| header.child(meta(note)))
}

fn meta(label: impl Into<gpui::SharedString>) -> Div {
    theme::META
        .style(div())
        .text_color(rgb(theme::MUTED))
        .child(label.into())
}

fn counted(count: i64, singular: &str, plural: &str) -> String {
    format!("{count} {}", if count == 1 { singular } else { plural })
}

fn percent(part: i64, total: i64) -> i64 {
    if total == 0 {
        0
    } else {
        (100. * part as f64 / total as f64).round().min(100.) as i64
    }
}

fn duration(ms: i64) -> String {
    let seconds = ms / 1000;
    match (seconds / 3600, seconds % 3600 / 60) {
        (0, 0) if ms == 0 => "0m".into(),
        (0, 0) => format!("{seconds}s"),
        (0, minutes) => format!("{minutes}m"),
        (hours, 0) => format!("{hours}h"),
        (hours, minutes) => format!("{hours}h {minutes}m"),
    }
}

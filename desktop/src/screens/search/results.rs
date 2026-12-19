use std::ops::Range;

use chrono::Local;
use gpui::{
    Context, Div, HighlightStyle, Role, SharedString, StyledText, div, prelude::*, px, rgb,
};
use serde_json::Value;
use store::{SEARCH_HIGHLIGHT_MARKERS, SearchHit};

use crate::{meeting_rows::parse_utc, screens::button, theme};

use super::super::live::{dot, person_color};
use super::{Navigate, Screen, Search};

pub(super) struct Group {
    pub id: i64,
    title: SharedString,
    metadata: SharedString,
    pub lines: Vec<Line>,
}

pub(super) struct Line {
    id: i64,
    pub speaker: SharedString,
    pub timestamp: Option<SharedString>,
    pub text: SharedString,
    pub matches: Vec<Range<usize>>,
}

pub(super) fn group_hits(hits: Vec<SearchHit>) -> Vec<Group> {
    let mut groups: Vec<Group> = Vec::new();
    for hit in hits {
        let Some(id) = hit.utterance.meeting_id else {
            continue;
        };
        if groups.last().is_none_or(|group| group.id != id) {
            let started = hit
                .meeting_started_at
                .as_deref()
                .and_then(parse_utc)
                .map(|time| time.with_timezone(&Local));
            let title = match hit.meeting_title {
                Value::String(title) if !title.trim().is_empty() => title,
                _ => started.as_ref().map_or_else(
                    || "Untitled meeting".into(),
                    |time| time.format("%b %-d, %-I:%M %p").to_string(),
                ),
            };
            let mut metadata = hit
                .meeting_channel
                .filter(|name| !name.trim().is_empty())
                .map_or_else(String::new, |channel| format!("#{channel}"));
            if let Some(date) = started {
                if !metadata.is_empty() {
                    metadata.push_str(" · ");
                }
                metadata.push_str(&date.format("%b %-d, %Y").to_string());
            }
            groups.push(Group {
                id,
                title: title.into(),
                metadata: metadata.into(),
                lines: Vec::new(),
            });
        }
        let content = hit.utterance.content;
        let text = content.text.unwrap_or_default();
        let (text, matches) = split_matches(text);
        groups.last_mut().unwrap().lines.push(Line {
            id: hit.utterance.id,
            speaker: content
                .display_name
                .filter(|name| !name.trim().is_empty())
                .map_or_else(|| "Unknown speaker".into(), Into::into),
            timestamp: content.start_ms.map(|ms| timestamp(ms).into()),
            text: text.into(),
            matches,
        });
    }
    groups
}

fn split_matches(marked: String) -> (String, Vec<Range<usize>>) {
    if !marked.contains(SEARCH_HIGHLIGHT_MARKERS) {
        return (marked, Vec::new());
    }
    let mut text = String::with_capacity(marked.len());
    let mut matches = Vec::new();
    for (index, part) in marked.split(SEARCH_HIGHLIGHT_MARKERS).enumerate() {
        let start = text.len();
        text.push_str(part);
        if index % 2 == 1 && start < text.len() {
            matches.push(start..text.len());
        }
    }
    (text, matches)
}

fn timestamp(ms: i64) -> String {
    let seconds = ms.max(0) / 1000;
    let minutes = seconds / 60;
    if minutes < 60 {
        format!("{minutes:02}:{:02}", seconds % 60)
    } else {
        format!("{}:{:02}:{:02}", minutes / 60, minutes % 60, seconds % 60)
    }
}

pub(super) fn render(group: &Group, cx: &Context<Search>) -> impl IntoElement {
    let id = group.id;
    theme::panel()
        .overflow_hidden()
        .child(
            div()
                .flex()
                .flex_wrap()
                .justify_between()
                .items_baseline()
                .gap_x(px(theme::SPACE_4))
                .gap_y(px(theme::SPACE_1))
                .px(px(theme::SPACE_4))
                .py(px(theme::SPACE_3))
                .child(
                    theme::TITLE
                        .style(
                            div()
                                .id(("search-meeting", id as u64))
                                .role(Role::Heading)
                                .aria_level(2),
                        )
                        .child(group.title.clone()),
                )
                .child(
                    theme::META
                        .style(div())
                        .text_color(rgb(theme::MUTED))
                        .child(group.metadata.clone()),
                ),
        )
        .child(
            div()
                .id(("search-lines", id as u64))
                .role(Role::List)
                .children(group.lines.iter().map(|line| result_row(group, line, cx))),
        )
}

fn result_row(group: &Group, line: &Line, cx: &Context<Search>) -> Div {
    let id = group.id;
    let label = line.timestamp.as_ref().map_or_else(
        || format!("Open {}, {}", group.title, line.speaker),
        |time| format!("Open {}, {} at {time}", group.title, line.speaker),
    );
    let highlight = HighlightStyle {
        color: Some(rgb(theme::PAPER).into()),
        background_color: Some(rgb(theme::AMBER).opacity(0.25).into()),
        ..Default::default()
    };
    div().border_t_1().border_color(rgb(theme::RULE)).child(
        div()
            .id(("search-item", line.id as u64))
            .role(Role::ListItem)
            .child(
                button(("search-result", line.id as u64), label)
                    .debug_selector(|| "search-result".to_owned())
                    .role(Role::Link)
                    .aria_description(line.text.clone())
                    .w_full()
                    .flex()
                    .gap(px(theme::SPACE_3))
                    .p(px(theme::SPACE_3))
                    .child(
                        theme::META
                            .style(div())
                            .w(px(56.))
                            .text_right()
                            .flex_shrink_0()
                            .text_color(rgb(theme::MUTED))
                            .children(line.timestamp.clone()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(
                                theme::SPEAKER
                                    .style(div())
                                    .flex()
                                    .items_center()
                                    .gap(px(theme::SPACE_2))
                                    .child(dot(person_color(&line.speaker), 7.))
                                    .child(line.speaker.clone()),
                            )
                            .child(
                                theme::LEAD
                                    .style(div())
                                    .text_color(rgb(theme::SECONDARY))
                                    .child(
                                        StyledText::new(line.text.clone()).with_highlights(
                                            line.matches
                                                .iter()
                                                .cloned()
                                                .map(|range| (range, highlight)),
                                        ),
                                    ),
                            ),
                    )
                    .on_click(
                        cx.listener(move |_, _, _, cx| cx.emit(Navigate(Screen::Meeting(id)))),
                    ),
            ),
    )
}

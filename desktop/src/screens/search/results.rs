use std::ops::Range;

use chrono::Local;
use gpui::{
    ClipboardItem, Context, HighlightStyle, Role, SharedString, StyledText, div, prelude::*, px,
    rgb,
};
use store::{SEARCH_HIGHLIGHT_MARKERS, Utterance};
use web_api::ops::{SearchGroup, offset, parse_utc};

use crate::{actions::Id, meeting_rows::person_color, theme, ui};

use super::super::live::dot;
use super::{Navigate, Screen, Search};

pub(super) struct Group {
    pub id: i64,
    title: SharedString,
    metadata: SharedString,
    pub lines: Vec<Line>,
}

pub(super) struct Line {
    pub id: i64,
    pub speaker: SharedString,
    pub timestamp: Option<SharedString>,
    pub text: SharedString,
    pub matches: Vec<Range<usize>>,
}

impl From<SearchGroup> for Group {
    fn from(group: SearchGroup) -> Self {
        let started = group
            .started_at
            .as_deref()
            .and_then(parse_utc)
            .map(|time| time.with_timezone(&Local));
        let title = group.title.unwrap_or_else(|| {
            started.as_ref().map_or_else(
                || "Untitled meeting".into(),
                |time| time.format("%b %-d, %-I:%M %p").to_string(),
            )
        });
        let mut metadata = group
            .channel
            .filter(|name| !name.trim().is_empty())
            .map_or_else(String::new, |channel| format!("#{channel}"));
        if let Some(date) = started {
            if !metadata.is_empty() {
                metadata.push_str(" · ");
            }
            metadata.push_str(&date.format("%b %-d, %Y").to_string());
        }
        Self {
            id: group.id,
            title: title.into(),
            metadata: metadata.into(),
            lines: group.lines.into_iter().map(Line::from).collect(),
        }
    }
}

impl From<Utterance> for Line {
    fn from(line: Utterance) -> Self {
        let content = line.content;
        let (text, matches) = split_matches(content.text.unwrap_or_default());
        Self {
            id: line.id,
            speaker: content
                .display_name
                .filter(|name| !name.trim().is_empty())
                .map_or_else(|| "Unknown speaker".into(), Into::into),
            timestamp: content.start_ms.map(|ms| offset(ms).into()),
            text: text.into(),
            matches,
        }
    }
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

pub(super) fn render(
    group: &Group,
    selected: Option<i64>,
    reveal: &ui::RevealRow,
    selection_focus: &gpui::FocusHandle,
    cx: &Context<Search>,
) -> impl IntoElement {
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
                        .text_color(rgb(theme::active().muted))
                        .child(group.metadata.clone()),
                ),
        )
        .child(
            div()
                .id(("search-lines", id as u64))
                .role(Role::List)
                .children(group.lines.iter().map(|line| {
                    reveal.track(
                        line.id,
                        div().child(result_row(group, line, selected, selection_focus, cx)),
                    )
                })),
        )
}

pub(super) fn run_action(action: Id, meeting: i64, text: &str, cx: &mut Context<Search>) {
    match action {
        Id::Open | Id::OpenMeeting => cx.emit(Navigate(Screen::Meeting(meeting))),
        Id::CopyLine => cx.write_to_clipboard(ClipboardItem::new_string(text.to_owned())),
        _ => {}
    }
}

fn result_row(
    group: &Group,
    line: &Line,
    selected: Option<i64>,
    selection_focus: &gpui::FocusHandle,
    cx: &Context<Search>,
) -> impl IntoElement {
    let id = group.id;
    let label = line.timestamp.as_ref().map_or_else(
        || format!("Open {}, {}", group.title, line.speaker),
        |time| format!("Open {}, {} at {time}", group.title, line.speaker),
    );
    let highlight = HighlightStyle {
        color: Some(rgb(theme::active().paper).into()),
        background_color: Some(rgb(theme::active().search_highlight).into()),
        ..Default::default()
    };
    let line_id = line.id;
    let text = line.text.clone();
    let view = cx.weak_entity();
    let row = ui::row_control(("search-result", line_id as u64), label)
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
                .w(px(theme::TIMECODE_WIDTH))
                .text_right()
                .flex_shrink_0()
                .text_color(rgb(theme::active().muted))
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
                        .text_color(rgb(theme::active().secondary))
                        .child(StyledText::new(line.text.clone()).with_highlights(
                            line.matches.iter().cloned().map(|range| (range, highlight)),
                        )),
                ),
        )
        .on_click(cx.listener(move |_, _, _, cx| cx.emit(Navigate(Screen::Meeting(id)))));
    div()
        .id(("search-item", line_id as u64))
        .role(Role::ListItem)
        .border_t_1()
        .border_color(rgb(theme::active().rule))
        .child(ui::row_actions(
            row,
            (line_id, line.text.clone()),
            selected == Some(line_id),
            [Id::OpenMeeting, Id::CopyLine]
                .map(ui::RowAction::new)
                .to_vec(),
            selection_focus,
            ui::StripPlacement::Inline,
            move |action, _, cx| {
                let _ = view.update(cx, |_, cx| run_action(action, id, &text, cx));
            },
        ))
}

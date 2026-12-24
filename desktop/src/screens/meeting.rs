mod actions;
mod model;
mod notes;
#[cfg(test)]
mod tests;

use std::{collections::HashSet, time::Duration};

use gpui::{
    AnyElement, AnyWindowHandle, Context, Div, EventEmitter, FocusHandle, Focusable, IntoElement,
    ListAlignment, ListOffset, ListState, Pixels, Render, Role, ScrollHandle, SharedString,
    Subscription, Task, Window, div, list, prelude::*, px, rgb,
};
use gpui_component::{
    Disableable,
    input::{InputEvent, InputState},
    scroll::ScrollableElement,
    tab::{Tab, TabBar},
};
use web_api::ops::{RetryAction, offset};

use crate::{
    AppData,
    actions::{self as app_actions, Id},
    icons::icon,
    shell::split::{self, Pane, Split},
    theme, ui,
};

use super::{Navigate, Screen, meetings::row::avatar};
use actions::{Ask, Work};
use model::{Detail, Link};

pub(crate) enum MeetingChange {
    Deleted(i64),
    Merged { target: i64, sources: Vec<i64> },
}

type ListChanged = dyn Fn(MeetingChange, &mut gpui::App);

pub struct Meeting {
    id: i64,
    data: AppData,
    detail: Option<Detail>,
    load_error: Option<SharedString>,
    error: Option<SharedString>,
    window: Option<AnyWindowHandle>,
    transcript: bool,
    transcript_list: ListState,
    notes_scroll: ScrollHandle,
    pane_width: Option<Pixels>,
    reading_split: Option<Split>,
    target_line: Option<usize>,
    line_focus: FocusHandle,
    input: Option<(gpui::Entity<InputState>, Subscription)>,
    ask: Ask,
    work: Option<Work>,
    list_changed: Option<Box<ListChanged>>,
    pending_todos: HashSet<i64>,
    load: Task<()>,
}

impl Meeting {
    pub fn new(data: AppData, route: Screen, cx: &mut Context<Self>) -> Self {
        let Screen::Meeting(id) = route else {
            unreachable!("the router passes a meeting ID")
        };
        let mut screen = Self::unloaded(data, id, cx);
        screen.reload(cx);
        screen
    }

    fn unloaded(data: AppData, id: i64, cx: &mut Context<Self>) -> Self {
        Self {
            id,
            data,
            detail: None,
            load_error: None,
            error: None,
            window: None,
            transcript: false,
            transcript_list: ListState::new(0, ListAlignment::Top, px(160.)),
            notes_scroll: ScrollHandle::new(),
            pane_width: None,
            reading_split: None,
            target_line: None,
            line_focus: cx.focus_handle(),
            input: None,
            ask: Ask::default(),
            work: None,
            list_changed: None,
            pending_todos: HashSet::new(),
            load: Task::ready(()),
        }
    }

    pub(crate) fn reload(&mut self, cx: &mut Context<Self>) {
        self.load_error = None;
        let data = self.data.clone();
        let id = self.id;
        let executor = cx.background_executor().clone();
        self.load = cx.spawn(async move |view, cx| {
            let mut previous = None;
            loop {
                let state = data.state.clone();
                let loaded = data.spawn(Detail::load(state, id, previous)).await;
                let result = loaded
                    .map_err(anyhow::Error::from)
                    .and_then(|result| result);
                let Ok(status) = view.update(cx, |view, cx| {
                    match result {
                        Ok(Some(detail)) => {
                            view.transcript_list.reset(detail.lines.len() + 1);
                            view.target_line = None;
                            view.detail = Some(detail);
                            view.load_error = None;
                            cx.notify();
                        }
                        Ok(None) if view.load_error.take().is_some() => cx.notify(),
                        Ok(None) => {}
                        Err(error) => {
                            view.load_error = Some(error.to_string().into());
                            cx.notify();
                        }
                    }
                    view.detail
                        .as_ref()
                        .map(|detail| detail.status)
                        .filter(|status| status.pending())
                }) else {
                    break;
                };
                if status.is_none() {
                    break;
                }
                previous = status;
                executor.timer(Duration::from_secs(3)).await;
            }
        });
    }

    fn jump(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.target_line = Some(index);
        self.transcript_list.scroll_to(ListOffset {
            item_ix: index,
            offset_in_item: px(0.),
        });
        if !split::reading_visible(self.width(window)) {
            self.transcript = true;
        }
        self.line_focus.focus(window, cx);
        cx.notify();
    }

    pub(crate) fn ask_has_focus(&self, window: &Window, cx: &gpui::App) -> bool {
        self.input
            .as_ref()
            .is_some_and(|(input, _)| input.read(cx).focus_handle(cx).is_focused(window))
    }

    fn input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.input.is_none()
            && self
                .detail
                .as_ref()
                .is_some_and(|detail| !detail.lines.is_empty())
        {
            let input =
                cx.new(|cx| InputState::new(window, cx).placeholder("Ask about this meeting"));
            let subscription = cx.subscribe(&input, |view, input, event: &InputEvent, cx| {
                if let InputEvent::PressEnter { .. } = event {
                    view.ask_question(input.read(cx).value().trim().to_owned(), cx);
                }
            });
            self.input = Some((input, subscription));
        }
    }

    pub(crate) fn toolbar(&self, cx: &Context<Self>) -> Div {
        ui::toolbar(
            div()
                .flex()
                .items_center()
                .gap(px(theme::SPACE_2))
                .min_w_0()
                .child(
                    ui::icon_button(
                        "back-to-meetings",
                        "icons/arrow-left.svg",
                        "Back to meetings",
                        ui::Variant::Quiet,
                    )
                    .tooltip(app_actions::entry(Id::Back).tip())
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(Navigate(Screen::Meetings)))),
                )
                .child(theme::TOOLBAR_TITLE.style(div()).child("Meetings"))
                .child(ui::meta("/"))
                .child(
                    theme::TOOLBAR_TITLE
                        .style(div())
                        .min_w_0()
                        .truncate()
                        .child(
                            self.detail
                                .as_ref()
                                .map_or_else(|| "Meeting".into(), |detail| detail.channel.clone()),
                        ),
                ),
            div().children(
                self.detail
                    .as_ref()
                    .map(|detail| self.header_actions(detail, cx)),
            ),
        )
    }

    pub(crate) fn show_transcript(&mut self, cx: &mut Context<Self>) {
        self.transcript = true;
        cx.notify();
    }

    pub(crate) fn set_pane_width(&mut self, width: Pixels, cx: &mut Context<Self>) {
        if self.pane_width != Some(width) {
            self.pane_width = Some(width);
            cx.notify();
        }
    }

    fn width(&self, window: &Window) -> Pixels {
        self.pane_width.unwrap_or(window.viewport_size().width)
    }

    fn header(&self, detail: &Detail, transcript_only: bool) -> Div {
        let count = detail.attendees.len();
        let show_date = detail.date != detail.title;
        let attendee_count = if count == 1 {
            "1 attendee".to_owned()
        } else {
            format!("{count} attendees")
        };
        div()
            .flex()
            .flex_col()
            .gap(px(theme::SPACE_2))
            .child(
                theme::HEADLINE
                    .style(div().id("meeting-title").role(Role::Heading).aria_level(1))
                    .child(detail.title.clone()),
            )
            .child(
                theme::META
                    .style(div())
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(theme::SPACE_2))
                    .text_color(rgb(theme::active().secondary))
                    .when(show_date, |row| row.child(detail.date.clone()).child("·"))
                    .when_some(detail.length.clone(), |row, length| {
                        row.child(length).child("·")
                    })
                    .child(attendee_count),
            )
            .when(
                count > 0
                    && if transcript_only {
                        detail.lines.is_empty()
                    } else {
                        detail.timeline.lanes.is_empty()
                    },
                |header| {
                    header.child(
                        div()
                            .id("meeting-attendees")
                            .role(Role::Group)
                            .aria_label("Attendees")
                            .mt(px(theme::SPACE_1))
                            .max_h(px(76.))
                            .overflow_y_scroll()
                            .flex()
                            .flex_wrap()
                            .gap_x(px(theme::SPACE_4))
                            .gap_y(px(theme::SPACE_2))
                            .children(detail.attendees.iter().map(|name| {
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(theme::SPACE_2))
                                    .child(avatar(name, 24.))
                                    .child(name.clone())
                            })),
                    )
                },
            )
            .when(transcript_only && !detail.lines.is_empty(), |header| {
                header.children(
                    detail
                        .also_present(|name| detail.lines.iter().any(|line| &line.speaker == name))
                        .map(ui::meta),
                )
            })
    }

    fn tabs(&self, cx: &Context<Self>) -> impl IntoElement {
        theme::TAB
            .style(TabBar::new("meeting-tabs").underline())
            .selected_index(usize::from(self.transcript))
            .child(
                Tab::new()
                    .aria_label("Notes")
                    .child(theme::TAB.style(div()).child("Notes"))
                    .debug_selector(|| "meeting-notes-tab".into()),
            )
            .child(
                Tab::new()
                    .aria_label("Transcript")
                    .child(theme::TAB.style(div()).child("Transcript"))
                    .debug_selector(|| "meeting-transcript-tab".into()),
            )
            .on_click(cx.listener(|view, selected: &usize, _, cx| {
                view.transcript = *selected == 1;
                cx.notify();
            }))
    }

    fn status(&self, detail: &Detail, cx: &Context<Self>) -> Option<Div> {
        let status = detail.status;
        let help = match status.label {
            "" => return None,
            "Recording" => Some("Parley is recording this meeting."),
            "Summary failed" => Some("The transcript is available. Retry to generate notes."),
            "Transcription failed" => Some("Parley could not transcribe this meeting."),
            "Transcription incomplete" => Some("Some audio was not transcribed."),
            _ => None,
        };
        let hint = if status.warning && !detail.retry.eligible {
            detail.retry.reason.or(help)
        } else {
            help
        };
        let banner = theme::panel()
            .flex()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap(px(theme::SPACE_4))
            .px(px(theme::SPACE_4))
            .py(px(theme::SPACE_3))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(theme::SPACE_1))
                    .child(
                        theme::TITLE
                            .style(div())
                            .flex()
                            .items_center()
                            .gap(px(theme::SPACE_2))
                            .when(status.recording, |title| {
                                title.child(
                                    div()
                                        .size(px(8.))
                                        .rounded_full()
                                        .bg(rgb(theme::active().record_red)),
                                )
                            })
                            .when(status.warning, |title| {
                                title.child(icon("warning", 16., theme::active().record_red))
                            })
                            .child(status.label),
                    )
                    .when_some(hint, |body, hint| body.child(secondary(hint))),
            );
        Some(if status.recording {
            banner.child(
                ui::button("view-live", ui::Variant::Default)
                    .label("View Live")
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(Navigate(Screen::Live)))),
            )
        } else if !detail.status.pending() && detail.retry.eligible {
            let retry = if detail.retry.action == RetryAction::Retranscribe {
                "Retry transcription"
            } else {
                "Retry"
            };
            banner.child(
                ui::button("retry-meeting", ui::Variant::Primary)
                    .label(retry)
                    .loading(self.work == Some(Work::Retry))
                    .disabled(self.work.is_some())
                    .on_click(cx.listener(|view, _, _, cx| view.retry(cx))),
            )
        } else {
            banner
        })
    }

    fn notices(&self, detail: &Detail) -> impl IntoElement {
        div()
            .flex()
            .flex_col()
            .gap(px(theme::SPACE_2))
            .children(
                self.load_error
                    .as_ref()
                    .map(|error| ui::callout("meeting-error", error.clone(), ui::Severity::Error)),
            )
            .children(
                detail
                    .retry_failure
                    .map(|error| ui::callout("meeting-error", error, ui::Severity::Error)),
            )
            .children(self.error.as_ref().map(|error| {
                ui::callout("meeting-action-error", error.clone(), ui::Severity::Error)
            }))
    }

    fn neighbors(&self, detail: &Detail, cx: &Context<Self>) -> gpui::Stateful<Div> {
        div()
            .id("meeting-neighbors")
            .role(Role::Navigation)
            .aria_label("Neighboring meetings")
            .w_full()
            .flex()
            .flex_wrap()
            .gap(px(theme::SPACE_4))
            .children(
                detail
                    .links
                    .older
                    .iter()
                    .map(|link| neighbor(link, "Older meeting", cx)),
            )
            .children(
                detail
                    .links
                    .newer
                    .iter()
                    .map(|link| neighbor(link, "Newer meeting", cx)),
            )
    }

    fn transcript_row(&self, index: usize, cx: &Context<Self>) -> AnyElement {
        let detail = self
            .detail
            .as_ref()
            .expect("a transcript requires its meeting");
        let Some(line) = detail.lines.get(index) else {
            return self
                .neighbors(detail, cx)
                .pt(px(theme::SPACE_6))
                .pb(px(theme::SPACE_6))
                .into_any_element();
        };
        let selected = self.target_line == Some(index);
        let heading = line.starts_turn || selected;
        div()
            .id(("transcript-line", index))
            .flex()
            .items_start()
            .gap(px(theme::SPACE_3))
            .min_w_0()
            .w_full()
            .max_w(px(theme::TRANSCRIPT_WIDTH))
            .pl(px(theme::SPACE_2))
            .pr(px(theme::SPACE_4))
            .pb(px(theme::SPACE_2))
            .when(heading, |row| {
                row.pt(px(theme::SPACE_3)).when(index > 0, |row| {
                    row.border_t_1().border_color(rgb(theme::active().rule))
                })
            })
            .when(selected, |row| {
                row.bg(rgb(theme::active().selected))
                    .track_focus(&self.line_focus)
                    .debug_selector(|| "jumped-transcript-line".into())
            })
            .child(
                theme::META
                    .style(div())
                    .w(px(theme::TIMECODE_WIDTH))
                    .flex_shrink_0()
                    .text_color(rgb(if selected {
                        theme::active().paper
                    } else {
                        theme::active().muted
                    }))
                    .child(line.time.map_or_else(|| "—".into(), offset)),
            )
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .gap(px(theme::SPACE_1))
                    .when(heading, |content| {
                        content.child(
                            theme::SPEAKER
                                .style(div())
                                .flex()
                                .items_center()
                                .gap(px(theme::SPACE_2))
                                .child(avatar(&line.speaker, 20.))
                                .child(line.speaker.clone()),
                        )
                    })
                    .child(
                        theme::LEAD
                            .style(div())
                            .text_color(rgb(theme::active().secondary))
                            .child(line.text.clone()),
                    ),
            )
            .into_any_element()
    }
}

fn inset(content: Div) -> Div {
    content
        .pl(px(theme::CONTENT_INSET))
        .pr(px(theme::CONTENT_INSET + theme::SCROLL_GUTTER))
}

impl Meeting {
    fn reading_pane(title: &'static str, side_by_side: bool) -> gpui::Stateful<Div> {
        let transcript = title == "Transcript";
        div()
            .id(title)
            .when(transcript, |body| {
                body.debug_selector(|| "meeting-transcript-content".into())
            })
            .when(!transcript, |body| {
                body.debug_selector(|| "meeting-notes-content".into())
            })
            .role(if side_by_side {
                Role::Group
            } else {
                Role::TabPanel
            })
            .aria_label(title)
            .when(side_by_side, |pane| pane.h_full())
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .gap(px(theme::SPACE_6))
            .pt(px(theme::SPACE_3))
    }

    fn notes_pane(
        &self,
        detail: &Detail,
        width: Pixels,
        side_by_side: bool,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        Self::reading_pane("Notes", side_by_side)
            .pl(px(theme::CONTENT_INSET))
            .pr(px(theme::CONTENT_INSET + theme::SCROLL_GUTTER))
            .pb(px(theme::SPACE_6))
            .relative()
            .overflow_y_scroll()
            .track_scroll(&self.notes_scroll)
            .children(self.status(detail, cx))
            .when(side_by_side && !detail.notes.is_empty(), |pane| {
                pane.child(ui::section("Notes"))
            })
            .child(self.notes(detail, width, side_by_side, cx))
            .child(self.neighbors(detail, cx))
            .vertical_scrollbar(&self.notes_scroll)
    }

    fn transcript_pane(
        &self,
        detail: &Detail,
        side_by_side: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        let pane = Self::reading_pane("Transcript", side_by_side).when(!side_by_side, |pane| {
            pane.children(
                self.status(detail, cx)
                    .map(|status| inset(div()).child(status)),
            )
        });
        if detail.lines.is_empty() {
            return pane
                .child(inset(div()).child(ui::empty_state(
                    "icons/file-text.svg",
                    "Transcript",
                    if detail.status.pending() {
                        "The transcript appears when processing finishes."
                    } else {
                        "No transcript is available for this meeting."
                    },
                    None,
                )))
                .when(!side_by_side, |pane| {
                    pane.child(inset(div()).child(self.neighbors(detail, cx)))
                })
                .pb(px(theme::SPACE_6))
                .overflow_y_scrollbar()
                .into_any_element();
        }
        pane.overflow_hidden()
            .when(side_by_side, |pane| {
                pane.child(inset(div()).child(ui::section("Transcript")))
            })
            .child(
                div()
                    .relative()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .child(
                        list(
                            self.transcript_list.clone(),
                            cx.processor(|view, index, _, cx| view.transcript_row(index, cx)),
                        )
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .pl(px(theme::CONTENT_INSET))
                        .pr(px(theme::CONTENT_INSET + theme::SCROLL_GUTTER)),
                    )
                    .vertical_scrollbar(&self.transcript_list),
            )
            .into_any_element()
    }
}

impl EventEmitter<Navigate> for Meeting {}

impl Render for Meeting {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.window = Some(window.window_handle());
        self.input(window, cx);
        let width = self.width(window);
        let side_by_side = split::reading_visible(width);
        if side_by_side && self.detail.is_some() && self.reading_split.is_none() {
            self.reading_split = Some(Split::new(Pane::Notes, cx));
        }
        let shell = div().size_full().min_h_0().flex().flex_col();
        let Some(detail) = self.detail.as_ref() else {
            let content = match &self.load_error {
                Some(error) => ui::empty_state(
                    "icons/file-x.svg",
                    "Could not open this meeting",
                    error.clone(),
                    Some(
                        ui::button("reload-meeting", ui::Variant::Default)
                            .label("Try again")
                            .on_click(cx.listener(|view, _, _, cx| view.reload(cx)))
                            .into_any_element(),
                    ),
                )
                .into_any_element(),
                None => ui::loading("meetings", "Fetching meeting", 4).into_any_element(),
            };
            return shell.child(
                ui::scroll_page("meeting-loading")
                    .child(content)
                    .overflow_y_scrollbar(),
            );
        };
        let reading = if let Some(split) = self.reading_split.as_ref().filter(|_| side_by_side) {
            split
                .render(
                    width,
                    self.notes_pane(detail, split.first_width(width, cx), true, cx),
                    self.transcript_pane(detail, true, cx),
                    cx,
                )
                .into_any_element()
        } else if self.transcript {
            self.transcript_pane(detail, false, cx)
        } else {
            self.notes_pane(detail, width, false, cx).into_any_element()
        };
        shell
            .child(
                inset(div())
                    .pt(px(theme::SPACE_4))
                    .child(self.header(detail, self.transcript && !side_by_side)),
            )
            .when(!side_by_side, |shell| {
                shell.child(inset(div()).pt(px(theme::SPACE_2)).child(self.tabs(cx)))
            })
            .when(
                self.load_error.is_some() || detail.retry_failure.is_some() || self.error.is_some(),
                |shell| shell.child(inset(div()).child(self.notices(detail))),
            )
            .child(div().flex().flex_col().flex_1().min_h_0().child(reading))
    }
}

fn secondary(text: impl Into<SharedString>) -> Div {
    theme::BODY
        .style(div())
        .text_color(rgb(theme::active().secondary))
        .child(text.into())
}

fn neighbor(link: &Link, label: &'static str, cx: &Context<Meeting>) -> impl IntoElement {
    let id = link.id;
    ui::control((label, id as u64), format!("{label}: {}", link.title))
        .role(Role::Link)
        .flex_1()
        .min_w(px(theme::NEIGHBOR_LINK_MIN))
        .flex()
        .flex_col()
        .items_start()
        .gap(px(theme::SPACE_1))
        .rounded(px(theme::PANEL))
        .bg(rgb(theme::active().surface))
        .border_color(rgb(theme::active().rule))
        .px(px(theme::SPACE_4))
        .py(px(theme::SPACE_3))
        .child(
            theme::COLUMN_HEAD
                .style(div())
                .text_color(rgb(theme::active().muted))
                .child(label),
        )
        .child(link.title.clone())
        .on_click(cx.listener(move |_, _, _, cx| cx.emit(Navigate(Screen::Meeting(id)))))
}

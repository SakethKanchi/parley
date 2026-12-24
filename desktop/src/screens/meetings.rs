pub(super) mod row;

use gpui::{
    AnyElement, Context, ElementId, EventEmitter, ListAlignment, ListState, Render, Role,
    SharedString, Window, div, list, prelude::*, px,
};

use gpui_component::scroll::ScrollableElement;
use web_api::ops::{self, DayGroup};

use crate::{AppData, meeting_rows::MeetingHistory, theme, ui};

use super::{Navigate, Screen};

pub struct Meetings {
    data: AppData,
    history: MeetingHistory,
    channel: Option<SharedString>,
    entries: Vec<Entry>,
    list: ListState,
    loading: bool,
    failed: bool,
}

enum Entry {
    Heading(DayGroup, usize),
    Row {
        index: usize,
        first: bool,
        last: bool,
    },
}

impl Meetings {
    pub fn new(data: AppData, _route: Screen, cx: &mut Context<Self>) -> Self {
        let mut screen = Self {
            data,
            history: MeetingHistory::default(),
            channel: None,
            entries: Vec::new(),
            list: ListState::new(0, ListAlignment::Top, px(160.)),
            loading: false,
            failed: false,
        };
        screen.refresh(cx);
        screen
    }

    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        let Some(guild) = self.data.guild_id.clone().filter(|_| !self.loading) else {
            return;
        };
        self.loading = true;
        let state = self.data.state.clone();
        let task = cx.background_spawn(async move {
            let live = state
                .bot
                .as_ref()
                .map_or_else(Vec::new, |bot| bot.live_meetings());
            MeetingHistory::load(&state.store, &guild, &live, |id| {
                ops::is_reprocessing(&state, id)
            })
        });
        cx.spawn(async move |view, cx| {
            let result = task.await;
            let _ = view.update(cx, |view, cx| {
                view.loading = false;
                view.failed = result.is_err();
                if let Ok(history) = result
                    && history != view.history
                {
                    view.history = history;
                    if view.channel.as_ref().is_some_and(|selected| {
                        !view
                            .history
                            .channels
                            .iter()
                            .any(|channel| &channel.id == selected)
                    }) {
                        view.channel = None;
                    }
                    view.rebuild_entries(true);
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn rebuild_entries(&mut self, preserve_scroll: bool) {
        let top = self.list.logical_scroll_top();
        self.entries.clear();
        for group in self.history.groups(self.channel.as_deref()) {
            let count = group.rows.len();
            self.entries.push(Entry::Heading(group.day, count));
            self.entries
                .extend(
                    group
                        .rows
                        .into_iter()
                        .enumerate()
                        .map(|(position, index)| Entry::Row {
                            index,
                            first: position == 0,
                            last: position + 1 == count,
                        }),
                );
        }
        self.list
            .reset_with_uniform_height(self.entries.len(), px(64.));
        if preserve_scroll && top.item_ix < self.entries.len() {
            self.list.scroll_to(top);
        }
    }

    fn filter_chip(
        &self,
        id: Option<SharedString>,
        label: SharedString,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let current = self.channel == id;
        let element_id = id.as_ref().map_or_else(
            || ElementId::from("all-channels"),
            |id| (ElementId::from("channel"), id.clone()).into(),
        );
        ui::filter_chip(element_id, label.clone(), current)
            .max_w(px(theme::CHANNEL_CHIP_MAX))
            .child(div().truncate().child(label))
            .on_click(cx.listener(move |view, _, _, cx| {
                if view.channel != id {
                    view.channel = id.clone();
                    view.rebuild_entries(false);
                    cx.notify();
                }
            }))
    }

    fn entry(&self, position: usize, window: &Window, cx: &Context<Self>) -> AnyElement {
        match self.entries[position] {
            Entry::Heading(day, count) => div()
                .w_full()
                .flex()
                .items_center()
                .gap(px(theme::SPACE_2))
                .pt(px(if position == 0 { 0. } else { theme::SPACE_6 }))
                .pb(px(theme::SPACE_2))
                .px(px(theme::SPACE_1))
                .child(ui::section(day.label()))
                .child(ui::meta(count.to_string()))
                .into_any_element(),
            Entry::Row { index, first, last } => {
                let record = &self.history.rows[index];
                let id = record.id;
                row::render(
                    record,
                    first,
                    last,
                    window.viewport_size().width >= px(theme::WIDE),
                )
                .debug_selector(|| record.title.to_string())
                .on_click(cx.listener(move |_, _, _, cx| cx.emit(Navigate(Screen::Meeting(id)))))
                .into_any_element()
            }
        }
    }
}

impl EventEmitter<Navigate> for Meetings {}

impl Render for Meetings {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let inset = theme::CONTENT_INSET;
        div().flex().flex_col().size_full().min_h_0()
            .when(self.data.guild_id.is_some(), |screen| screen.child(
                div().id("channel-filters").role(Role::Group).aria_label("Channel filter")
                    .mx(px(inset)).my(px(theme::SPACE_4)).flex().flex_wrap().gap(px(theme::SPACE_2))
                    .max_h(px(112.)).overflow_y_scroll().flex_shrink_0()
                    .child(self.filter_chip(None, "All channels".into(), cx))
                    .children(self.history.channels.iter().map(|channel| {
                        self.filter_chip(Some(channel.id.clone()), channel.label.clone(), cx)
                    })),
            ))
            .when(self.failed, |screen| screen.child(
                ui::callout("meetings-error", "Could not load meetings. Parley will try again while this window is active.", ui::Severity::Error).mx(px(inset)).my(px(theme::SPACE_4)),
            ))
            .when(self.entries.is_empty() && !self.failed, |screen| {
                let empty = if self.loading {
                    ui::loading("meetings", "Fetching meetings", 5).into_any_element()
                } else {
                    let (title, body, action) = if self.channel.is_some() {
                        ("No meetings in this channel", "Select All channels to see your other meetings.", None)
                    } else if self.data.guild_id.is_none() {
                        ("No Discord server yet", "Set up Discord to record meetings in a voice channel.", Some(
                            ui::button("setup-discord", ui::Variant::Default).label("Set up Discord")
                                .on_click(cx.listener(|_, _, _, cx| cx.emit(Navigate(Screen::FirstRun))))
                                .into_any_element()))
                    } else {
                        ("No meetings yet", "Use /join in a Discord voice channel. Parley posts notes when the call ends.", None)
                    };
                    ui::empty_state("meetings", title, body, action).into_any_element()
                };
                screen.child(ui::scroll_page("empty-meetings").child(empty).overflow_y_scrollbar())
            })
            .when(!self.entries.is_empty(), |screen| screen.child(
                div().flex_1().min_h_0().relative().flex().flex_col()
                    .child(list(self.list.clone(), cx.processor(|view, index, window, cx| view.entry(index, window, cx)))
                        .flex_1().min_h_0().pl(px(inset)).pr(px(inset + theme::SCROLL_GUTTER)).pb(px(theme::SPACE_6)))
                    .vertical_scrollbar(&self.list),
            ))
    }
}

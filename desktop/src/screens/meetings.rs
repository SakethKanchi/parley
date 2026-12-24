pub(super) mod row;

use gpui::{
    AnyElement, Context, ElementId, EventEmitter, FocusHandle, ListAlignment, ListState, Render,
    Role, SharedString, Task, WeakEntity, Window, div, list, prelude::*, px,
};

use gpui_component::{notification::Notification, scroll::ScrollableElement};
use web_api::ops::{self, DayGroup};

use crate::{AppData, actions::Id, meeting_rows::MeetingHistory, shell::split, theme, ui};

use super::{Navigate, Screen, meeting::Meeting};

pub struct Meetings {
    data: AppData,
    history: MeetingHistory,
    channel: Option<SharedString>,
    entries: Vec<Entry>,
    list: ListState,
    load: Option<Task<()>>,
    row_work: Option<WeakEntity<Meeting>>,
    pub(crate) selection_focus: FocusHandle,
    loaded: bool,
    failed: bool,
    selected: Option<i64>,
    open: Option<i64>,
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
            load: None,
            row_work: None,
            selection_focus: cx.focus_handle(),
            loaded: false,
            failed: false,
            selected: None,
            open: None,
        };
        screen.refresh(cx);
        screen
    }

    pub(crate) fn set_open(&mut self, route: Screen, cx: &mut Context<Self>) {
        let open = match route {
            Screen::Meeting(id) => Some(id),
            _ => None,
        };
        if self.open != open {
            self.open = open;
            if open.is_some() {
                self.selected = open;
            }
            cx.notify();
        }
    }

    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        let Some(guild) = self.data.guild_id.clone().filter(|_| self.load.is_none()) else {
            return;
        };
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
        self.load = Some(cx.spawn(async move |view, cx| {
            let result = task.await;
            let _ = view.update(cx, |view, cx| {
                view.load = None;
                view.loaded = true;
                view.failed = result.is_err();
                if let Ok(history) = result
                    && history != view.history
                {
                    let position = view.selection_position();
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
                    view.restore_selection(position);
                }
                cx.notify();
            });
        }));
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
            .reset_with_uniform_height(self.entries.len(), px(theme::MEETING_ROW_HEIGHT));
        if preserve_scroll && top.item_ix < self.entries.len() {
            self.list.scroll_to(top);
        }
    }

    fn row_ids(&self) -> impl Iterator<Item = i64> {
        self.entries.iter().filter_map(|entry| match *entry {
            Entry::Row { index, .. } => Some(self.history.rows[index].id),
            Entry::Heading(..) => None,
        })
    }

    fn selection_position(&self) -> Option<usize> {
        let selected = self.selected?;
        self.row_ids().position(|id| id == selected)
    }

    fn restore_selection(&mut self, position: Option<usize>) {
        let selected = ui::keep_selection(self.row_ids(), self.selected, position);
        self.selected = selected;
    }

    fn selected_row(&self) -> Option<&crate::meeting_rows::MeetingRow> {
        self.entries.iter().find_map(|entry| {
            let Entry::Row { index, .. } = *entry else {
                return None;
            };
            let row = &self.history.rows[index];
            (Some(row.id) == self.selected).then_some(row)
        })
    }

    pub(crate) fn action_available(&self, id: Id) -> bool {
        match id {
            Id::Next | Id::Previous => !self.entries.is_empty(),
            Id::Open | Id::OpenMeeting | Id::Export => self.selected_row().is_some(),
            Id::Merge | Id::DeleteMeeting => {
                self.selected_row().is_some_and(|row| !row.status.active)
            }
            _ => false,
        }
    }

    pub(crate) fn run_action(&mut self, id: Id, window: &mut Window, cx: &mut Context<Self>) {
        if !self.action_available(id) {
            return;
        }
        if !matches!(id, Id::Next | Id::Previous) {
            if let Some(row) = self.selected_row() {
                self.perform_row_action(row.id, id, window, cx);
            }
            return;
        }
        let rows = self
            .entries
            .iter()
            .enumerate()
            .filter_map(|(position, entry)| {
                let Entry::Row { index, .. } = *entry else {
                    return None;
                };
                Some((position, self.history.rows[index].id))
            });
        if let Some((position, id)) = ui::move_selection(rows, self.selected, id == Id::Next) {
            self.selected = Some(id);
            self.selection_focus.focus(window, cx);
            self.list.scroll_to_reveal_item(position);
            cx.notify();
        }
    }

    fn perform_row_action(
        &mut self,
        id: i64,
        action: Id,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self
            .row_work
            .as_ref()
            .and_then(WeakEntity::upgrade)
            .is_some()
        {
            ui::notify(
                Some(window.window_handle()),
                Notification::warning("Finish the current action first."),
                cx,
            );
        } else if matches!(action, Id::Open | Id::OpenMeeting) {
            self.selected = Some(id);
            cx.emit(Navigate(Screen::Meeting(id)));
        } else {
            let list = cx.weak_entity();
            self.row_work = Some(Meeting::open_row_action(
                self.data.clone(),
                id,
                action,
                window,
                cx,
                move |deleted, cx| {
                    let _ = list.update(cx, |list, cx| {
                        list.load = None;
                        if let Some(id) = deleted {
                            list.remove_row(id);
                            if list.open == Some(id) {
                                cx.emit(Navigate(Screen::Meetings));
                            }
                            cx.notify();
                        }
                        list.refresh(cx);
                    });
                },
            ));
        }
    }

    fn remove_row(&mut self, id: i64) {
        let mut top = self.list.logical_scroll_top();
        let position = self.selection_position();
        if let Some((position, first, last)) =
            self.entries
                .iter()
                .enumerate()
                .find_map(|(position, entry)| {
                    let Entry::Row { index, first, last } = *entry else {
                        return None;
                    };
                    (self.history.rows[index].id == id).then_some((position, first, last))
                })
        {
            let removed_above = usize::from(position < top.item_ix)
                + usize::from(first && last && position.saturating_sub(1) < top.item_ix);
            if position == top.item_ix
                || (first && last && position.saturating_sub(1) == top.item_ix)
            {
                top.offset_in_item = px(0.);
            }
            top.item_ix = top.item_ix.saturating_sub(removed_above);
        }
        self.history.rows.retain(|row| row.id != id);
        self.rebuild_entries(false);
        self.restore_selection(position);
        if !self.entries.is_empty() {
            top.item_ix = top.item_ix.min(self.entries.len() - 1);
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
                    let position = view.selection_position();
                    view.channel = id.clone();
                    view.rebuild_entries(false);
                    view.restore_selection(position);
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
                let viewport = window.viewport_size().width;
                let split = split::meetings_visible(viewport);
                let wide = !split && viewport >= px(theme::WIDE);
                let open = self.open == Some(id);
                let row = row::render(record, first, last, wide, split, open)
                    .debug_selector(|| record.title.to_string())
                    .on_click(cx.listener(move |view, _, window, cx| {
                        view.perform_row_action(id, Id::OpenMeeting, window, cx);
                    }));
                let mut actions = vec![
                    ui::RowAction::new(Id::OpenMeeting),
                    ui::RowAction::new(Id::Export),
                ];
                actions.extend([Id::Merge, Id::DeleteMeeting].map(|id| ui::RowAction {
                    disabled: record.status.active,
                    ..ui::RowAction::new(id)
                }));
                let view = cx.weak_entity();
                ui::row_actions(
                    row,
                    (id, record.title.clone()),
                    self.selected == Some(id),
                    actions,
                    &self.selection_focus,
                    ui::StripPlacement::Meeting { wide, split, open },
                    move |action, window, cx| {
                        let _ = view.update(cx, |view, cx| {
                            view.perform_row_action(id, action, window, cx)
                        });
                    },
                )
                .into_any_element()
            }
        }
    }
}

impl EventEmitter<Navigate> for Meetings {}

impl Render for Meetings {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let inset = if split::meetings_visible(window.viewport_size().width) {
            theme::SPACE_3
        } else {
            theme::CONTENT_INSET
        };
        div().id("meetings-view").debug_selector(|| "meetings-view".into()).track_focus(&self.selection_focus).flex().flex_col().size_full().min_h_0()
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
                let empty = if !self.loaded && self.load.is_some() {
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

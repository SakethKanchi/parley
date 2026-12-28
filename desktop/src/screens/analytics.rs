mod model;
mod panels;

use chrono::Local;
use gpui::{
    AnyElement, Context, EventEmitter, IntoElement, Render, Task, Window, div, prelude::*, px,
};

use gpui_component::scroll::ScrollableElement;

use crate::{AppData, theme, ui};

use self::model::Report;
use super::{Navigate, Screen};

pub struct Analytics {
    data: AppData,
    state: State,
    daily_counts: bool,
    load: Option<Task<()>>,
}

enum State {
    NoGuild,
    Loading,
    Failed,
    Ready(Box<Report>),
}

impl Analytics {
    pub fn new(data: AppData, _route: Screen, cx: &mut Context<Self>) -> Self {
        let mut screen = Self {
            data,
            state: State::NoGuild,
            daily_counts: false,
            load: None,
        };
        screen.reload(cx);
        screen
    }

    fn reload(&mut self, cx: &mut Context<Self>) {
        let Some(guild) = self.data.guild_id.clone() else {
            return;
        };
        self.state = State::Loading;
        let store = self.data.store.clone();
        let task = self
            .data
            .tokio
            .spawn_blocking(move || Report::load(&store, &guild, Local::now().date_naive()));
        self.load = Some(cx.spawn(async move |view, cx| {
            let state = match task.await {
                Ok(Ok(report)) => State::Ready(Box::new(report)),
                _ => State::Failed,
            };
            let _ = view.update(cx, |view, cx| {
                view.state = state;
                cx.notify();
            });
        }));
        cx.notify();
    }
}

impl EventEmitter<Navigate> for Analytics {}

impl Render for Analytics {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let wide = window.viewport_size().width >= px(theme::COMPACT);
        let content: AnyElement = match &self.state {
            State::NoGuild => ui::empty_state(
                "analytics",
                "No Discord server yet",
                "Invite the bot to a Discord server to start recording meetings.",
                None,
            )
            .into_any_element(),
            State::Loading => ui::loading("analytics", "Fetching analytics", 5).into_any_element(),
            State::Failed => ui::empty_state(
                "analytics",
                "Could not load analytics",
                "Try loading the report again.",
                Some(
                    ui::button("retry-analytics", ui::Variant::Default)
                        .label("Retry")
                        .on_click(cx.listener(|view, _, _, cx| view.reload(cx)))
                        .into_any_element(),
                ),
            )
            .into_any_element(),
            State::Ready(report) => div()
                .flex()
                .flex_col()
                .gap(px(if wide { theme::SPACE_6 } else { theme::SPACE_4 }))
                .child(panels::summary(report))
                .child(panels::timeline(report, wide, self.daily_counts, cx))
                .child(panels::people(report, wide))
                .into_any_element(),
        };
        ui::scroll_page("analytics-scroll")
            .child(content)
            .overflow_y_scrollbar()
    }
}

#[cfg(test)]
mod tests;

mod model;
mod panels;

use chrono::Local;
use gpui::{
    AnyElement, Context, EventEmitter, IntoElement, Render, Role, Task, Window, div, prelude::*,
    px, rgb,
};

use crate::{AppData, theme};

use self::model::Report;
use super::{Navigate, Screen, button, coming, heading};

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
        let title = div()
            .child(heading("Analytics"))
            .when(self.data.guild_id.is_some(), |title| {
                title.child(
                    div()
                        .mt(px(theme::SPACE_1))
                        .text_color(rgb(theme::SECONDARY))
                        .child("How this server meets"),
                )
            });
        let wide = window.viewport_size().width >= px(980.);
        let content: AnyElement = match &self.state {
            State::NoGuild => coming(
                "No Discord server yet",
                "Invite the bot to a Discord server to start recording meetings.",
            )
            .into_any_element(),
            State::Loading => div()
                .id("analytics-loading")
                .role(Role::Status)
                .text_color(rgb(theme::SECONDARY))
                .child("Loading analytics…")
                .into_any_element(),
            State::Failed => theme::panel()
                .flex()
                .items_center()
                .gap(px(theme::SPACE_3))
                .p(px(theme::SPACE_4))
                .child(
                    div()
                        .id("analytics-error")
                        .role(Role::Alert)
                        .child("Could not load analytics."),
                )
                .child(
                    button("retry-analytics", "Retry analytics")
                        .rounded(px(theme::CONTROL))
                        .border_color(rgb(theme::CONTROL_EDGE))
                        .px(px(theme::SPACE_3))
                        .py(px(theme::SPACE_1))
                        .child("Retry")
                        .on_click(cx.listener(|view, _, _, cx| view.reload(cx))),
                )
                .into_any_element(),
            State::Ready(report) => div()
                .flex()
                .flex_col()
                .gap(px(theme::SPACE_6))
                .child(panels::summary(report, wide))
                .child(panels::timeline(report, self.daily_counts, cx))
                .child(
                    div()
                        .flex()
                        .items_start()
                        .gap(px(theme::SPACE_6))
                        .when(window.viewport_size().width < px(1240.), |sections| {
                            sections.flex_col()
                        })
                        .child(panels::talk_time(report, wide).w_full().min_w_0().flex_1())
                        .child(panels::participation(report).w_full().min_w_0().flex_1()),
                )
                .into_any_element(),
        };
        div()
            .id("analytics-scroll")
            .size_full()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(theme::SPACE_6))
            .child(title)
            .child(content)
    }
}

#[cfg(test)]
mod tests;

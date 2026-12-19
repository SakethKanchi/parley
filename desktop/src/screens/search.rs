mod results;

use gpui::{
    Context, Div, Entity, EventEmitter, Render, Role, Subscription, Task, Window, div, prelude::*,
    px, rgb,
};
use gpui_component::{
    button::{Button, ButtonVariants},
    input::{Input, InputEvent, InputState},
};
use store::SEARCH_LIMIT;
use web_api::ops;

use crate::{AppData, icons::icon, theme};

use super::{Navigate, Screen, coming, heading};

pub struct Search {
    data: AppData,
    input: Option<(Entity<InputState>, Subscription)>,
    state: State,
    pending: Option<Task<()>>,
}

enum State {
    Empty,
    Loading,
    Failed(&'static str),
    Results(Vec<results::Group>),
}

impl Search {
    pub fn new(data: AppData, _route: Screen, _cx: &mut Context<Self>) -> Self {
        Self {
            data,
            input: None,
            state: State::Empty,
            pending: None,
        }
    }

    fn submit(&mut self, cx: &mut Context<Self>) {
        let (Some(guild), Some((input, _))) = (&self.data.guild_id, &self.input) else {
            return;
        };
        self.pending = None;
        let value = input.read(cx).value();
        let query = value.trim();
        if query.is_empty() {
            self.state = State::Empty;
        } else if !ops::valid_search_query(query) {
            self.state =
                State::Failed("Enter a word or number to search this server’s transcripts.");
        } else {
            self.state = State::Loading;
            let state = self.data.state.clone();
            let guild = guild.to_string();
            let query = query.to_owned();
            let task = self.data.spawn(async move {
                ops::search_transcripts(&state, guild, query, true)
                    .await
                    .map(|hits| {
                        ops::group_search_hits(hits)
                            .into_iter()
                            .map(results::Group::from)
                            .collect()
                    })
            });
            self.pending = Some(cx.spawn(async move |view, cx| {
                let state = match task.await {
                    Ok(Ok(groups)) => State::Results(groups),
                    _ => State::Failed("Search is unavailable. Try again."),
                };
                let _ = view.update(cx, |view, cx| {
                    view.state = state;
                    cx.notify();
                });
            }));
        }
        cx.notify();
    }

    fn body(&self, cx: &Context<Self>) -> Div {
        let (id, message) = match &self.state {
            State::Empty => (
                "search-empty",
                "Enter a word or phrase to search this server’s transcripts.",
            ),
            State::Loading => ("search-loading", "Searching transcripts…"),
            State::Failed(message) => ("search-error", *message),
            State::Results(groups) if groups.is_empty() => (
                "search-no-results",
                "No matching transcript lines. Try a shorter phrase.",
            ),
            State::Results(groups) => {
                let count: usize = groups.iter().map(|group| group.lines.len()).sum();
                let status = if count >= SEARCH_LIMIT {
                    format!("Showing the first {count} results. Add a word to narrow them.")
                } else {
                    format!("{count} {}", if count == 1 { "result" } else { "results" })
                };
                return div()
                    .flex()
                    .flex_col()
                    .gap(px(theme::SPACE_4))
                    .child(
                        theme::META
                            .style(div().id("search-count").role(Role::Status))
                            .text_right()
                            .text_color(rgb(theme::MUTED))
                            .child(status),
                    )
                    .children(groups.iter().map(|group| results::render(group, cx)));
            }
        };
        div().child(
            div()
                .id(id)
                .role(if matches!(self.state, State::Failed(_)) {
                    Role::Alert
                } else {
                    Role::Status
                })
                .text_color(rgb(theme::SECONDARY))
                .child(message),
        )
    }
}

#[cfg(test)]
mod tests;

impl EventEmitter<Navigate> for Search {}

impl Render for Search {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let screen = div()
            .id("search-scroll")
            .size_full()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(theme::SPACE_6))
            .child(heading("Search"));
        if self.data.guild_id.is_none() {
            return screen.child(coming(
                "No Discord server yet",
                "Invite the bot to a Discord server to start recording meetings.",
            ));
        }
        if self.input.is_none() {
            let input =
                cx.new(|cx| InputState::new(window, cx).placeholder("Search words or phrases…"));
            let submit = cx.subscribe(&input, |view, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    view.submit(cx);
                }
            });
            input.update(cx, |state, cx| state.focus(window, cx));
            self.input = Some((input, submit));
        }
        let (input, _) = self.input.as_ref().unwrap();
        let form = div()
            .flex()
            .items_center()
            .gap(px(theme::SPACE_2))
            .child(
                div().flex_1().min_w_0().child(
                    Input::new(input)
                        .role(Role::SearchInput)
                        .aria_label("Search this server’s transcripts")
                        .prefix(icon("search", 16., theme::MUTED))
                        .bg(rgb(theme::RAIL)),
                ),
            )
            .child(
                Button::new("submit-search")
                    .label("Search")
                    .primary()
                    .on_click(cx.listener(|view, _, _, cx| view.submit(cx))),
            );
        let wide = window.viewport_size().width >= px(1060.);
        screen.child(div().flex().items_start().gap(px(theme::SPACE_6))
            .when(!wide, |layout| layout.flex_col())
            .child(div().w_full().flex_1().min_w_0().flex().flex_col().gap(px(theme::SPACE_3))
                .child(form).child(self.body(cx)))
            .child(theme::panel().w(px(208.)).flex_shrink_0().p(px(theme::SPACE_4))
                .when(!wide, |tips| tips.w_full())
                .child(theme::TITLE.style(div().id("search-tips").role(Role::Heading).aria_level(2)).child("Search tips"))
                .child(div().mt(px(theme::SPACE_2)).text_color(rgb(theme::SECONDARY))
                    .child("Start with one distinctive word. Add more words in the order they were spoken to narrow the results."))))
    }
}

use gpui::{
    Context, Div, Entity, IntoElement, Render, Role, SharedString, Window, div, prelude::*, px, rgb,
};
use gpui_component::{
    Disableable,
    button::{Button, ButtonVariants},
    input::{Input, InputContentType, InputEvent, InputState},
};

use crate::{icons::icon, screens::heading, secrets::KeychainUnavailable, theme};

use super::{CONNECTION_ERROR, FirstRun, Form, Step, discord_invite_url};

const PORTAL: &str = "https://discord.com/developers/applications";

impl Render for FirstRun {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let active = self.step;
        let mut create = column();
        if active == Step::Create {
            create = create
                .child(copy("Create a new application, open its Bot tab, and copy the bot token. Parley needs no privileged gateway intents, so leave all three intent toggles off."))
                .child(actions()
                    .child(Button::new("setup-portal").label("Open Discord Developer Portal")
                        .on_click(|_, _, cx| cx.open_url(PORTAL)))
                    .child(Button::new("setup-continue").primary().label("Continue to credentials")
                        .on_click(cx.listener(|setup, _, _, cx| setup.show(Step::Credentials, cx)))));
        } else {
            create = create.child(
                actions().child(
                    Button::new("setup-review")
                        .ghost()
                        .label("Review application instructions")
                        .disabled(self.busy)
                        .on_click(cx.listener(|setup, _, _, cx| setup.show(Step::Create, cx))),
                ),
            );
        }
        let credentials = match active {
            Step::Credentials => self.credentials_view(window, cx),
            Step::Invite => actions().child(
                Button::new("setup-edit")
                    .ghost()
                    .label("Edit credentials")
                    .disabled(self.busy)
                    .on_click(cx.listener(|setup, _, _, cx| setup.show(Step::Credentials, cx))),
            ),
            Step::Create => div(),
        };
        let invite = if active == Step::Invite {
            self.invite_view(cx)
        } else {
            div()
        };

        div()
            .id("discord-setup")
            .size_full()
            .overflow_y_scroll()
            .flex()
            .justify_center()
            .child(
                div()
                    .w_full()
                    .max_w(px(672.))
                    .pb(px(theme::SPACE_8))
                    .flex()
                    .flex_col()
                    .gap(px(theme::SPACE_6))
                    .child(
                        column()
                            .child(theme::wordmark())
                            .child(heading("Connect your Discord bot"))
                            .child(copy("Link your Discord application to record and transcribe meetings from voice channels.")),
                    )
                    .when(active != Step::Invite && self.issue.is_none() && cx.has_global::<KeychainUnavailable>(), |content| {
                        content.child(alert(store::Error::SecretStoreUnavailable.to_string(), "setup-keychain-error"))
                    })
                    .child(
                        theme::panel().id("setup-steps").role(Role::List).aria_label("Setup steps")
                            .child(step(1, "Create an application in the Discord Developer Portal", active, Step::Create, create))
                            .child(step(2, "Enter your credentials", active, Step::Credentials, credentials))
                            .child(step(3, "Invite the bot to your server", active, Step::Invite, invite)),
                    ),
            )
    }
}

impl FirstRun {
    fn credentials_view(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let form = self.form.get_or_insert_with(|| {
            let token = cx.new(|cx| InputState::new(window, cx).masked(true));
            let client_id =
                cx.new(|cx| InputState::new(window, cx).default_value(self.client_id.clone()));
            let enter = |setup: &mut FirstRun,
                         _: &Entity<InputState>,
                         event: &InputEvent,
                         window: &mut Window,
                         cx: &mut Context<FirstRun>| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    setup.save(window, cx);
                }
            };
            let subscriptions = [
                cx.subscribe_in(&token, window, enter),
                cx.subscribe_in(&client_id, window, enter),
            ];
            Form {
                token,
                client_id,
                _subscriptions: subscriptions,
            }
        });
        column()
            .child(copy("Find the Application ID under General Information. Parley stores your bot token in your system keychain."))
            .child(field(
                "Bot token",
                Input::new(&form.token).id("setup-token").aria_label("Bot token")
                    .content_type(InputContentType::Password).disabled(self.busy),
            ).when(self.token_set, |field| field.child(copy("Token is set. Leave blank to keep it."))))
            .child(field(
                "Application ID",
                Input::new(&form.client_id).id("setup-client-id").aria_label("Application ID").disabled(self.busy),
            ))
            .children(self.issue.clone().map(|issue| alert(issue, "setup-form-error")))
            .child(actions()
                .child(Button::new("setup-connect").primary().label("Connect to Discord").disabled(self.busy)
                    .on_click(cx.listener(FirstRun::save_click)))
                .when(self.busy, |row| row.child(div().id("setup-connecting").role(Role::Status)
                    .text_color(rgb(theme::SECONDARY)).child("Connecting to Discord…")))
                .when(self.token_set && discord_invite_url(&self.client_id).is_some(), |row| row
                    .child(Button::new("setup-back-to-invite").label("Back to invite").disabled(self.busy)
                        .on_click(cx.listener(|setup, _, _, cx| setup.show(Step::Invite, cx))))))
    }

    fn save_click(&mut self, _: &gpui::ClickEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.save(window, cx);
    }

    fn invite_view(&self, cx: &Context<Self>) -> Div {
        let bot = self.data.state.bot.as_ref();
        let status = bot.map_or(serde_json::Value::Null, |bot| bot.status());
        let connected = status["connected"] == true;
        let failed = status["state"] == "error";
        let issue = self
            .issue
            .clone()
            .or_else(|| failed.then(|| CONNECTION_ERROR.into()));
        let message: SharedString = if connected {
            match status["user"]["tag"].as_str() {
                Some(tag) => format!("Connected to Discord as {tag}.").into(),
                None => "Connected to Discord.".into(),
            }
        } else if status["state"] == "starting" {
            "Connecting… registering slash commands".into()
        } else {
            "The bot is not connected. Edit your credentials to try again.".into()
        };
        let mut guilds = if connected {
            bot.map_or_else(Vec::new, |bot| bot.guilds())
        } else {
            Vec::new()
        };
        guilds.sort_unstable_by(|a, b| (&a.name, &a.id).cmp(&(&b.name, &b.id)));
        column()
            .child(copy("Choose a server you manage. The invite requests the bot and applications.commands scopes."))
            .child(copy("Permissions: View Channels, Connect, Speak, Use Voice Activity, Send Messages, Embed Links, Create Public Threads, and Send Messages in Threads."))
            .when(issue.is_none() || connected, |panel| {
                panel.child(div().id("setup-bot-status").role(Role::Status).child(message))
            })
            .children(issue.map(|issue| alert(issue, "setup-invite-error")))
            .when(connected, |panel| {
                if guilds.is_empty() {
                    panel.child(copy("The bot is not in any servers yet."))
                } else {
                    panel.child(
                        div().id("setup-guilds").role(Role::List).aria_label("Connected servers")
                            .flex().flex_col().gap(px(theme::SPACE_1))
                            .child(theme::TITLE.style(div()).child("Connected servers"))
                            .children(guilds.into_iter().map(|guild| {
                                div().id(SharedString::from(format!("setup-guild-{}", guild.id))).role(Role::ListItem)
                                    .text_color(rgb(theme::SECONDARY))
                                    .child(if guild.name.is_empty() { guild.id } else { guild.name })
                            })),
                    )
                }
            })
            .child(actions()
                .children(discord_invite_url(&self.client_id).map(|url| {
                    Button::new("setup-open-invite").primary().label("Open Discord invite")
                        .on_click(move |_, _, cx| cx.open_url(&url))
                }))
                .child(Button::new("setup-done").label("Done").disabled(self.busy)
                    .on_click(cx.listener(|setup, _, _, cx| setup.finish(cx)))))
    }
}

fn column() -> Div {
    div().flex().flex_col().gap(px(theme::SPACE_3))
}

fn copy(text: &'static str) -> Div {
    div().text_color(rgb(theme::SECONDARY)).child(text)
}

fn actions() -> Div {
    div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(theme::SPACE_3))
}

fn field(label: &'static str, input: Input) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(theme::SPACE_1))
        .child(label)
        .child(input.bg(rgb(theme::RAIL)))
}

fn alert(message: impl Into<SharedString>, id: &'static str) -> impl IntoElement {
    div()
        .id(id)
        .role(Role::Alert)
        .flex()
        .items_start()
        .gap(px(theme::SPACE_2))
        .p(px(theme::SPACE_3))
        .rounded(px(theme::CONTROL))
        .border_1()
        .border_color(rgb(theme::RECORD_RED).opacity(0.55))
        .bg(rgb(theme::RECORD_RED).opacity(0.08))
        .child(icon("warning", 16., theme::RECORD_RED))
        .child(message.into())
}

fn step(
    number: usize,
    title: &'static str,
    active: Step,
    this: Step,
    body: Div,
) -> impl IntoElement {
    let current = active == this;
    div()
        .id(("setup-step", number))
        .role(Role::ListItem)
        .when(current, |row| row.aria_description("Current step"))
        .flex()
        .items_start()
        .gap(px(theme::SPACE_4))
        .px(px(theme::SPACE_6))
        .py(px(theme::SPACE_4))
        .when(number > 1, |row| {
            row.border_t_1().border_color(rgb(theme::RULE))
        })
        .child(
            theme::META
                .style(div())
                .size(px(28.))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .border_1()
                .border_color(rgb(if current {
                    theme::AMBER
                } else {
                    theme::CONTROL_EDGE
                }))
                .bg(rgb(if current { theme::AMBER } else { theme::RAIL }))
                .text_color(rgb(if current {
                    theme::ON_AMBER
                } else {
                    theme::SECONDARY
                }))
                .child(number.to_string()),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .child(
                    theme::TITLE
                        .style(
                            div()
                                .id(("setup-heading", number))
                                .role(Role::Heading)
                                .aria_level(2),
                        )
                        .child(title),
                )
                .child(body.when(current, |body| body.mt(px(theme::SPACE_2)))),
        )
}

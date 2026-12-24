use gpui::{Context, Div, Window, div, prelude::*, px, rgb};
use gpui_component::{Disableable, switch::Switch};
use serde_json::json;
use web_api::{
    ops,
    updates::{Frequency, VERSION},
};

use crate::{screens::op_error, theme, ui};

use super::{Section, Settings, forms::*};

pub(super) struct DeliveryForm {
    channel: ChoiceState,
    no_channels: bool,
    thread: bool,
}

pub(super) struct UpdateForm {
    frequency: ChoiceState,
}

impl Settings {
    pub(super) fn delivery_view(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        if self.delivery.is_none() {
            let saved = self.saved_config();
            let mut channels = ops::guild_text_channels(&self.data.state, &saved.guild_id);
            channels.sort_unstable_by(|a, b| (&a.name, &a.id).cmp(&(&b.name, &b.id)));
            let no_channels = channels.is_empty();
            let selected = saved.notes_channel_id.as_deref().unwrap_or_default();
            let mut items = vec![Choice::new("", "Meeting’s own channel")];
            if !selected.is_empty() && !channels.iter().any(|channel| channel.id == selected) {
                items.push(Choice::new(
                    selected.to_owned(),
                    "Current channel (not listed)",
                ));
            }
            items.extend(
                channels
                    .into_iter()
                    .map(|channel| Choice::new(channel.id, format!("#{}", channel.name))),
            );
            self.delivery = Some(DeliveryForm {
                channel: choices(items, Some(selected), true, window, cx),
                no_channels,
                thread: saved.use_thread.unwrap_or(true),
            });
        }
        let form = self.delivery.as_ref().unwrap();
        let busy = self.busy.is_some();
        group()
            .child(choice_field(
                "delivery-channel",
                "Post notes to",
                "Choose a text channel, or use the meeting’s own channel.",
                &form.channel,
                busy,
            ))
            .when(form.no_channels, |panel| {
                panel.child(
                    actions()
                        .child(secondary("No text channels are listed."))
                        .child(
                            ui::button("delivery-connection", ui::Variant::Quiet)
                                .label("Open Connection")
                                .on_click(
                                    cx.listener(|view, _, _, cx| {
                                        view.show(Section::Connection, cx)
                                    }),
                                ),
                        )
                        .child(
                            ui::button("refresh-delivery-channels", ui::Variant::Quiet)
                                .label("Reload channels")
                                .disabled(busy)
                                .on_click(cx.listener(|view, _, _, cx| {
                                    view.delivery = None;
                                    cx.notify();
                                })),
                        ),
                )
            })
            .child(row(
                stack()
                    .flex_1()
                    .child("Post notes in a thread")
                    .child(ui::meta(
                        "Keep notes for each meeting together in their own thread.",
                    )),
                Switch::new("delivery-thread")
                    .accessibility_label("Post notes in a thread")
                    .checked(form.thread)
                    .disabled(busy)
                    .on_change(cx.listener(|view, enabled, _, cx| {
                        view.delivery.as_mut().unwrap().thread = *enabled;
                        cx.notify();
                    })),
            ))
            .child(
                save_actions().child(
                    ui::button("save-delivery", ui::Variant::Primary)
                        .label("Save delivery")
                        .disabled(busy)
                        .on_click(cx.listener(|view, _, _, cx| {
                            let form = view.delivery.as_ref().unwrap();
                            let channel = selected(&form.channel, cx);
                            let channel = (!channel.is_empty()).then_some(channel);
                            view.save_guild(
                                json!({"notesChannelId": channel, "useThread": form.thread}),
                                "Delivery settings saved.",
                                |_| {},
                                cx,
                            );
                        })),
                ),
            )
    }

    pub(super) fn recording_view(&mut self, cx: &mut Context<Self>) -> Div {
        let current = self
            .auto_join
            .unwrap_or_else(|| self.saved_config().auto_join.unwrap_or(true));
        let busy = self.busy.is_some();
        group()
            .child(row(
                stack().flex_1().child("Auto-join voice").child(ui::meta(
                    "Start recording when two or more people are in a voice channel.",
                )),
                Switch::new("recording-auto-join")
                    .accessibility_label("Auto-join voice")
                    .checked(current)
                    .disabled(busy)
                    .on_change(cx.listener(|view, enabled, _, cx| {
                        view.auto_join = Some(*enabled);
                        cx.notify();
                    })),
            ))
            .child(
                save_actions().child(
                    ui::button("save-recording", ui::Variant::Primary)
                        .label("Save recording")
                        .disabled(busy)
                        .on_click(cx.listener(move |view, _, _, cx| {
                            view.save_guild(
                                json!({"autoJoin": current}),
                                "Recording settings saved.",
                                |view| view.auto_join = None,
                                cx,
                            );
                        })),
                ),
            )
    }

    pub(super) fn updates_view(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let updates = &self.data.state.updates;
        let busy = self.busy.is_some();
        let form = self.updates.get_or_insert_with(|| UpdateForm {
            frequency: choices(
                Frequency::ALL
                    .into_iter()
                    .map(|item| Choice::new(item.slug(), item.label()))
                    .collect(),
                Some(updates.frequency().slug()),
                false,
                window,
                cx,
            ),
        });
        group()
            .child(
                actions()
                    .gap(px(theme::SPACE_6))
                    .child(
                        stack()
                            .child(ui::section("Current version"))
                            .child(theme::BODY.style(div()).child(format!("v{VERSION}"))),
                    )
                    .child(stack().child(ui::section("Latest release")).child(
                        match updates.latest() {
                            Some(release) => div().child(format!("v{}", release.version)),
                            None => secondary("Not known yet"),
                        },
                    )),
            )
            .child(
                actions()
                    .child(
                        ui::button("check-updates", ui::Variant::Default)
                            .label("Check now")
                            .disabled(busy)
                            .on_click(cx.listener(|view, _, _, cx| {
                                let state = view.data.state.clone();
                                view.run(
                                    cx,
                                    async move {
                                        ops::check_for_updates(&state).await.map_err(op_error)
                                    },
                                    |_, ()| Ok("Release check complete.".into()),
                                );
                            })),
                    )
                    .children(updates.latest().map(|release| {
                        let url = release.url();
                        ui::button("release-notes", ui::Variant::Quiet)
                            .label("View release")
                            .on_click(move |_, _, cx| cx.open_url(&url))
                    })),
            )
            .child(choice_field(
                "update-frequency",
                "Check for releases",
                "Choose how often Parley checks automatically.",
                &form.frequency,
                busy,
            ))
            .child(
                save_actions().child(
                    ui::button("save-updates", ui::Variant::Primary)
                        .label("Save update settings")
                        .disabled(busy)
                        .on_click(cx.listener(|view, _, _, cx| {
                            let form = view.updates.as_ref().unwrap();
                            let Some(frequency) = Frequency::parse(selected(&form.frequency, cx))
                            else {
                                return;
                            };
                            let state = view.data.state.clone();
                            view.run(
                                cx,
                                async move {
                                    ops::save_update_check(state, frequency)
                                        .await
                                        .map_err(op_error)
                                },
                                |_, ()| Ok("Update settings saved.".into()),
                            );
                        })),
                ),
            )
    }

    pub(super) fn member_dashboard(&self) -> Div {
        ui::empty_state(
            "icons/users.svg",
            "Member dashboard is unavailable",
            "This install does not currently host a dashboard for server members.",
            None,
        )
    }

    pub(super) fn load_commands(&mut self, cx: &mut Context<Self>) {
        let Some(guild) = self.data.guild_id.as_ref() else {
            return;
        };
        let store = self.data.store.clone();
        let guild = guild.clone();
        self.commands = None;
        let task = cx.background_spawn(async move { store.list_custom_commands(&guild) });
        cx.spawn(async move |view, cx| {
            let result = task
                .await
                .map_err(|_| "Could not load custom commands.".into());
            let _ = view.update(cx, |view, cx| {
                view.commands = Some(result);
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn commands_view(&self) -> Div {
        group()
            .child(ui::callout(
                "commands-help",
                "To add, edit, or remove commands, open Settings → Commands in the web dashboard.",
                ui::Severity::Info,
            ))
            .child(match &self.commands {
                None => div().child(ui::loading("icons/terminal.svg", "Fetching commands", 3)),
                Some(Err(error)) => div().child(ui::callout(
                    "commands-error",
                    error.clone(),
                    ui::Severity::Error,
                )),
                Some(Ok(commands)) if commands.is_empty() => ui::empty_state(
                    "icons/terminal.svg",
                    "No custom commands",
                    "Add commands in the web dashboard.",
                    None,
                ),
                Some(Ok(commands)) => stack().children(commands.iter().map(|command| {
                    stack()
                        .border_t_1()
                        .border_color(rgb(theme::RULE))
                        .py(px(theme::SPACE_2))
                        .child(ui::section(format!("/{}", command.spec.name)))
                        .child(secondary(command.spec.description.clone()))
                })),
            })
    }
}

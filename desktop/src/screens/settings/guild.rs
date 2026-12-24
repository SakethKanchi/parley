use gpui::{Context, Div, Window, div, prelude::*, px, rgb};
use gpui_component::{Disableable, checkbox::Checkbox, switch::Switch};
use serde_json::json;
use store::config::GuildConfig;
use web_api::{
    Channel, ops,
    updates::{Frequency, VERSION},
};

use crate::{screens::op_error, theme, ui};

use super::{Section, Settings, forms::*};

pub(super) struct DeliveryForm {
    channel: ChoiceState,
    no_channels: bool,
    thread: bool,
}

pub(super) struct RecordingForm {
    auto_join: bool,
    /// Voice channels, each with whether auto-join skips it.
    channels: Vec<(Channel, bool)>,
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
        if self.recording.is_none() {
            let saved = self.saved_config();
            self.recording = Some(RecordingForm {
                auto_join: saved.auto_join.unwrap_or(true),
                channels: ops::auto_join_channels(&self.data.state, saved),
            });
        }
        let form = self.recording.as_ref().unwrap();
        let busy = self.busy.is_some();
        group()
            .child(row(
                stack().flex_1().child("Auto-join voice").child(ui::meta(
                    "Start recording when two or more people are in a voice channel.",
                )),
                div().debug_selector(|| "recording-auto-join".into()).child(
                    Switch::new("recording-auto-join")
                        .accessibility_label("Auto-join voice")
                        .checked(form.auto_join)
                        .disabled(busy)
                        .on_change(cx.listener(|view, enabled, _, cx| {
                            view.recording.as_mut().unwrap().auto_join = *enabled;
                            cx.notify();
                        })),
                ),
            ))
            .child(
                stack()
                    .child("Channels to skip")
                    .child(ui::meta(
                        "Parley never auto-joins the channels you check. /join still works there.",
                    ))
                    .child(actions().gap_x(px(theme::SPACE_6)).pt(px(theme::SPACE_2)).children(
                        form.channels
                            .iter()
                            .enumerate()
                            .map(|(index, (channel, skipped))| {
                                Checkbox::new(("skip-channel", index))
                                    .label(channel.name.clone())
                                    .debug_selector(|| format!("skip-{}", channel.id))
                                    .checked(*skipped)
                                    .disabled(busy)
                                    .on_change(cx.listener(move |view, value, _, cx| {
                                        view.recording.as_mut().unwrap().channels[index].1 = *value;
                                        cx.notify();
                                    }))
                            }),
                    )),
            )
            .child(
                actions()
                    .when(form.channels.is_empty(), |row| {
                        row.child(secondary("No voice channels are listed."))
                            .child(
                                ui::button("recording-connection", ui::Variant::Quiet)
                                    .label("Open Connection")
                                    .on_click(cx.listener(|view, _, _, cx| {
                                        view.show(Section::Connection, cx)
                                    })),
                            )
                    })
                    .child(
                        ui::button("refresh-recording-channels", ui::Variant::Quiet)
                            .label("Reload channels")
                            .debug_selector(|| "refresh-recording-channels".into())
                            .disabled(busy)
                            .on_click(cx.listener(|view, _, _, cx| {
                                let guild_id = view.saved_config().guild_id.clone();
                                let form = view.recording.as_mut().unwrap();
                                let config = GuildConfig {
                                    guild_id,
                                    auto_join_excluded_channels: form.channels.iter()
                                        .filter(|(_, skipped)| *skipped)
                                        .map(|(channel, _)| channel.id.clone())
                                        .collect(),
                                    ..GuildConfig::default()
                                };
                                form.channels = ops::auto_join_channels(&view.data.state, &config);
                                cx.notify();
                            })),
                    ),
            )
            .child(
                save_actions().child(
                    ui::button("save-recording", ui::Variant::Primary)
                        .label("Save recording")
                        .debug_selector(|| "save-recording".to_owned())
                        .disabled(busy)
                        .on_click(cx.listener(|view, _, _, cx| {
                            let form = view.recording.as_ref().unwrap();
                            let skipped = form
                                .channels
                                .iter()
                                .filter(|(_, skipped)| *skipped)
                                .map(|(channel, _)| &channel.id)
                                .collect::<Vec<_>>();
                            view.save_guild(
                                json!({"autoJoin": form.auto_join, "autoJoinExcludedChannels": skipped}),
                                "Recording settings saved.",
                                |view| view.recording = None,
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
                        .border_color(rgb(theme::active().rule))
                        .py(px(theme::SPACE_2))
                        .child(ui::section(format!("/{}", command.spec.name)))
                        .child(secondary(command.spec.description.clone()))
                })),
            })
    }
}

use gpui::{Context, Div, Entity, Window, div, prelude::*, px, rgb};
use gpui_component::{
    WindowExt,
    button::{Button, ButtonVariants},
    input::{InputContentType, InputState},
};
use setup::provider_label;
use web_api::ops;

use crate::{screens::op_error, secrets::KeychainUnavailable, theme};

use super::{Section, Settings, forms::*};

pub(super) struct ConnectionForm {
    token: Entity<InputState>,
    client_id: Entity<InputState>,
}

pub(super) struct KeyEditor {
    provider: &'static str,
    value: Entity<InputState>,
}

impl Settings {
    pub(super) fn connection_view(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let Ok(system) = ops::system_status(&self.data.state) else {
            return panel().child(secondary("Could not read connection status."));
        };
        let busy = self.busy.is_some();
        let bot = &system.bot;
        let state = bot["state"].as_str().unwrap_or("stopped");
        let state_label = match state {
            "ready" => "Connected",
            "starting" => "Connecting…",
            "error" => "Connection failed",
            _ => "Not connected",
        };
        let count = bot["guildCount"].as_u64().unwrap_or_default();
        let count = format!("{count} {}", if count == 1 { "server" } else { "servers" });
        let tag = bot["user"]["tag"].as_str().map(ToOwned::to_owned);
        let invite = ops::discord_invite_url(&system.connection.discord_client_id.value);
        let token_set = system.connection.discord_token.set;
        let form = self.connection.get_or_insert_with(|| ConnectionForm {
            token: cx.new(|cx| {
                InputState::new(window, cx)
                    .masked(true)
                    .placeholder(if token_set {
                        "Token is set"
                    } else {
                        "No token set"
                    })
            }),
            client_id: cx.new(|cx| {
                InputState::new(window, cx).default_value(system.connection.discord_client_id.value)
            }),
        });
        let keychain_unavailable = cx.has_global::<KeychainUnavailable>();
        let edits_disabled = busy || !system.managed || keychain_unavailable;
        stack()
            .gap(px(theme::SPACE_4))
            .child(
                panel()
                    .child(
                        stack()
                            .child(
                                actions()
                                    .child(title("Discord bot"))
                                    .child(secondary(count)),
                            )
                            .child(secondary(match tag {
                                Some(tag) => format!("{state_label} as {tag}"),
                                None => state_label.into(),
                            }))
                            .when(state == "error", |group| {
                                group.child(secondary(ops::CONNECTION_ERROR))
                            }),
                    )
                    .child(
                        actions()
                            .child(
                                button(
                                    "settings-bot-start",
                                    "Start",
                                    busy || !system.managed
                                        || !bot["hasCreds"].as_bool().unwrap_or(false)
                                        || matches!(state, "ready" | "starting"),
                                )
                                .on_click(
                                    cx.listener(|view, _, _, cx| view.control_bot("start", cx)),
                                ),
                            )
                            .child(
                                button(
                                    "settings-bot-stop",
                                    "Stop",
                                    busy || !system.managed
                                        || !matches!(state, "ready" | "starting"),
                                )
                                .on_click(
                                    cx.listener(|view, _, _, cx| view.control_bot("stop", cx)),
                                ),
                            )
                            .child(
                                button(
                                    "settings-bot-restart",
                                    "Restart",
                                    busy || !system.managed
                                        || !bot["hasCreds"].as_bool().unwrap_or(false),
                                )
                                .on_click(
                                    cx.listener(|view, _, _, cx| view.control_bot("restart", cx)),
                                ),
                            )
                            .children(invite.map(|url| {
                                Button::new("settings-invite")
                                    .ghost()
                                    .label("Open Discord invite")
                                    .on_click(move |_, _, cx| cx.open_url(&url))
                            })),
                    ),
            )
            .child(
                panel()
                    .child(title("Discord credentials"))
                    .when(keychain_unavailable, |group| {
                        group.child(secondary(store::Error::SecretStoreUnavailable.to_string()))
                    })
                    .child(field(
                        "Bot token",
                        "Stored in your system keychain. Leave blank to keep the current token.",
                        input("settings-token", "Bot token", &form.token, edits_disabled)
                            .content_type(InputContentType::Password),
                    ))
                    .child(field(
                        "Application ID",
                        "Find this ID under General Information in the Discord Developer Portal.",
                        input(
                            "settings-client-id",
                            "Application ID",
                            &form.client_id,
                            edits_disabled,
                        ),
                    ))
                    .child(
                        actions().child(
                            button(
                                "settings-save-connection",
                                "Save credentials",
                                edits_disabled,
                            )
                            .primary()
                            .on_click(cx.listener(|view, _, _, cx| view.save_connection(cx))),
                        ),
                    ),
            )
    }

    fn control_bot(&mut self, action: &'static str, cx: &mut Context<Self>) {
        let state = self.data.state.clone();
        self.run(
            cx,
            async move {
                let update = ops::control_bot(&state, action).await.map_err(|_| {
                    "Bot action failed. Check the Discord credentials and try again.".to_owned()
                })?;
                if update.result["ok"] == false {
                    return Err(
                        "Bot action failed. Check the Discord credentials and try again.".into(),
                    );
                }
                Ok(())
            },
            move |_, ()| {
                Ok(if action == "stop" {
                    "Bot stopped."
                } else {
                    "Bot connection requested."
                }
                .into())
            },
        );
    }

    fn save_connection(&mut self, cx: &mut Context<Self>) {
        let Some(form) = &self.connection else { return };
        let Ok(system) = ops::system_status(&self.data.state) else {
            return;
        };
        let token = form.token.read(cx).value();
        let client_id = form.client_id.read(cx).value();
        let patch =
            match ops::setup_credentials(&token, &client_id, system.connection.discord_token.set) {
                Ok(patch) => patch,
                Err(issue) => {
                    self.report(Err(issue.message.into()), cx);
                    return;
                }
            };
        let state = self.data.state.clone();
        self.run(cx, async move {
            let update = ops::save_connection(state, patch).await.map_err(|error| {
                if error.status().as_u16() == 400 { op_error(error) } else { ops::CONNECTION_ERROR.into() }
            })?;
            Ok(update.bot_result["ok"] != false)
        }, |view, connected| {
            view.connection = None;
            if connected { Ok("Discord credentials saved.".into()) }
            else { Err("Credentials saved, but the bot could not reconnect. Check them and try again.".into()) }
        });
    }

    pub(super) fn keys_view(&mut self, cx: &mut Context<Self>) -> Div {
        let Ok(system) = ops::system_status(&self.data.state) else {
            return panel().child(secondary("Could not read API key status."));
        };
        let busy = self.busy.is_some();
        let keychain_unavailable = cx.has_global::<KeychainUnavailable>();
        let custom_ollama =
            self.data.state.env.read().is_ok_and(|env| {
                env.summarizers.ollama_url != summarizers::Env::default().ollama_url
            });
        panel()
            .child(secondary("API keys stay in your system keychain. Saved values are never shown here."))
            .when(keychain_unavailable, |group| group.child(secondary(store::Error::SecretStoreUnavailable.to_string())))
            .children([
                ("gemini", system.secrets.gemini),
                ("openai", system.secrets.openai),
                ("opencode", system.secrets.opencode),
                ("openrouter", system.secrets.openrouter),
                ("ollama", custom_ollama),
            ].into_iter().enumerate().map(|(index, (provider, set))| {
                let ollama = provider == "ollama";
                let name = provider_label(provider);
                let label = if ollama { "Ollama URL" } else { name };
                let disabled = busy || (!ollama && keychain_unavailable);
                let editing = self.key_editor.as_ref().filter(|editor| editor.provider == provider);
                let status = if set { "Set" } else if ollama { "Using the default local URL" } else { "Not set" };
                stack().gap(px(theme::SPACE_3))
                    .when(index > 0, |row| row.border_t_1().border_color(rgb(theme::RULE)).pt(px(theme::SPACE_3)))
                    .child(actions().justify_between()
                        .child(stack().child(title(label)).child(secondary(status)))
                        .child(actions()
                            .when(editing.is_none(), |row| row.child(button(("edit-key", index), if set { "Replace" } else { "Set" }, disabled)
                                .accessibility_label(format!("Edit {label}"))
                                .on_click(cx.listener(move |view, _, window, cx| {
                                    let value = cx.new(|cx| InputState::new(window, cx).masked(!ollama));
                                    value.update(cx, |state, cx| state.focus(window, cx));
                                    view.key_editor = Some(KeyEditor { provider, value });
                                    view.feedback = None;
                                    cx.notify();
                                }))))
                            .when(set, |row| row.child(button(("remove-key", index), "Remove", disabled).ghost()
                                .accessibility_label(format!("Remove {label}"))
                                .on_click(cx.listener(move |view, _, window, cx| {
                                    view.confirm(window, cx, format!("Remove {label}?"),
                                        if ollama { "Parley will use the default local Ollama URL." } else { "Any server that uses this key will lose access to this provider." },
                                        "Remove", move |view, cx| view.save_key(provider, String::new(), cx));
                                }))))))
                    .children(editing.map(|editor| {
                        let field_label = if ollama { "New Ollama URL" } else { "New API key" };
                        stack().gap(px(theme::SPACE_2))
                            .child(field(field_label, "", input("provider-key-value", field_label, &editor.value, disabled)
                                .content_type(if ollama { InputContentType::Url } else { InputContentType::Password })))
                            .child(actions()
                                .child(button("save-provider-key", "Save", disabled).primary()
                                    .on_click(cx.listener(move |view, _, _, cx| {
                                        let Some(editor) = &view.key_editor else { return };
                                        let value = editor.value.read(cx).value();
                                        if value.trim().is_empty() {
                                            view.report(Err(if ollama { "Enter an Ollama URL." } else { "Enter an API key." }.into()), cx);
                                            return;
                                        }
                                        view.save_key(provider, value.to_string(), cx);
                                    })))
                                .child(button("cancel-provider-key", "Cancel", busy).ghost()
                                    .on_click(cx.listener(|view, _, _, cx| { view.key_editor = None; cx.notify(); }))))
                    }))
            }))
    }

    fn save_key(&mut self, provider: &'static str, value: String, cx: &mut Context<Self>) {
        let state = self.data.state.clone();
        let removing = value.is_empty();
        self.run(
            cx,
            async move {
                if provider == "ollama" {
                    ops::save_ollama_url(state, value).await.map_err(op_error)
                } else {
                    ops::save_provider_key(state, provider.into(), value)
                        .await
                        .map(|_| ())
                        .map_err(op_error)
                }
            },
            move |view, ()| {
                view.key_editor = None;
                Ok(match (provider, removing) {
                    ("ollama", true) => "Ollama URL reset.",
                    ("ollama", false) => "Ollama URL saved.",
                    (_, true) => "API key removed.",
                    (_, false) => "API key saved.",
                }
                .into())
            },
        );
    }

    pub(super) fn keys_link(&self, cx: &Context<Self>) -> Button {
        Button::new("settings-open-keys")
            .label("Open API keys")
            .ghost()
            .on_click(cx.listener(|view, _, _, cx| view.show(Section::Keys, cx)))
    }

    pub(super) fn provider_configured(&self, provider: &str) -> bool {
        ops::system_status(&self.data.state).is_ok_and(|status| {
            status
                .providers
                .iter()
                .any(|item| item.provider == provider && item.ok)
        })
    }

    pub(super) fn confirm(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
        heading: String,
        help: &'static str,
        label: &'static str,
        confirm: impl Fn(&mut Self, &mut Context<Self>) + Clone + 'static,
    ) {
        let view = cx.weak_entity();
        window.open_dialog(cx, move |dialog, _, _| {
            let view = view.clone();
            let confirm = confirm.clone();
            dialog.title(heading.clone()).child(secondary(help)).footer(
                div()
                    .flex()
                    .justify_end()
                    .gap(px(theme::SPACE_2))
                    .child(
                        Button::new("cancel-settings-action")
                            .label("Cancel")
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(
                        Button::new("confirm-settings-action")
                            .label(label)
                            .danger()
                            .text_color(rgb(theme::ON_AMBER))
                            .on_click(move |_, window, cx| {
                                let _ = view.update(cx, |view, cx| confirm(view, cx));
                                window.close_dialog(cx);
                            }),
                    ),
            )
        });
    }
}

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;

    use super::*;
    use crate::screens::{settings::tests::open_settings, test_support::TempDir};

    #[gpui::test]
    async fn failed_connection_save_keeps_the_typed_token(cx: &mut TestAppContext) {
        let dir = TempDir::new();
        let mut data = dir.app_data();
        data.state.env_file = dir.0.clone();
        let (mut window, settings) = open_settings(cx, data);
        let token = "retry value";

        window.update(|window, cx| {
            settings.update(cx, |view, cx| {
                view.connection = Some(ConnectionForm {
                    token: cx.new(|cx| {
                        InputState::new(window, cx)
                            .masked(true)
                            .default_value(token)
                    }),
                    client_id: cx.new(|cx| InputState::new(window, cx).default_value("42")),
                });
                view.save_connection(cx);
            });
        });
        cx.condition(&settings, |view, _| view.feedback.is_some())
            .await;

        window.update(|_, cx| {
            let view = settings.read(cx);
            assert!(matches!(view.feedback, Some((_, Err(_)))));
            let input = &view.connection.as_ref().unwrap().token;
            assert!(input.read(cx).value() == token);
        });
    }
}

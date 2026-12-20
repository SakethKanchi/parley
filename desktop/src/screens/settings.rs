mod app;
mod connection;
mod forms;
mod guild;
mod notes;
#[cfg(test)]
mod tests;
mod transcription;

use std::{future::Future, path::PathBuf, time::Duration};

use gpui::{
    Context, Div, Entity, EventEmitter, IntoElement, Render, Role, SharedString, Task, Window, div,
    prelude::*, px,
};
use gpui_component::{
    input::TextareaState,
    scroll::ScrollableElement,
    tab::{Tab, TabBar},
};
use serde_json::Value;
use store::config::GuildConfig;
use web_api::ops;

use crate::{AppData, background::autostart, theme};

use self::{
    connection::{ConnectionForm, KeyEditor},
    guild::{DeliveryForm, UpdateForm},
    notes::NotesForm,
    transcription::SpeechForm,
};
use super::{Navigate, Screen, heading, op_error};

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Section {
    #[default]
    Connection,
    Notes,
    Transcription,
    Keys,
    Delivery,
    Recording,
    Updates,
    MemberDashboard,
    Commands,
    App,
}

impl Section {
    const ALL: [Self; 10] = [
        Self::Connection,
        Self::Notes,
        Self::Transcription,
        Self::Keys,
        Self::Delivery,
        Self::Recording,
        Self::Updates,
        Self::MemberDashboard,
        Self::Commands,
        Self::App,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::Connection => "Connection",
            Self::Notes => "Notes",
            Self::Transcription => "Transcription",
            Self::Keys => "API keys",
            Self::Delivery => "Delivery",
            Self::Recording => "Recording",
            Self::Updates => "Updates",
            Self::MemberDashboard => "Member dashboard",
            Self::Commands => "Commands",
            Self::App => "App",
        }
    }

    fn description(self) -> &'static str {
        match self {
            Self::Connection => "Manage the Discord bot for this Parley install.",
            Self::Notes => "Choose how Parley writes notes for this server.",
            Self::Transcription => {
                "Choose how Parley turns spoken audio into text for this server."
            }
            Self::Keys => "Manage shared provider credentials for this Parley install.",
            Self::Delivery => "Choose where Parley posts completed notes in Discord.",
            Self::Recording => "Choose when Parley joins voice channels in this server.",
            Self::Updates => {
                "Parley asks GitHub for its latest release. Nothing about your server is sent."
            }
            Self::MemberDashboard => "Give server members a web dashboard for meeting notes.",
            Self::Commands => "Review this server’s custom slash commands.",
            Self::App => "Choose how Parley starts on this computer.",
        }
    }

    fn guild(self) -> bool {
        matches!(
            self,
            Self::Notes | Self::Transcription | Self::Delivery | Self::Recording | Self::Commands
        )
    }
}

pub struct Settings {
    data: AppData,
    section: Section,
    config: Option<Result<GuildConfig, String>>,
    feedback: Option<(Section, Result<SharedString, String>)>,
    busy: Option<Section>,
    connection: Option<ConnectionForm>,
    key_editor: Option<KeyEditor>,
    notes: Option<NotesForm>,
    note_prompt: Option<Entity<TextareaState>>,
    speech: Option<SpeechForm>,
    delivery: Option<DeliveryForm>,
    auto_join: Option<bool>,
    updates: Option<UpdateForm>,
    commands: Option<Result<Vec<store::commands::CustomCommand>, String>>,
    autostart_dir: Option<PathBuf>,
    autostart_enabled: Option<bool>,
    _autostart_load: Option<Task<()>>,
    _poll: Task<()>,
}

impl Settings {
    pub fn new(data: AppData, _route: Screen, cx: &mut Context<Self>) -> Self {
        let executor = cx.background_executor().clone();
        let poll = cx.spawn(async move |this, cx| {
            loop {
                executor.timer(Duration::from_secs(2)).await;
                if this
                    .update(cx, |view, cx| {
                        if matches!(view.section, Section::Connection | Section::Updates) {
                            cx.notify();
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        });
        let mut view = Self {
            data,
            section: Section::default(),
            config: None,
            feedback: None,
            busy: None,
            connection: None,
            key_editor: None,
            notes: None,
            note_prompt: None,
            speech: None,
            delivery: None,
            auto_join: None,
            updates: None,
            commands: None,
            autostart_dir: autostart::autostart_dir(),
            autostart_enabled: None,
            _autostart_load: None,
            _poll: poll,
        };
        view.load_config(cx);
        view
    }

    fn load_config(&mut self, cx: &mut Context<Self>) {
        let Some(guild) = self.data.guild_id.as_ref() else {
            return;
        };
        self.config = None;
        let guild = guild.to_string();
        let state = self.data.state.clone();
        let task = self
            .data
            .spawn(async move { ops::read_guild_config(&state, guild).await });
        cx.spawn(async move |view, cx| {
            let result = task
                .await
                .map_err(|_| "Could not load server settings.".to_owned())
                .and_then(|result| result.map_err(op_error));
            let _ = view.update(cx, |view, cx| {
                view.config = Some(result);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn saved_config(&self) -> &GuildConfig {
        self.config
            .as_ref()
            .and_then(|result| result.as_ref().ok())
            .expect("guild form requires a loaded config")
    }

    fn show(&mut self, section: Section, cx: &mut Context<Self>) {
        if section != self.section {
            self.section = section;
            self.key_editor = None;
            self.connection = None;
            match section {
                Section::Commands => self.load_commands(cx),
                Section::App => self.load_autostart(cx),
                _ => {}
            }
            cx.notify();
        }
    }

    fn report(&mut self, result: Result<SharedString, String>, cx: &mut Context<Self>) {
        self.feedback = Some((self.section, result));
        cx.notify();
    }

    fn save_guild(
        &mut self,
        patch: Value,
        message: &'static str,
        applied: impl FnOnce(&mut Self) + 'static,
        cx: &mut Context<Self>,
    ) {
        let guild = self.saved_config().guild_id.clone();
        let state = self.data.state.clone();
        self.run(
            cx,
            async move {
                let update = ops::save_guild_config(&state, guild, patch)
                    .await
                    .map_err(op_error)?;
                serde_json::from_value::<GuildConfig>(update.config)
                    .map_err(|_| "Could not read saved settings.".into())
            },
            move |view, config| {
                view.config = Some(Ok(config));
                applied(view);
                Ok(message.into())
            },
        );
    }

    fn run<T: Send + 'static>(
        &mut self,
        cx: &mut Context<Self>,
        work: impl Future<Output = Result<T, String>> + Send + 'static,
        finish: impl FnOnce(&mut Self, T) -> Result<SharedString, String> + 'static,
    ) {
        if self.busy.is_some() {
            return;
        }
        let section = self.section;
        self.busy = Some(section);
        self.feedback = None;
        let task = self.data.spawn(work);
        cx.spawn(async move |view, cx| {
            let result = task
                .await
                .unwrap_or_else(|_| Err("Could not complete this action. Try again.".into()));
            let _ = view.update(cx, |view, cx| {
                view.busy = None;
                view.feedback = Some((section, result.and_then(|value| finish(view, value))));
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn section_content(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        if self.section.guild() {
            if self.data.guild_id.is_none() {
                return forms::panel().child(forms::secondary(
                    "Select a Discord server to edit these settings.",
                ));
            }
            match &self.config {
                None => return forms::panel().child(forms::secondary("Loading server settings…")),
                Some(Err(error)) => {
                    return forms::panel()
                        .child(forms::feedback(&Err(error.clone())))
                        .child(
                            forms::button("settings-retry", "Retry", false)
                                .on_click(cx.listener(|view, _, _, cx| view.load_config(cx))),
                        );
                }
                Some(Ok(_)) => {}
            }
        }
        match self.section {
            Section::Connection => self.connection_view(window, cx),
            Section::Notes => self.notes_view(window, cx),
            Section::Transcription => self.transcription_view(window, cx),
            Section::Keys => self.keys_view(cx),
            Section::Delivery => self.delivery_view(window, cx),
            Section::Recording => self.recording_view(cx),
            Section::Updates => self.updates_view(window, cx),
            Section::MemberDashboard => self.member_dashboard(),
            Section::Commands => self.commands_view(),
            Section::App => self.app_view(cx),
        }
    }
}

impl EventEmitter<Navigate> for Settings {}

impl Render for Settings {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let section = self.section;
        let tabs = theme::TAB
            .style(TabBar::new("settings-tabs").underline())
            .selected_index(
                Section::ALL
                    .iter()
                    .position(|item| *item == section)
                    .unwrap(),
            )
            .children(
                Section::ALL.map(|section| theme::TAB.style(Tab::new().label(section.label()))),
            )
            .on_click(
                cx.listener(|view, index: &usize, _, cx| view.show(Section::ALL[*index], cx)),
            );
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap(px(theme::SPACE_4))
            .child(heading("Settings"))
            .child(tabs)
            .child(
                div()
                    .id(section.label())
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scrollbar()
                    .child(
                        div()
                            .w_full()
                            .max_w(px(864.))
                            .flex()
                            .flex_col()
                            .gap(px(theme::SPACE_4))
                            .pb(px(theme::SPACE_6))
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(theme::SPACE_1))
                                    .child(
                                        theme::TITLE
                                            .style(
                                                div()
                                                    .id("settings-section-heading")
                                                    .role(Role::Heading)
                                                    .aria_level(2),
                                            )
                                            .child(section.label()),
                                    )
                                    .child(forms::secondary(section.description())),
                            )
                            .when(self.busy == Some(section), |panel| {
                                panel.child(forms::secondary("Working…"))
                            })
                            .children(
                                self.feedback
                                    .as_ref()
                                    .filter(|(tab, _)| *tab == section)
                                    .map(|(_, result)| forms::feedback(result)),
                            )
                            .child(self.section_content(window, cx)),
                    ),
            )
    }
}

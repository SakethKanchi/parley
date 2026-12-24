mod app;
mod connection;
mod forms;
mod guild;
mod notes;
#[cfg(test)]
mod tests;
mod transcription;

use std::{future::Future, time::Duration};

use gpui::{
    AnyWindowHandle, Context, Div, Entity, EventEmitter, IntoElement, Render, Role, SharedString,
    Task, Window, div, prelude::*, px, rgb,
};
use gpui_component::{input::TextareaState, notification::Notification, scroll::ScrollableElement};
use serde_json::Value;
use store::config::GuildConfig;
use web_api::ops;

use crate::{AppData, background::autostart, icons::icon, theme, ui};

use self::{
    connection::{ConnectionForm, KeyEditor},
    guild::{DeliveryForm, RecordingForm, UpdateForm},
    notes::NotesForm,
    transcription::SpeechForm,
};
use super::{Navigate, Screen, op_error};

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
    const GROUPS: [(&'static str, [Self; 5]); 2] = [
        (
            "This server",
            [
                Self::Notes,
                Self::Transcription,
                Self::Delivery,
                Self::Recording,
                Self::Commands,
            ],
        ),
        (
            "This install",
            [
                Self::Connection,
                Self::Keys,
                Self::Updates,
                Self::MemberDashboard,
                Self::App,
            ],
        ),
    ];

    fn slug(self) -> &'static str {
        match self {
            Self::Connection => "connection",
            Self::Notes => "notes",
            Self::Transcription => "transcription",
            Self::Keys => "keys",
            Self::Delivery => "delivery",
            Self::Recording => "recording",
            Self::Updates => "updates",
            Self::MemberDashboard => "member-dashboard",
            Self::Commands => "commands",
            Self::App => "app",
        }
    }

    fn glyph(self) -> &'static str {
        match self {
            Self::Connection => "icons/bot.svg",
            Self::Notes => "icons/book-open.svg",
            Self::Transcription => "icons/audio-lines.svg",
            Self::Keys => "icons/key-round.svg",
            Self::Delivery => "icons/send.svg",
            Self::Recording => "icons/mic.svg",
            Self::Updates => "icons/rotate-ccw.svg",
            Self::MemberDashboard => "icons/users.svg",
            Self::Commands => "icons/terminal.svg",
            Self::App => "icons/monitor.svg",
        }
    }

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
            Self::App => "Choose Parley’s appearance and how it starts.",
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
    error: Option<(Section, String)>,
    window: Option<AnyWindowHandle>,
    busy: Option<Section>,
    connection: Option<ConnectionForm>,
    key_editor: Option<KeyEditor>,
    notes: Option<NotesForm>,
    note_prompt: Option<Entity<TextareaState>>,
    speech: Option<SpeechForm>,
    delivery: Option<DeliveryForm>,
    recording: Option<RecordingForm>,
    updates: Option<UpdateForm>,
    commands: Option<Result<Vec<store::commands::CustomCommand>, String>>,
    autostart: Option<autostart::Location>,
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
            error: None,
            window: None,
            busy: None,
            connection: None,
            key_editor: None,
            notes: None,
            note_prompt: None,
            speech: None,
            delivery: None,
            recording: None,
            updates: None,
            commands: None,
            autostart: autostart::location(),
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

    pub(crate) fn select_section(&mut self, slug: &str, cx: &mut Context<Self>) -> bool {
        if let Some(section) = Section::GROUPS
            .into_iter()
            .flat_map(|(_, sections)| sections)
            .find(|section| section.slug() == slug)
        {
            self.show(section, cx);
            true
        } else {
            false
        }
    }

    fn show(&mut self, section: Section, cx: &mut Context<Self>) {
        if section != self.section {
            self.section = section;
            self.key_editor = None;
            self.connection = None;
            self.recording = None;
            match section {
                Section::Commands => self.load_commands(cx),
                Section::App => self.load_autostart(cx),
                _ => {}
            }
            cx.notify();
        }
    }

    fn report(&mut self, result: Result<SharedString, String>, cx: &mut Context<Self>) {
        self.finish_feedback(self.section, result, cx);
    }

    fn finish_feedback(
        &mut self,
        section: Section,
        result: Result<SharedString, String>,
        cx: &mut Context<Self>,
    ) {
        self.error = match result {
            Ok(message) => {
                ui::notify(self.window, Notification::success(message), cx);
                None
            }
            Err(error) => Some((section, error)),
        };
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
        self.error = None;
        let task = self.data.spawn(work);
        cx.spawn(async move |view, cx| {
            let result = task
                .await
                .unwrap_or_else(|_| Err("Could not complete this action. Try again.".into()));
            let _ = view.update(cx, |view, cx| {
                view.busy = None;
                let result = result.and_then(|value| finish(view, value));
                view.finish_feedback(section, result, cx);
            });
        })
        .detach();
        cx.notify();
    }

    fn section_content(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        if self.section.guild() {
            if self.data.guild_id.is_none() {
                return ui::empty_state(
                    "icons/users.svg",
                    "No Discord server selected",
                    "Select a Discord server to edit these settings.",
                    None,
                );
            }
            match &self.config {
                None => return div().child(ui::loading("settings", "Fetching server settings", 4)),
                Some(Err(error)) => {
                    return ui::empty_state(
                        "settings",
                        "Could not load server settings",
                        error.clone(),
                        Some(
                            ui::button("settings-retry", ui::Variant::Default)
                                .label("Retry")
                                .on_click(cx.listener(|view, _, _, cx| view.load_config(cx)))
                                .into_any_element(),
                        ),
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
        self.window = Some(window.window_handle());
        let section = self.section;
        let nav = div()
            .id("settings-sections")
            .role(Role::TabList)
            .aria_label("Settings sections")
            .w(px(theme::SETTINGS_NAV_WIDTH))
            .flex_shrink_0()
            .h_full()
            .flex()
            .flex_col()
            .gap(px(theme::SPACE_4))
            .py(px(theme::SPACE_6))
            .pr(px(theme::SCROLL_GUTTER))
            .children(Section::GROUPS.into_iter().map(|(label, sections)| {
                div()
                    .flex()
                    .flex_col()
                    .gap(px(theme::SPACE_1))
                    .child(
                        theme::COLUMN_HEAD
                            .style(div())
                            .text_color(rgb(theme::active().muted))
                            .px(px(theme::SPACE_2))
                            .child(label),
                    )
                    .children(sections.into_iter().map(|item| {
                        let current = item == section;
                        ui::control(item.slug(), item.label())
                            .role(Role::Tab)
                            .debug_selector(move || format!("settings-section-{}", item.slug()))
                            .aria_selected(current)
                            .flex()
                            .items_center()
                            .gap(px(theme::SPACE_2))
                            .h(px(theme::NAV_HEIGHT))
                            .flex_shrink_0()
                            .px(px(theme::SPACE_2))
                            .rounded(px(theme::CONTROL))
                            .text_color(rgb(if current {
                                theme::active().paper
                            } else {
                                theme::active().secondary
                            }))
                            .when(current, |entry| {
                                entry
                                    .bg(rgb(theme::active().surface))
                                    .border_color(rgb(theme::active().rule))
                            })
                            .child(icon(
                                item.glyph(),
                                16.,
                                if current {
                                    theme::active().amber
                                } else {
                                    theme::active().muted
                                },
                            ))
                            .child(item.label())
                            .on_click(cx.listener(move |view, _, _, cx| view.show(item, cx)))
                    }))
            }))
            .overflow_y_scrollbar();
        div()
            .size_full()
            .flex()
            .pl(px(theme::CONTENT_INSET))
            .gap(px(theme::SPACE_3))
            .child(nav)
            .child(
                div()
                    .id(section.slug())
                    .role(Role::TabPanel)
                    .aria_label(section.label())
                    .h_full()
                    .flex_1()
                    .min_w_0()
                    .py(px(theme::SPACE_6))
                    .pr(px(theme::CONTENT_INSET + theme::SCROLL_GUTTER))
                    .child(
                        div()
                            .w_full()
                            .max_w(px(theme::SETTINGS_CONTENT_WIDTH))
                            .flex()
                            .flex_col()
                            .gap(px(theme::SPACE_4))
                            .child(
                                div()
                                    .border_b_1()
                                    .border_color(rgb(theme::active().rule))
                                    .pb(px(theme::SPACE_3))
                                    .child(ui::section(section.label()))
                                    .child(forms::secondary(section.description())),
                            )
                            .when(self.busy == Some(section), |panel| {
                                panel.child(ui::meta("Working…"))
                            })
                            .children(
                                self.error
                                    .as_ref()
                                    .filter(|(current, _)| *current == section)
                                    .map(|(_, error)| {
                                        ui::callout(
                                            "settings-feedback",
                                            error.clone(),
                                            ui::Severity::Error,
                                        )
                                    }),
                            )
                            .child(self.section_content(window, cx)),
                    )
                    .overflow_y_scrollbar(),
            )
    }
}

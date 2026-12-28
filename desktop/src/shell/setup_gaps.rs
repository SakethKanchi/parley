//! What still keeps the selected server's meetings from getting transcripts and notes, shown as
//! a banner until fixed in Settings. Desktop installs start without a Whisper model or a notes
//! key, so without this every first meeting would fail silently.

use gpui::{Context, IntoElement, ParentElement, Styled, div, prelude::*, px, rgb};
use setup::provider_label;
use stt_client::{whisper_model_status, whisper_models_dir};

use super::{AppData, AppShell};
use crate::{icons::icon, screens::Screen, theme, ui};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum SetupGap {
    /// The server still points at the Python transcription service, which the app lacks.
    Sidecar,
    WhisperModel(String),
    NotesKey(String),
}

impl SetupGap {
    fn message(&self) -> String {
        match self {
            Self::Sidecar => "This server transcribes with the Python service, which the app \
                does not include. Choose Built-in Whisper in Settings, Transcription."
                .into(),
            Self::WhisperModel(model) => format!(
                "Download the Whisper model \u{201c}{model}\u{201d} in Settings, Transcription, \
                 so Parley can transcribe meetings."
            ),
            Self::NotesKey(provider) if provider == "ollama" => {
                "Set the Ollama URL in Settings, API keys, so Parley can write notes.".into()
            }
            Self::NotesKey(provider) => format!(
                "Add a {} API key in Settings, API keys, so Parley can write notes.",
                provider_label(provider)
            ),
        }
    }
}

/// Reads the store and settings; call it off the UI thread.
pub(super) fn find(data: &AppData) -> Vec<SetupGap> {
    let Some(guild) = data.guild_id.as_deref() else {
        return Vec::new();
    };
    let Ok(config) = store::config::get_guild_config(&data.store, guild) else {
        return Vec::new();
    };
    let env = data.state.env.read().unwrap();
    let mut gaps = Vec::new();
    match config.stt_provider.as_deref() {
        Some("sidecar") => gaps.push(SetupGap::Sidecar),
        Some("whisper") => {
            let models_dir = whisper_models_dir(&data.state.data_dir);
            if let Some((model, false)) =
                whisper_model_status(config.stt_model.as_deref(), Some(&models_dir))
            {
                gaps.push(SetupGap::WhisperModel(model.to_owned()));
            }
        }
        _ => {}
    }
    let provider = config.summarizer_provider.as_deref().unwrap_or("gemini");
    let ready = setup::available_providers(&env.summarizers)
        .iter()
        .any(|status| status.provider == provider && status.ok);
    if !ready {
        gaps.push(SetupGap::NotesKey(provider.to_owned()));
    }
    gaps
}

pub(super) fn banner(gaps: &[SetupGap], cx: &mut Context<AppShell>) -> impl IntoElement {
    use gpui::{Role, SharedString};
    use gpui_component::tooltip::Tooltip;

    let details: SharedString = gaps
        .iter()
        .map(SetupGap::message)
        .collect::<Vec<_>>()
        .join("\n")
        .into();
    let summary = match &gaps[0] {
        SetupGap::Sidecar => "Choose a transcription provider included with Parley.".into(),
        SetupGap::WhisperModel(model) => {
            format!("Download the Whisper model {model} to transcribe meetings.")
        }
        SetupGap::NotesKey(_) => gaps[0].message(),
    };
    div()
        .id("setup-gaps")
        .role(Role::Group)
        .aria_label("Setup gaps")
        .aria_description(details.clone())
        .h(px(theme::BANNER_HEIGHT))
        .flex_shrink_0()
        .flex()
        .items_center()
        .gap(px(theme::SPACE_2))
        .px(px(theme::CONTENT_INSET))
        .border_b_1()
        .border_color(rgb(theme::active().rule))
        .bg(rgb(theme::active().surface))
        .child(icon("warning", 16., theme::active().amber))
        .child(div().min_w_0().flex_1().truncate().child(summary))
        .when(gaps.len() > 1, |row| {
            row.child(ui::meta(format!("+{} more", gaps.len() - 1)))
        })
        .tooltip(move |window, cx| Tooltip::new(details.clone()).build(window, cx))
        .child(
            ui::button("open-setup-settings", ui::Variant::Default)
                .label("Open Settings")
                .on_click(cx.listener(|shell, _, _, cx| shell.navigate(Screen::Settings, cx))),
        )
}

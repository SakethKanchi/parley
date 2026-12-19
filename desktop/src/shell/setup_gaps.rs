//! What still keeps the selected server's meetings from getting transcripts and notes, shown as
//! a banner until fixed in Settings. Desktop installs start without a Whisper model or a notes
//! key, so without this every first meeting would fail silently.

use gpui::{Context, IntoElement, ParentElement, Styled, div, prelude::*, px, rgb};
use stt_client::{SttConfig, resolve_stt_model, whisper_model_ready};

use super::{AppData, AppShell};
use crate::{
    icons::icon,
    screens::{Screen, button},
    theme,
};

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

fn provider_label(provider: &str) -> &str {
    match provider {
        "gemini" => "Gemini",
        "openai" => "OpenAI",
        "opencode" => "OpenCode",
        "openrouter" => "OpenRouter",
        other => other,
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
            let model = resolve_stt_model(
                &SttConfig {
                    stt_provider: Some("whisper"),
                    stt_model: config.stt_model.as_deref(),
                    whisper_model: None,
                },
                None,
            )
            .unwrap_or_default();
            let models_dir = data.state.data_dir.join("models").join("whisper");
            if !whisper_model_ready(model, &env.stt(&models_dir)) {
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
    theme::panel()
        .flex()
        .items_start()
        .gap(px(theme::SPACE_3))
        .px(px(theme::SPACE_4))
        .py(px(theme::SPACE_3))
        .mb(px(theme::SPACE_6))
        .child(div().pt(px(2.)).child(icon("warning", 16., theme::AMBER)))
        .child(
            div()
                .flex_1()
                .flex()
                .flex_col()
                .gap(px(theme::SPACE_1))
                .children(gaps.iter().map(|gap| div().child(gap.message()))),
        )
        .child(
            button("open-setup-settings", "Open Settings")
                .px(px(theme::SPACE_3))
                .py(px(theme::SPACE_1))
                .rounded(px(theme::CONTROL))
                .border_color(rgb(theme::CONTROL_EDGE))
                .child("Open Settings")
                .on_click(cx.listener(|shell, _, _, cx| shell.navigate(Screen::Settings, cx))),
        )
}

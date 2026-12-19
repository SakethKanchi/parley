use serde_json::json;
use store::config::GuildConfig;

use super::{
    notes::NotesValues,
    transcription::{progress_percent, speech_patch},
};

#[test]
fn changing_notes_provider_uses_its_default_model_and_clears_the_old_conflicting_fallback() {
    let saved = GuildConfig {
        summarizer_provider: Some("gemini".into()),
        summarizer_model: Some("gemini-2.5-flash".into()),
        summarizer_fallback_provider: Some("openai".into()),
        ..GuildConfig::default()
    };
    let patch = NotesValues {
        provider: "openai",
        model: "",
        fallback: "openai",
        fallback_model: "",
        language: "en",
    }
    .patch(&saved)
    .unwrap();
    assert_eq!(patch["provider"], "openai");
    assert_eq!(patch["model"], super::notes::default_model("openai"));
    assert_eq!(patch["fallbackProvider"], serde_json::Value::Null);
}

#[test]
fn choosing_the_primary_provider_as_fallback_matches_the_dashboard_validation_message() {
    let error = NotesValues {
        provider: "gemini",
        model: "",
        fallback: "gemini",
        fallback_model: "",
        language: "en",
    }
    .patch(&GuildConfig::default())
    .unwrap_err();
    assert_eq!(
        error,
        "Choose a fallback provider different from the primary provider."
    );
}

#[test]
fn changing_spoken_language_does_not_revalidate_the_current_undownloaded_model() {
    let saved = GuildConfig {
        stt_provider: Some("whisper".into()),
        ..GuildConfig::default()
    };
    assert_eq!(
        speech_patch(&saved, false, "", "de"),
        json!({"language":"de"})
    );
    assert_eq!(
        speech_patch(&saved, true, "whisper-1", "de"),
        json!({
            "language":"de", "sttProvider":"openai", "sttModel":"whisper-1"
        })
    );
}

#[test]
fn progress_tracks_bytes_and_stays_within_the_bar() {
    assert_eq!(progress_percent(10, 0), 0.);
    assert_eq!(progress_percent(25, 100), 25.);
    assert_eq!(progress_percent(125, 100), 100.);
}

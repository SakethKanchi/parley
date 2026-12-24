use gpui::{Entity, TestAppContext, VisualTestContext, prelude::*, px, size};
use gpui_component::Root;
use serde_json::json;
use store::config::GuildConfig;

use super::{
    Section, Settings,
    notes::NotesValues,
    transcription::{progress_percent, speech_patch},
};
use crate::screens::test_support::TempDir;
use crate::{AppData, Screen, theme};

pub(super) fn open_settings(
    cx: &mut TestAppContext,
    data: AppData,
) -> (VisualTestContext, Entity<Settings>) {
    cx.executor().allow_parking();
    cx.update(theme::install_components);
    let mut settings = None;
    let window = cx.open_window(size(px(1280.), px(960.)), |window, cx| {
        let view = cx.new(|cx| Settings::new(data, Screen::Settings, cx));
        settings = Some(view.clone());
        Root::new(view, window, cx)
    });
    (
        VisualTestContext::from_window(window.into(), cx),
        settings.unwrap(),
    )
}

#[gpui::test]
async fn selecting_app_in_the_section_list_shows_app_controls(cx: &mut TestAppContext) {
    let temp = TempDir::new();
    let (mut visual, _) = open_settings(cx, temp.app_data());
    visual.update(|window, cx| window.draw(cx).clear(cx));
    assert!(visual.debug_bounds("app-autostart").is_none());
    let app = visual
        .debug_bounds("settings-section-app")
        .expect("App section entry");
    visual.simulate_click(app.center(), Default::default());
    visual.update(|window, cx| window.draw(cx).clear(cx));
    assert!(visual.debug_bounds("app-autostart").is_some());
}

#[gpui::test]
async fn unchecking_a_skipped_channel_saves_the_rest(cx: &mut TestAppContext) {
    let temp = TempDir::new();
    let mut data = temp.app_data();
    data.guild_id = Some("guild".into());
    let store = data.state.store.clone();
    let patch = json!({"autoJoinExcludedChannels": ["11", "12"]});
    store::config::set_guild_config(&store, "guild", patch.as_object().unwrap()).unwrap();
    let (mut visual, settings) = open_settings(cx, data);
    cx.condition(&settings, |view, _| view.config.is_some())
        .await;
    visual.update(|_, cx| settings.update(cx, |view, cx| view.show(Section::Recording, cx)));
    for selector in ["skip-11", "save-recording"] {
        visual.update(|window, cx| window.draw(cx).clear(cx));
        let control = visual.debug_bounds(selector).expect("recording control");
        visual.simulate_click(control.center(), Default::default());
    }
    cx.condition(
        &settings,
        |view, _| matches!(&view.config, Some(Ok(config)) if config.auto_join_excluded_channels == ["12"]),
    )
    .await;
    let saved = store::config::get_guild_config(&store, "guild").unwrap();
    assert_eq!(saved.auto_join_excluded_channels, ["12"]);
    assert_eq!(saved.auto_join, Some(true));
}

#[gpui::test]
async fn reloading_recording_channels_keeps_unsaved_edits(cx: &mut TestAppContext) {
    let temp = TempDir::new();
    let mut data = temp.app_data();
    data.guild_id = Some("guild".into());
    let store = data.state.store.clone();
    let patch = json!({"autoJoin": true, "autoJoinExcludedChannels": ["11", "12"]});
    store::config::set_guild_config(&store, "guild", patch.as_object().unwrap()).unwrap();
    let (mut visual, settings) = open_settings(cx, data);
    cx.condition(&settings, |view, _| view.config.is_some())
        .await;
    visual.update(|_, cx| settings.update(cx, |view, cx| view.show(Section::Recording, cx)));
    for selector in [
        "recording-auto-join",
        "skip-11",
        "refresh-recording-channels",
        "save-recording",
    ] {
        visual.update(|window, cx| window.draw(cx).clear(cx));
        let control = visual
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("{selector}"));
        visual.simulate_click(control.center(), Default::default());
    }
    cx.condition(&settings, |view, _| view.busy.is_none()).await;
    let saved = store::config::get_guild_config(&store, "guild").unwrap();
    assert_eq!(saved.auto_join, Some(false));
    assert_eq!(saved.auto_join_excluded_channels, ["12"]);
}

#[cfg(target_os = "linux")]
#[gpui::test]
async fn login_switch_uses_the_autostart_file_and_keeps_its_value_on_error(
    cx: &mut TestAppContext,
) {
    let temp = TempDir::new();
    let dir = temp.0.join("autostart");
    let entry = dir.join("parley-desktop.desktop");
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(&entry, "[Desktop Entry]\n").unwrap();
    let (mut window, settings) = open_settings(cx, temp.app_data());
    window.update(|_, cx| {
        settings.update(cx, |view, cx| {
            view.autostart = Some(dir.clone());
            view.show(Section::App, cx);
        });
    });
    cx.condition(&settings, |view, _| view.autostart_enabled == Some(true))
        .await;

    let click_switch = |window: &mut VisualTestContext| {
        window.update(|window, cx| window.draw(cx).clear(cx));
        let switch = window
            .debug_bounds("app-autostart")
            .expect("autostart switch");
        window.simulate_click(switch.center(), Default::default());
    };
    click_switch(&mut window);
    cx.condition(&settings, |view, _| view.autostart_enabled == Some(false))
        .await;
    assert!(!entry.exists());

    click_switch(&mut window);
    cx.condition(&settings, |view, _| view.autostart_enabled == Some(true))
        .await;
    assert!(entry.is_file());

    std::fs::remove_file(&entry).unwrap();
    std::fs::create_dir(&entry).unwrap();
    click_switch(&mut window);
    cx.condition(&settings, |view, _| {
        matches!(view.error, Some((Section::App, _)))
    })
    .await;
    window.update(|_, cx| assert_eq!(settings.read(cx).autostart_enabled, Some(true)));
}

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

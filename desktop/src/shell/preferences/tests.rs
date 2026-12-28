use super::*;

#[gpui::test]
fn quitting_flushes_edits_even_after_tokio_stops(cx: &mut gpui::TestAppContext) {
    let app = cx.new_app();
    let folder =
        std::env::temp_dir().join(format!("parley-quit-preferences-{}", std::process::id()));
    let runtime = tokio::runtime::Runtime::new().unwrap();
    app.update(|cx| {
        UiPreferences::install(Preferences::default(), &folder, runtime.handle(), cx);
        UiPreferences::update(cx, |prefs| prefs.theme = ThemeChoice::Light);
    });
    drop(runtime);
    app.quit();
    assert_eq!(Preferences::read(&folder).theme, ThemeChoice::Light);
    std::fs::remove_file(folder.join(FILE_NAME)).unwrap();
    std::fs::remove_dir(folder).unwrap();
}

#[test]
fn preferences_round_trip_and_invalid_files_use_defaults() {
    let path = std::env::temp_dir().join(format!(
        "parley-ui-preferences-test-{}.json",
        std::process::id()
    ));
    assert_eq!(Preferences::load(&path), Preferences::default());
    let prefs = Preferences {
        theme: ThemeChoice::Light,
        meetings_width: 421.,
        notes_width: 515.,
    };
    prefs.save(&path).unwrap();
    assert_eq!(Preferences::load(&path), prefs);
    Preferences::default().save(&path).unwrap();
    assert_eq!(Preferences::load(&path), Preferences::default());
    std::fs::write(&path, "{\"theme\":\"dark\",\"meetings_width\":false}").unwrap();
    assert_eq!(Preferences::load(&path), Preferences::default());
    std::fs::write(&path, "{oops").unwrap();
    assert_eq!(Preferences::load(&path), Preferences::default());
    std::fs::remove_file(&path).unwrap();
}

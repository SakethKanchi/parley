use super::*;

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

use store::secrets::{Settings, set_connection, set_provider_key};

use super::*;

fn test_secret(label: &str) -> String {
    let time = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    format!("{label}-{time:x}")
}

#[test]
fn explicit_data_dir_wins() {
    let vars = Vars::from([("DATA_DIR".into(), "relative".into())]);
    assert_eq!(
        data_dir(&vars, Path::new("/work"), true),
        Path::new("relative")
    );
}

#[test]
fn data_dir_defaults_to_data_when_present() {
    assert_eq!(
        data_dir(&Vars::new(), Path::new("/work"), true),
        Path::new("/data")
    );
}

#[test]
fn data_dir_defaults_to_cwd_without_data_or_an_explicit_path() {
    let vars = Vars::from([("DATA_DIR".into(), String::new())]);
    assert_eq!(
        data_dir(&vars, Path::new("/work"), false),
        Path::new("/work")
    );
}

#[test]
fn dashboard_values_override_cwd_and_inherited_environment() {
    let cwd = crate::tests::fixture_dir("overlay");
    fs::create_dir_all(cwd.join("state")).unwrap();
    fs::write(
        cwd.join(".env"),
        format!(
            "DATA_DIR=state\nWEB_UI_PORT=3040\nDISCORD_TOKEN={}\n",
            test_secret("cwd")
        ),
    )
    .unwrap();
    fs::write(cwd.join("state/.env"), "DISCORD_TOKEN=\nWEB_UI_PORT=3050\n").unwrap();
    let inherited = Vars::from([
        ("DATA_DIR".into(), "other".into()),
        ("DISCORD_TOKEN".into(), test_secret("inherited")),
        ("WEB_UI_HOST".into(), "localhost".into()),
    ]);
    let loaded = load(inherited, &cwd, true);
    assert_eq!(loaded.data_dir, Path::new("state"));
    assert_eq!(loaded.env_file, Path::new("state/.env"));
    assert!(loaded.vars["DISCORD_TOKEN"].is_empty());
    assert_eq!(loaded.vars["WEB_UI_PORT"], "3050");
    assert_eq!(loaded.vars["WEB_UI_HOST"], "localhost");
}

#[test]
fn explicit_env_file_can_be_selected_by_the_cwd_file() {
    let cwd = crate::tests::fixture_dir("override");
    fs::create_dir_all(cwd.join("state")).unwrap();
    fs::write(
        cwd.join(".env"),
        "DATA_DIR=state\nPARLEY_ENV_FILE=settings.env\n",
    )
    .unwrap();
    fs::write(cwd.join("state/.env"), "WEB_UI_PORT=3040\n").unwrap();
    fs::write(cwd.join("settings.env"), "WEB_UI_PORT=3050\n").unwrap();
    let loaded = load(Vars::new(), &cwd, false);
    assert_eq!(loaded.env_file, Path::new("settings.env"));
    assert_eq!(loaded.vars["WEB_UI_PORT"], "3050");
}

#[test]
fn missing_env_files_keep_inherited_settings_and_node_defaults() {
    let cwd = crate::tests::fixture_dir("missing");
    let loaded = load(Vars::from([("WEB_UI".into(), "0".into())]), &cwd, false);
    assert_eq!(loaded.data_dir, cwd);
    assert_eq!(loaded.env_file, cwd.join(".env"));
    assert_eq!(loaded.vars["WEB_UI"], "0");
    let settings = settings(&loaded.vars);
    assert!(settings.settings.discord_token().is_empty());
    assert_eq!(settings.settings.stt_url, "http://127.0.0.1:8000");
    assert_eq!(
        settings.summarizers.openai.base_url,
        "https://api.openai.com/v1"
    );
    assert_eq!(settings.summarizers.ollama_url, "http://127.0.0.1:11434");
}

#[test]
fn remote_stt_override_uses_the_same_settings_precedence() {
    let cwd = crate::tests::fixture_dir("remote-stt");
    let inherited = Vars::from([("ALLOW_REMOTE_STT".into(), "1".into())]);
    assert!(
        settings(&load(inherited.clone(), &cwd, false).vars)
            .settings
            .allow_remote_stt
    );

    fs::write(cwd.join(".env"), "ALLOW_REMOTE_STT=true\n").unwrap();
    assert!(
        !settings(&load(inherited, &cwd, false).vars)
            .settings
            .allow_remote_stt
    );

    fs::write(cwd.join(".env"), "ALLOW_REMOTE_STT=1\n").unwrap();
    assert!(
        settings(&load(Vars::new(), &cwd, false).vars)
            .settings
            .allow_remote_stt
    );
}

#[test]
fn dotenv_matches_node_for_dashboard_writes_and_handwritten_files() {
    let dir = crate::tests::fixture_dir("dotenv");
    let saved = dir.join("saved.env");
    fs::write(&saved, "# Dashboard settings\r\nOPENAI_API_KEY=old\r\n").unwrap();
    let mut settings = Settings::default();
    let openai = test_secret("openai");
    let openai_key = format!("{openai}=1");
    set_provider_key(&mut settings, &saved, "openai", &openai_key).unwrap();
    set_provider_key(&mut settings, &saved, "gemini", "").unwrap();
    let opencode = test_secret("opencode");
    let opencode_key = format!("{opencode} # value");
    set_provider_key(&mut settings, &saved, "opencode", &opencode_key).unwrap();
    let discord = test_secret("discord");
    let discord_token = format!("{discord}==");
    set_connection(
        &mut settings,
        &saved,
        &[
            ("discordToken", Some(&discord_token)),
            ("discordClientId", Some("123")),
            ("sttUrl", Some("http://127.0.0.1:8765")),
        ],
    )
    .unwrap();
    let mut fixture: serde_json::Value =
        serde_json::from_str(include_str!("../../tests/fixtures/dotenv.json")).unwrap();
    let mut expected: HashMap<String, Vars> =
        serde_json::from_value(fixture["expected"].take()).unwrap();
    for (key, marker, value) in [
        ("OPENAI_API_KEY", "<openai>", &openai),
        ("OPENCODE_API_KEY", "<opencode>", &opencode),
        ("DISCORD_TOKEN", "<discord>", &discord),
    ] {
        let saved = expected.get_mut("saved.env").unwrap().get_mut(key).unwrap();
        *saved = saved.replace(marker, value);
    }
    fs::write(
        dir.join("handwritten.env"),
        fixture["handwritten"].as_str().unwrap(),
    )
    .unwrap();
    for file in ["saved.env", "handwritten.env"] {
        let actual = parse(&fs::read(dir.join(file)).unwrap());
        assert!(actual == expected[file], "{file} differs from npm dotenv");
    }
}

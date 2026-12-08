use std::fs;

use serde_json::json;
use store::config::set_guild_config;

use super::*;

pub(crate) fn fixture_dir(label: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/parley")
        .join(format!("{}-{label}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn second_instance_is_refused_until_the_first_lock_is_dropped() {
    let dir = fixture_dir("lock");
    let first = lock_data_dir(&dir).unwrap();
    assert_eq!(
        lock_data_dir(&dir).unwrap_err().to_string(),
        "Another Parley bot is running on this data directory."
    );
    drop(first);
    assert!(lock_data_dir(&dir).is_ok());
}

#[test]
fn web_enable_host_and_port_follow_node() {
    let mut vars = Vars::new();
    assert_eq!(web_options(&vars).unwrap(), Some(("127.0.0.1", 3000)));
    for off in ["0", "false"] {
        vars.insert("WEB_UI".into(), off.into());
        assert_eq!(web_options(&vars).unwrap(), None);
    }
    vars.insert("WEB_UI".into(), "False".into());
    vars.insert("WEB_UI_HOST".into(), "localhost".into());
    for port in ["0", "", "  ", "invalid"] {
        vars.insert("WEB_UI_PORT".into(), port.into());
        assert_eq!(web_options(&vars).unwrap(), Some(("localhost", 3000)));
    }
    vars.insert("WEB_UI_PORT".into(), "0xC01".into());
    assert_eq!(web_options(&vars).unwrap(), Some(("localhost", 3073)));
    for port in ["1.5", "-1", "65536", "Infinity"] {
        vars.insert("WEB_UI_PORT".into(), port.into());
        assert!(web_options(&vars).is_err());
    }
}

#[test]
fn bot_boot_needs_both_credentials_and_allows_dashboard_only() {
    let mut vars = Vars::from([("DISCORD_TOKEN".into(), "fixture".into())]);
    let env = environment::settings(&vars);
    let creds = has_credentials(&env.settings);
    assert_eq!(bot_boot(true, creds), BotBoot::Dashboard);
    assert_eq!(bot_boot(false, creds), BotBoot::MissingCredentials);
    vars.insert("DISCORD_CLIENT_ID".into(), "1".into());
    let env = environment::settings(&vars);
    let creds = has_credentials(&env.settings);
    assert_eq!(bot_boot(true, creds), BotBoot::Start);
    assert_eq!(bot_boot(false, creds), BotBoot::Start);
}

#[test]
fn sidecar_boot_requires_management_no_idle_timer_and_a_sidecar_guild() {
    let store = Store::open(":memory:").unwrap();
    assert!(!should_start_sidecar(false, 0.0, &store));
    assert!(!should_start_sidecar(true, 600.0, &store));
    assert!(!should_start_sidecar(true, -1.0, &store));
    assert!(should_start_sidecar(true, 0.0, &store));
    assert!(should_start_sidecar(true, f64::NAN, &store));

    let patch = json!({"sttProvider": "openai"});
    set_guild_config(&store, "cloud", patch.as_object().unwrap()).unwrap();
    assert!(!should_start_sidecar(true, 0.0, &store));
    let patch = json!({"sttProvider": null});
    set_guild_config(&store, "default", patch.as_object().unwrap()).unwrap();
    assert!(should_start_sidecar(true, 0.0, &store));
    let patch = json!({"sttProvider": "sidecar"});
    set_guild_config(&store, "local", patch.as_object().unwrap()).unwrap();
    assert!(should_start_sidecar(true, 0.0, &store));
}

#[test]
fn runner_cwd_and_repo_sidecar_location_are_independent() {
    let cwd = fixture_dir("runner-data");
    let repo = fixture_dir("runner-repo");
    fs::create_dir_all(repo.join("stt_sidecar")).unwrap();
    fs::write(repo.join("stt_sidecar/server.py"), "").unwrap();
    assert_eq!(project_dir(&cwd, &repo.join("target/release/parley")), repo);
    assert_eq!(project_dir(&cwd, &cwd.join("bin/parley")), cwd);
}

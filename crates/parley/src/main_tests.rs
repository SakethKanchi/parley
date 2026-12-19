use super::*;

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
fn startup_needs_both_credentials_or_a_dashboard() {
    let mut vars = Vars::from([("DISCORD_TOKEN".into(), "fixture".into())]);
    assert!(ensure_bot_or_dashboard(true, &vars).is_ok());
    let error = ensure_bot_or_dashboard(false, &vars).unwrap_err();
    assert!(error.to_string().contains("the web UI is disabled"));
    vars.insert("DISCORD_CLIENT_ID".into(), "1".into());
    assert!(ensure_bot_or_dashboard(true, &vars).is_ok());
    assert!(ensure_bot_or_dashboard(false, &vars).is_ok());
}

#[test]
fn runner_cwd_and_repo_sidecar_location_are_independent() {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap();
    let cwd = std::env::temp_dir();
    assert_eq!(project_dir(&cwd, &repo.join("target/release/parley")), repo);
    assert_eq!(project_dir(&cwd, &cwd.join("bin/parley")), cwd);
}

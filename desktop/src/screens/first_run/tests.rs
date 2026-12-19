use super::*;
use crate::screens::test_support::TempDir;

fn completed_without_token(dir: &TempDir) -> AppData {
    let data = dir.app_data();
    data.state.env.write().unwrap().settings.discord_client_id = "42".into();
    fs::write(dir.0.join(COMPLETE), "").unwrap();
    data
}

#[test]
fn unavailable_keychain_preserves_the_setup_marker() {
    let dir = TempDir::new();
    let data = completed_without_token(&dir);

    assert_eq!(initial_screen(&data, true), Screen::FirstRun);
    assert!(dir.0.join(COMPLETE).is_file());
}

#[test]
fn missing_token_in_readable_keychain_resets_the_setup_marker() {
    let dir = TempDir::new();
    let data = completed_without_token(&dir);

    assert_eq!(initial_screen(&data, false), Screen::FirstRun);
    assert!(!dir.0.join(COMPLETE).exists());
}

#[test]
fn first_run_resumes_when_credentials_are_incomplete_or_setup_is_unfinished() {
    assert_eq!(Step::from_credentials(false, ""), Step::Create);
    assert_eq!(Step::from_credentials(false, "42"), Step::Credentials);
    assert_eq!(Step::from_credentials(true, ""), Step::Credentials);
    assert_eq!(Step::from_credentials(true, "+42"), Step::Credentials);
    assert_eq!(Step::from_credentials(true, "42"), Step::Invite);
}

#[test]
fn credential_validation_matches_the_dashboard_and_keeps_a_saved_token() {
    assert_eq!(
        setup_credentials(" ", "42", false).err().unwrap().message,
        "Enter your Discord bot token."
    );
    assert_eq!(
        setup_credentials("", "+42", true).err().unwrap().message,
        "Enter a valid Discord Application ID."
    );
    assert_eq!(
        setup_credentials("", " 0042 ", true).ok().unwrap(),
        serde_json::json!({"discordClientId": "42"}),
    );
}

#[test]
fn invite_matches_the_dashboard_url() {
    assert_eq!(
        discord_invite_url(" 0042 ").as_deref(),
        Some(
            "https://discord.com/oauth2/authorize?client_id=42&scope=bot%20applications.commands&permissions=309274364928"
        ),
    );
    assert!(discord_invite_url("42&permissions=8").is_none());
}

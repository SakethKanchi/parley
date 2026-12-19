use super::*;

fn options(command: &str) -> Vec<Value> {
    commands_json()
        .into_iter()
        .find(|entry| entry["name"] == command)
        .unwrap()["options"]
        .as_array()
        .unwrap()
        .clone()
}

fn named_option(command: &str, name: &str) -> Value {
    options(command)
        .into_iter()
        .find(|opt| opt["name"] == name)
        .unwrap()
}

fn values(name: &str) -> Vec<String> {
    named_option("setup", name)["choices"]
        .as_array()
        .unwrap()
        .iter()
        .map(|choice| choice["value"].as_str().unwrap().to_owned())
        .collect()
}

#[test]
fn exports_the_v2_commands_as_json() {
    let mut names: Vec<_> = commands_json()
        .iter()
        .map(|command| command["name"].as_str().unwrap().to_owned())
        .collect();
    names.sort_unstable();
    assert_eq!(
        names,
        [
            "history", "join", "leave", "post", "raw", "search", "setup", "status", "summary"
        ]
    );
}

#[test]
fn search_command_has_a_required_keyword_option() {
    assert_eq!(named_option("search", "keyword")["required"], true);
}

#[test]
fn setup_command_exposes_provider_model_fallback_stt_whisper_thread_autojoin_channel_language_summary_language_options()
 {
    let mut names: Vec<_> = options("setup")
        .iter()
        .map(|opt| opt["name"].as_str().unwrap().to_owned())
        .collect();
    names.sort_unstable();
    assert_eq!(
        names,
        [
            "autojoin",
            "fallback_model",
            "fallback_provider",
            "language",
            "model",
            "notes_channel",
            "provider",
            "stt_model",
            "stt_provider",
            "summary_language",
            "thread",
            "whisper_model"
        ]
    );
}

#[test]
fn setup_provider_option_includes_openrouter() {
    let providers = values("provider");
    assert!(providers.iter().any(|name| name == "openrouter"));
    assert!(providers.iter().any(|name| name == "opencode"));
}

#[test]
fn model_options_are_autocompleted_not_choice_limited() {
    for name in ["model", "fallback_model"] {
        let opt = named_option("setup", name);
        assert_eq!(opt["autocomplete"], true);
        assert!(opt.get("choices").is_none());
    }
}

#[test]
fn stt_provider_option_offers_sidecar_and_openai_choices() {
    let providers = values("stt_provider");
    assert!(providers.iter().any(|name| name == "sidecar"));
    assert!(providers.iter().any(|name| name == "openai"));
}

#[test]
fn stt_model_option_offers_gpt_transcribe() {
    assert!(
        values("stt_model")
            .iter()
            .any(|name| name == "gpt-transcribe")
    );
}

#[test]
fn stt_model_choices_fit_discords_limit() {
    for name in ["stt_model", "whisper_model"] {
        assert!(values(name).len() <= 25, "{name}");
    }
}

#[test]
fn language_option_offers_a_german_choice_and_auto() {
    let languages = values("language");
    assert!(languages.iter().any(|name| name == "de"));
    assert!(languages.iter().any(|name| name == "auto"));
}

#[test]
fn summary_language_option_offers_match() {
    let languages = values("summary_language");
    assert!(languages.iter().any(|name| name == "match"));
    assert!(languages.iter().any(|name| name == "en"));
}

/// Node's command body, with the built-in provider and models added only in the desktop build.
fn expected_commands() -> Value {
    let golden = super::super::tests::node_golden("commands");
    #[cfg(feature = "whisper")]
    let golden = with_builtin_whisper(golden);
    golden
}

#[cfg(feature = "whisper")]
fn with_builtin_whisper(mut commands: Value) -> Value {
    let setup = commands
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|command| command["name"] == "setup")
        .unwrap();
    let provider = setup["options"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|option| option["name"] == "stt_provider")
        .unwrap();
    provider["choices"]
        .as_array_mut()
        .unwrap()
        .push(json!({"name": "whisper", "value": "whisper"}));
    let model = setup["options"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|option| option["name"] == "stt_model")
        .unwrap();
    model["description"] = "OpenAI or built-in Whisper model".into();
    model["choices"].as_array_mut().unwrap().extend(
        stt_client::whisper::WHISPER_MODELS
            .iter()
            .map(|model| json!({"name": model.id, "value": model.id})),
    );
    commands
}

#[test]
fn guild_command_put_body_matches_node_golden() {
    assert_eq!(json!(commands_json()), expected_commands());
}

#[test]
fn guild_commands_append_custom_meeting_and_input_options() {
    use store::commands::{CommandContext, CommandKind, CommandSpec};

    let store = store::Store::open(":memory:").unwrap();
    let spec = CommandSpec {
        name: "standup-digest".into(),
        description: "Prepare a standup digest".into(),
        kind: CommandKind::Prompt,
        prompt: Some("Summarize the blockers.".into()),
        webhook_url: None,
        context: CommandContext::Meeting,
        input_description: Some("What to focus on".into()),
        admin_only: true,
        private_reply: true,
    };
    store.create_custom_command("10", &spec).unwrap();
    let custom = store.list_custom_commands("10").unwrap();
    let mut body = guild_commands_json(&custom);
    assert_eq!(
        body.pop().unwrap(),
        json!({
            "type": 1,
            "name": "standup-digest",
            "description": "Prepare a standup digest",
            "default_member_permissions": "32",
            "options": [
                {"type": 4, "name": "meeting", "description": "Meeting id (default: most recent)", "required": false},
                {"type": 3, "name": "input", "description": "What to focus on", "required": false}
            ]
        })
    );
    assert_eq!(json!(body), expected_commands());
}

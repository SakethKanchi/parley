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

#[test]
fn guild_command_put_body_matches_node_golden() {
    assert_eq!(
        json!(commands_json()),
        super::super::tests::node_golden("commands")
    );
}

use serde_json::{Map, Value, json};
use setup::{available_providers, validate_setup};
use stt_client::SttEnv;
use summarizers::Env;

fn validate(input: Value, ready: &[&str]) -> Result<Value, String> {
    let key = |provider| ready.contains(&provider).then(|| "synthetic".into());
    let mut env = Env::default();
    env.gemini.api_key = key("gemini");
    env.openai.api_key = key("openai");
    env.opencode.api_key = key("opencode");
    env.openrouter.api_key = key("openrouter");
    let stt = SttEnv {
        stt_url: Some("http://127.0.0.1:1"),
        openai_api_key: env.openai.api_key.as_deref(),
        ..SttEnv::default()
    };
    validate_setup(&input, &env, &stt).map(Value::Object)
}

macro_rules! valid {
    ($name:ident, $body:expr, $keys:expr, $patch:expr) => {
        #[test]
        fn $name() {
            assert_eq!(validate($body, $keys).unwrap(), $patch);
        }
    };
}

macro_rules! invalid {
    ($name:ident, $body:expr, $keys:expr, $error:expr) => {
        #[test]
        fn $name() {
            assert_eq!(validate($body, $keys).unwrap_err(), $error);
        }
    };
}

valid!(
    accepts_a_summarizer_model_without_a_provider,
    json!({"model":"gemini-2.5-flash"}),
    &[],
    json!({"summarizerModel":"gemini-2.5-flash"})
);
valid!(
    accepts_gemini_when_key_present,
    json!({"provider":"gemini","model":"gemini-2.5-flash"}),
    &["gemini"],
    json!({"summarizerProvider":"gemini","summarizerModel":"gemini-2.5-flash"})
);
invalid!(
    rejects_openai_when_key_missing,
    json!({"provider":"openai","model":"gpt-x"}),
    &[],
    "Cannot use openai: OPENAI_API_KEY is not set in .env."
);
invalid!(
    rejects_opencode_when_key_missing,
    json!({"provider":"opencode","model":"gpt-5.5"}),
    &[],
    "Cannot use opencode: OPENCODE_API_KEY is not set in .env."
);
valid!(
    accepts_opencode_when_key_present,
    json!({"provider":"opencode","model":"gpt-5.5"}),
    &["opencode"],
    json!({"summarizerProvider":"opencode","summarizerModel":"gpt-5.5"})
);
invalid!(
    rejects_openrouter_when_key_missing,
    json!({"provider":"openrouter","model":"openai/gpt-4o-mini"}),
    &[],
    "Cannot use openrouter: OPENROUTER_API_KEY is not set in .env."
);
valid!(
    accepts_openrouter_when_key_present,
    json!({"provider":"openrouter","model":"anthropic/claude-sonnet-4"}),
    &["openrouter"],
    json!({"summarizerProvider":"openrouter","summarizerModel":"anthropic/claude-sonnet-4"})
);
invalid!(
    rejects_unknown_provider,
    json!({"provider":"bogus"}),
    &[],
    "Unknown provider \"bogus\". Use one of: gemini, ollama, openai, opencode, openrouter."
);
valid!(
    accepts_whisper_model_thread_autojoin_booleans,
    json!({"whisperModel":"medium","useThread":false,"autoJoin":true}),
    &[],
    json!({"whisperModel":"medium","useThread":false,"autoJoin":true})
);

valid!(
    accepts_excluded_voice_channels,
    json!({"autoJoinExcludedChannels":["123456789012345678"]}),
    &[],
    json!({"autoJoinExcludedChannels":["123456789012345678"]})
);
invalid!(
    rejects_excluded_voice_channels_that_are_not_ids,
    json!({"autoJoinExcludedChannels":["general"]}),
    &[],
    "Excluded voice channels must be a list of Discord channel IDs."
);

#[test]
fn accepts_existing_whisper_and_new_local_model_ids() {
    for id in ["small", "moonshine-tiny-en", "parakeet-tdt-0.6b-v3"] {
        assert_eq!(
            validate(json!({"whisperModel": id}), &[]).unwrap(),
            json!({"whisperModel": id})
        );
    }
}

invalid!(
    rejects_invalid_whisper_model,
    json!({"whisperModel":"humongous"}),
    &[],
    format!(
        "Invalid whisper model. Use one of: {}.",
        stt_client::STT_PROVIDERS[0].models.join(", ")
    )
);
valid!(
    accepts_valid_language_summary_language,
    json!({"language":"de","summary_language":"en"}),
    &[],
    json!({"language":"de","summaryLanguage":"en"})
);
valid!(
    accepts_summary_language_match,
    json!({"summary_language":"match"}),
    &[],
    json!({"summaryLanguage":"match"})
);
invalid!(
    rejects_unknown_transcription_language,
    json!({"language":"zz"}),
    &[],
    "Invalid language. Use one of: de, en, es, fr, it, pt, nl, ru, ja, zh, auto."
);
invalid!(
    rejects_unknown_summary_language,
    json!({"summary_language":"zz"}),
    &[],
    "Invalid summary language. Use one of: de, en, es, fr, it, pt, nl, ru, ja, zh, match."
);
valid!(
    accepts_sidecar_stt_provider_without_a_key,
    json!({"sttProvider":"sidecar"}),
    &[],
    json!({"sttProvider":"sidecar"})
);
invalid!(
    rejects_openai_stt_when_openai_api_key_missing,
    json!({"sttProvider":"openai"}),
    &[],
    "Cannot use openai STT: OPENAI_API_KEY is not set in .env."
);
valid!(
    accepts_openai_stt_with_key_and_a_valid_model,
    json!({"sttProvider":"openai","sttModel":"whisper-1"}),
    &["openai"],
    json!({"sttProvider":"openai","sttModel":"whisper-1"})
);

#[test]
fn accepts_gpt_transcribe_with_provider_selection_or_as_a_model_only_change() {
    for input in [
        json!({"sttProvider":"openai","sttModel":"gpt-transcribe"}),
        json!({"currentSttProvider":"openai","sttModel":"gpt-transcribe"}),
    ] {
        assert_eq!(
            validate(input, &["openai"]).unwrap()["sttModel"],
            "gpt-transcribe"
        );
    }
}

invalid!(
    rejects_an_invalid_openai_stt_model,
    json!({"sttProvider":"openai","sttModel":"whisper-9000"}),
    &["openai"],
    "Invalid openai model. Use one of: whisper-1, gpt-transcribe, gpt-4o-transcribe, gpt-4o-mini-transcribe."
);
invalid!(
    rejects_an_unknown_stt_provider,
    json!({"sttProvider":"magic"}),
    &[],
    "Unknown STT provider \"magic\". Use one of: sidecar, openai."
);
invalid!(
    rejects_openai_stt_when_openai_api_key_missing_duplicate,
    json!({"sttProvider":"openai"}),
    &[],
    "Cannot use openai STT: OPENAI_API_KEY is not set in .env."
);
valid!(
    accepts_a_fallback_provider_whose_key_is_present,
    json!({"fallbackProvider":"gemini","fallbackModel":"gemini-2.5-flash"}),
    &["gemini"],
    json!({"summarizerFallbackProvider":"gemini","summarizerFallbackModel":"gemini-2.5-flash"})
);
invalid!(
    rejects_a_fallback_provider_whose_key_is_missing,
    json!({"fallbackProvider":"openrouter"}),
    &[],
    "Cannot use openrouter as fallback: OPENROUTER_API_KEY is not set in .env."
);
invalid!(
    rejects_an_unknown_fallback_provider,
    json!({"fallbackProvider":"bogus"}),
    &[],
    "Unknown fallback provider \"bogus\". Use one of: gemini, ollama, openai, opencode, openrouter, none."
);
valid!(
    none_clears_both_fallback_fields,
    json!({"fallbackProvider":"none"}),
    &[],
    json!({"summarizerFallbackProvider":null,"summarizerFallbackModel":null})
);
valid!(
    a_fallback_provider_with_no_model_defaults_to_that_providers_first_suggestion,
    json!({"fallbackProvider":"gemini"}),
    &["gemini"],
    json!({"summarizerFallbackProvider":"gemini","summarizerFallbackModel":"gemini-2.5-flash"})
);
valid!(
    fallback_model_alone_updates_only_the_model,
    json!({"fallbackModel":"glm-5.3"}),
    &[],
    json!({"summarizerFallbackModel":"glm-5.3"})
);

#[test]
fn available_providers_reflects_which_keys_are_set() {
    let mut env = Env::default();
    env.gemini.api_key = Some("synthetic".into());
    let by_name: Map<String, Value> = available_providers(&env)
        .into_iter()
        .map(|p| (p.provider.to_owned(), p.ok.into()))
        .collect();
    assert_eq!(
        by_name,
        json!({"gemini":true,"ollama":true,"openai":false,"opencode":false,"openrouter":false})
            .as_object()
            .unwrap()
            .clone()
    );
}

#[test]
fn catalog_and_validation_match_node() {
    let fixture: Value = serde_json::from_str(include_str!("fixtures/expected.json")).unwrap();
    assert_eq!(json!(setup::COMMAND_CATALOG), fixture["commands"]);
    let mut env = Env::default();
    env.gemini.api_key = Some("synthetic".into());
    env.openai.api_key = Some("synthetic".into());
    let stt = SttEnv {
        stt_url: Some("http://127.0.0.1:1"),
        openai_api_key: env.openai.api_key.as_deref(),
        ..Default::default()
    };
    assert_eq!(json!(available_providers(&env)), fixture["providers"]);
    assert_eq!(
        json!(setup::available_stt_providers(&stt)),
        fixture["sttProviders"]
    );
    for entry in fixture["cases"].as_array().unwrap() {
        let result = match validate(entry["input"].clone(), &["gemini", "openai"]) {
            Ok(patch) => json!({"ok":true,"patch":patch}),
            Err(error) => json!({"ok":false,"error":error}),
        };
        assert_eq!(result, entry["result"], "{}", entry["input"]);
    }
}

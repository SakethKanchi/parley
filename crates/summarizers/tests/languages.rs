use summarizers::{
    LANGUAGE_CODES, LANGUAGES, Language, SUMMARY_LANGUAGE_VALUES, resolve_summary_language,
    summary_language_instruction,
};

#[test]
fn languages_are_list_b() {
    assert_eq!(LANGUAGES.len(), 10);
    assert_eq!(
        LANGUAGES.iter().find(|lang| lang.code == "de"),
        Some(&Language {
            code: "de",
            name: "German"
        })
    );
}

#[test]
fn transcription_codes_include_auto() {
    assert_eq!(LANGUAGE_CODES.len(), 11);
    assert!(LANGUAGE_CODES.contains(&"de"));
    assert!(LANGUAGE_CODES.contains(&"auto"));
    assert!(!LANGUAGE_CODES.contains(&"match"));
}

#[test]
fn summary_codes_include_match() {
    assert_eq!(SUMMARY_LANGUAGE_VALUES.len(), 11);
    assert!(SUMMARY_LANGUAGE_VALUES.contains(&"en"));
    assert!(SUMMARY_LANGUAGE_VALUES.contains(&"match"));
    assert!(!SUMMARY_LANGUAGE_VALUES.contains(&"auto"));
}

#[test]
fn resolves_unset_to_english() {
    assert_eq!(resolve_summary_language(None, None), "en");
}

#[test]
fn resolves_fixed_code_as_is() {
    assert_eq!(resolve_summary_language(Some("de"), Some("auto")), "de");
}

#[test]
fn resolves_match_to_transcription_language() {
    assert_eq!(resolve_summary_language(Some("match"), Some("de")), "de");
}

#[test]
fn resolves_match_with_auto_transcription() {
    assert_eq!(
        resolve_summary_language(Some("match"), Some("auto")),
        "auto"
    );
    assert_eq!(resolve_summary_language(Some("match"), None), "auto");
}

#[test]
fn instruction_names_fixed_language() {
    assert!(
        summary_language_instruction(Some("de")).contains("Write the entire summary in German.")
    );
}

#[test]
fn instruction_for_auto_mirrors_transcript() {
    assert!(summary_language_instruction(Some("auto")).contains("same language as the transcript"));
}

#[test]
fn unknown_language_has_no_instruction() {
    assert!(summary_language_instruction(Some("zz")).is_empty());
}

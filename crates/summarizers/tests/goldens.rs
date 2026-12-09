use serde_json::Value;
use summarizers::{
    Error, Meta, SUMMARY_PROMPT, build_ask_prompt, describe_summarizer_error, parse_gemini_notes,
    summary_language_instruction,
};

#[test]
fn matches_node_goldens() {
    let goldens: Value = serde_json::from_str(include_str!("fixtures/node-goldens.json")).unwrap();

    assert_eq!(SUMMARY_PROMPT, goldens["prompt"]);
    for language in goldens["languages"].as_array().unwrap() {
        assert_eq!(
            summary_language_instruction(language["code"].as_str()),
            language["expected"],
            "{language}"
        );
    }
    for ask in goldens["asks"].as_array().unwrap() {
        let meta = Meta {
            attendees: serde_json::from_value(ask["meta"]["attendees"].clone()).unwrap_or_default(),
            channel_name: ask["meta"]["channelName"]
                .as_str()
                .unwrap_or_default()
                .into(),
            date: ask["meta"]["date"].as_str().unwrap_or_default().into(),
            ..Meta::default()
        };
        assert_eq!(
            build_ask_prompt(
                ask["question"].as_str().unwrap(),
                ask["transcript"].as_str().unwrap(),
                &meta
            ),
            ask["expected"]
        );
    }
    for case in goldens["errors"].as_array().unwrap() {
        let error = Error {
            status: case["status"].as_u64().map(|status| status as u16),
            ..Error::new(case["message"].as_str().unwrap())
        };
        let provider = if case["defaultProvider"] == true {
            "the model"
        } else {
            "gemini"
        };
        assert_eq!(
            describe_summarizer_error(&error, provider),
            case["expected"],
            "{case}"
        );
    }
    for case in goldens["notes"].as_array().unwrap() {
        let notes = parse_gemini_notes(case["raw"].as_str().unwrap());
        assert_eq!(
            serde_json::to_string(&notes).unwrap(),
            case["json"],
            "{case}"
        );
    }
}

use serde_json::json;
use summarizers::{
    Config, Env, Fake, Meta, SUMMARY_PROMPT, Summarizer, empty_notes, get_summarizer,
    normalize_notes, parse_gemini_notes,
};

#[test]
fn normalize_fills_missing_fields() {
    let notes = normalize_notes(&json!({"tldr":"x","ignored":42}));
    assert_eq!(notes.tldr, "x");
    assert_eq!(
        serde_json::to_value(notes).unwrap(),
        json!({
            "title":"","tldr":"x","topics":[],"decisions":[],"openQuestions":[],"actionItems":[]
        })
    );
}

#[test]
fn normalize_keeps_trimmed_string_titles() {
    assert_eq!(
        normalize_notes(&json!({"title": "  Launch plan  "})).title,
        "Launch plan"
    );
    assert_eq!(normalize_notes(&json!({"tldr":"x"})).title, "");
    assert_eq!(normalize_notes(&json!({"title":42})).title, "");
}

#[test]
fn prompt_asks_for_subject_title() {
    assert!(SUMMARY_PROMPT.contains("\"title\""));
}

#[test]
fn prompt_instructs_json_and_action_item_assignees() {
    for instruction in [
        "JSON",
        "assignee",
        "every distinct subject",
        "Do not collapse a long meeting",
    ] {
        assert!(SUMMARY_PROMPT.contains(instruction));
    }
}

#[tokio::test]
async fn fake_returns_normalized_notes() {
    let notes = Fake::default()
        .summarize("transcript", &Meta::default())
        .await
        .unwrap();
    assert_eq!(notes.tldr, "Fake summary.");
    assert_eq!(
        notes.action_items,
        vec![json!({"assignee":"Alice","task":"do thing"})]
    );

    let fake = Fake {
        canned: Some(json!({"title": "  Custom  ", "topics": ["Plain"]})),
        ..Fake::default()
    };
    let notes = fake.summarize("", &Meta::default()).await.unwrap();
    assert_eq!(notes.title, "Custom");
    assert_eq!(notes.topics, vec![json!("Plain")]);
}

#[test]
fn extracts_json_from_fence() {
    let notes = parse_gemini_notes(
        "Here:\n```json\n{\"tldr\":\"hi\",\"actionItems\":[{\"assignee\":\"Alice\",\"task\":\"ship\"}]}\n```",
    );
    assert_eq!(notes.tldr, "hi");
    assert_eq!(notes.action_items[0]["assignee"], "Alice");
}

#[test]
fn plain_text_becomes_tldr() {
    let mut notes = parse_gemini_notes("plain text summary");
    assert_eq!(notes.tldr, "plain text summary");
    notes.tldr.clear();
    assert_eq!(notes, empty_notes());
}

#[tokio::test]
async fn selects_fake() {
    let config = Config {
        summarizer_provider: "fake".into(),
        summarizer_model: Some("x".into()),
        ..Config::default()
    };
    let adapter = get_summarizer(&config, &Env::default()).unwrap();
    assert_eq!(
        adapter.summarize("", &Meta::default()).await.unwrap().tldr,
        "Fake summary."
    );
}

#[test]
fn unknown_provider_fails() {
    let config = Config {
        summarizer_provider: "nope".into(),
        ..Config::default()
    };
    let error = get_summarizer(&config, &Env::default()).unwrap_err();
    assert_eq!(error.message, "Unknown summarizer provider: nope");
}

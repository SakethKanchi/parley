use summarizers::{Config, Env, Fake, Meta, Summarizer, ask_meeting, build_ask_prompt};

#[tokio::test]
async fn fake_answers_with_text() {
    assert_eq!(
        Fake::default().ask("hi").await.unwrap(),
        "Fake answer (2 chars)."
    );
    assert_eq!(
        Fake::default().ask("👋").await.unwrap(),
        "Fake answer (2 chars)."
    );
}

#[tokio::test]
async fn ask_meeting_builds_grounded_prompt_and_dispatches() {
    let cfg = Config {
        summarizer_provider: "fake".into(),
        ..Config::default()
    };
    let meta = Meta {
        attendees: vec!["Alice".into()],
        ..Meta::default()
    };
    let prompt = build_ask_prompt("Who owns it?", "Alice: I will.", &meta);
    assert!(prompt.contains("Alice: I will."));
    assert!(prompt.contains("Who owns it?"));
    assert_eq!(
        ask_meeting(
            &cfg,
            &Env::default(),
            "Who owns it?",
            "Alice: I will.",
            &meta
        )
        .await
        .unwrap(),
        Fake::default().ask(&prompt).await.unwrap()
    );
}

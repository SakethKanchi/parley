use super::*;

fn transcript(
    state: &AppState,
    guild: &str,
    title: &str,
    started: &str,
    lines: &[UtteranceContent],
) -> i64 {
    let id = state
        .store
        .create_meeting(
            Some(guild),
            Some("voice"),
            Some("mission-briefing"),
            Some(started),
        )
        .unwrap();
    state
        .store
        .save_summary(
            id,
            &json!({"title":title}),
            &json!({}),
            None,
            Some(DATE),
            None,
        )
        .unwrap();
    state.store.replace_utterances(id, lines, true).unwrap();
    id
}

#[tokio::test]
async fn search_requires_sign_in() {
    let state = dashboard().await;
    let res = Client::new(&state).get("/search?q=orbital").await;
    assert_eq!(res.status, 303);
    assert_eq!(
        res.headers[header::LOCATION],
        "/login?next=%2Fsearch%3Fq%3Dorbital"
    );
}

#[tokio::test]
async fn search_groups_matching_lines_in_the_selected_server() {
    let state = dashboard().await;
    transcript(
        &state,
        "g1",
        "Other server briefing",
        DATE,
        &[utterance("Orbital sensor maintenance", 0)],
    );
    let first = transcript(
        &state,
        "g2",
        "Lab review",
        "2026-01-03 10:00:00",
        &[utterance("Orbital sensor calibration", 0)],
    );
    let second = transcript(
        &state,
        "g2",
        "Launch briefing",
        DATE,
        &[
            utterance("<script> Orbital sensor sweep", 2_000),
            utterance("Verify the orbital-sensor relay", 5_000),
            utterance("Unrelated flight plan", 8_000),
        ],
    );
    let reader = member(&state, "reader", &PASSWORD, false);
    let client = Client::new(&state).member(&state, reader);
    let res = client
        .raw(
            "GET",
            "/search?q=orbital+sensor",
            None,
            &[("cookie", "parley_guild=g2")],
        )
        .await;
    assert_eq!(res.status, 200);
    assert!(res.text.contains("3 results"));
    assert!(!res.text.contains("Showing the first"));
    assert!(res.text.contains(r#"value="orbital sensor""#));
    assert_eq!(res.text.matches("Launch briefing").count(), 1);
    assert_eq!(res.text.matches("Lab review").count(), 1);
    assert!(res.text.find("Lab review").unwrap() < res.text.find("Launch briefing").unwrap());
    assert!(!res.text.contains("Other server briefing"));
    assert!(!res.text.contains("Unrelated flight plan"));
    assert!(res.text.contains("#mission-briefing"));
    assert!(res.text.contains("Jan 2"));
    assert!(res.text.contains("Alice"));
    assert!(res.text.contains("00:05"));
    assert!(res.text.contains("<mark "));
    assert!(res.text.contains(">Orbital sensor</mark>"));
    assert!(res.text.contains(">orbital-sensor</mark>"));
    assert!(res.text.contains("&lt;script&gt;") || res.text.contains("&#60;script&#62;"));
    assert!(!res.text.contains("<script> Orbital sensor"));

    for (meeting, hits) in [(first, 1), (second, 2)] {
        for line in state
            .store
            .list_utterances(meeting)
            .unwrap()
            .iter()
            .take(hits)
        {
            assert!(res.text.contains(&format!(
                r#"href="/meetings/{meeting}/transcript#line-{}""#,
                line.id
            )));
        }
    }
}

#[tokio::test]
async fn search_treats_fts_punctuation_as_literal_and_rejects_non_searchable_queries() {
    let state = dashboard().await;
    transcript(
        &state,
        "g1",
        "Launch briefing",
        DATE,
        &[
            utterance("sensor ready", 0),
            utterance("C# release 5", 1_000),
        ],
    );
    let client = Client::changed_admin(&state);
    for (path, term) in [("/search?q=C%23", "C"), ("/search?q=5", "5")] {
        let res = client.get(path).await;
        assert_eq!(res.status, 200, "{path}");
        assert!(res.text.contains(&format!(">{term}</mark>")), "{path}");
    }
    let absent = client.get("/search?q=x").await;
    assert!(absent.text.contains("No matching transcript lines"));
    for path in [
        "/search?q=%22sensor",
        "/search?q=sensor%2A",
        "/search?q=sensor%28",
    ] {
        let res = client.get(path).await;
        assert_eq!(res.status, 200, "{path}");
        assert!(res.text.contains(">sensor</mark>"), "{path}");
    }
    for path in [
        "/search?q=%22",
        "/search?q=%2A",
        "/search?q=%28",
        "/search?q=%00sensor",
    ] {
        let res = client.get(path).await;
        assert_eq!(res.status, 200, "{path}");
        assert!(res.text.contains(r#"role="alert""#), "{path}");
    }

    let res = client.get("/search?q=%22%3E%3Cscript%3E").await;
    assert_eq!(res.status, 200);
    assert!(!res.text.contains(r#"value=""><script>"#));
    assert!(
        res.text.contains(r#"value="&#34;&#62;&#60;script&#62;""#)
            || res.text.contains(r#"value="&quot;&gt;&lt;script&gt;""#)
    );
}

#[tokio::test]
async fn search_limits_to_the_first_fifty_lines_in_meeting_order() {
    let state = dashboard().await;
    let mut lines = (0..50)
        .rev()
        .map(|i| utterance(&format!("sensor reading-{i:02}."), i * 1_000))
        .collect::<Vec<_>>();
    lines.push(utterance("sensor first-timestamp-tie", 0));
    transcript(&state, "g1", "Sensor readings", DATE, &lines);
    let res = Client::changed_admin(&state).get("/search?q=sensor").await;
    assert_eq!(res.status, 200);
    assert!(res.text.contains("<title>Search · Parley</title>"));
    assert!(
        res.text
            .contains("Showing the first 50 results. Add a word to narrow them.")
    );
    assert_eq!(res.text.matches(">sensor</mark>").count(), 50);
    assert!(!res.text.contains("reading-49."));
    let mut previous = res.text.find("reading-00.").unwrap();
    let tie = res.text.find("first-timestamp-tie").unwrap();
    assert!(previous < tie);
    previous = tie;
    for i in 1..49 {
        let position = res.text.find(&format!("reading-{i:02}.")).unwrap();
        assert!(previous < position, "reading {i}");
        previous = position;
    }
}

#[tokio::test]
async fn search_uses_the_meeting_date_when_no_title_exists() {
    let state = dashboard().await;
    let id = meeting(&state, "g1", "voice", "mission-briefing");
    state
        .store
        .replace_utterances(id, &[utterance("Sensor ready", 0)], true)
        .unwrap();
    let res = Client::changed_admin(&state).get("/search?q=sensor").await;
    assert_eq!(res.status, 200);
    assert!(res.text.contains("1 result"));
    assert!(res.text.contains("10:00 AM</h2>"));
    assert!(!res.text.contains("Untitled meeting"));
}

#[tokio::test]
async fn search_shows_empty_and_no_server_states() {
    let state = dashboard().await;
    let client = Client::changed_admin(&state);
    for path in ["/search", "/search?q=++"] {
        let res = client.get(path).await;
        assert_eq!(res.status, 200);
        assert!(res.text.contains("Enter a word or phrase"));
    }
    let res = client.get("/search?q=nonexistent").await;
    assert_eq!(res.status, 200);
    assert!(!res.text.contains("0 results"));
    assert!(res.text.contains("No matching transcript lines"));

    let state = super::state().await;
    let res = Client::changed_admin(&state).get("/search?q=orbital").await;
    assert_eq!(res.status, 200);
    assert!(res.text.contains(">No Discord server yet</h2>"));
    assert!(!res.text.contains("Select a server to search"));
    assert!(!res.text.contains(r#"id="transcript-query""#));
}

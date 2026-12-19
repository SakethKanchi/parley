use super::*;

#[tokio::test]
async fn signed_out_analytics_redirects_to_login() {
    let state = dashboard().await;
    let res = Client::new(&state).get("/analytics").await;
    assert_eq!(res.status, 303);
    assert_eq!(res.headers[header::LOCATION], "/login?next=%2Fanalytics");
}

#[tokio::test]
async fn member_sees_server_figures_and_participation() {
    let state = dashboard().await.with_clock(|| 1_773_030_600_000);
    let id = member(&state, "analyst", &PASSWORD, false);
    let first = dated_meeting(&state, "g2", "2026-01-02T18:00:00Z");
    let second = dated_meeting(&state, "g2", "2026-01-02T19:00:00Z");
    dated_meeting(&state, "g2", "2026-03-04T19:00:00Z");
    let other = meeting(&state, "g1", "voice", "Other server");
    for (meeting, user, name) in [
        (first, "u1", "Alice"),
        (second, "u1", "Alice"),
        (first, "u2", "Blair"),
        (first, "u3", "Casey"),
        (other, "u4", "Other speaker"),
    ] {
        state
            .store
            .add_attendee(meeting, Some(user), Some(name))
            .unwrap();
    }
    state
        .store
        .replace_utterances(first, &[utterance("Hello", 0)], true)
        .unwrap();
    summary(
        &state,
        first,
        &json!([
            {"displayName":"Blair","ms":60000,"words":90},
            {"displayName":"Alice","ms":120000,"words":40}
        ]),
    );
    summary(
        &state,
        other,
        &json!([{"displayName":"Other speaker","ms":900000,"words":200}]),
    );
    seed_todos(
        &state,
        "g2",
        first,
        &[
            (Some("Alice"), "Done task"),
            (Some("Alice"), "Open task"),
            (Some("Blair"), "Deleted task"),
        ],
    );
    for todo in state.store.list_todos("g2", Default::default()).unwrap() {
        match todo.task.as_str() {
            "Done task" => {
                state
                    .store
                    .update_todo(
                        todo.id,
                        &store::TodoPatch {
                            done: Some(true),
                            task: None,
                            assignees: Some(vec![
                                store::TodoAssignee {
                                    user_id: Some("u1".into()),
                                    name: Some("Alice".into()),
                                },
                                store::TodoAssignee {
                                    user_id: Some("u2".into()),
                                    name: Some("Blair".into()),
                                },
                            ]),
                        },
                    )
                    .unwrap();
            }
            "Deleted task" => {
                state.store.delete_todo(todo.id).unwrap();
            }
            _ => {}
        }
    }
    let client = Client::new(&state).member(&state, id);
    let res = client
        .raw("GET", "/analytics", None, &[("cookie", "parley_guild=g2")])
        .await;

    assert_eq!(res.status, 200);
    assert!(
        res.text
            .contains(r#"href="/analytics" aria-current="page""#)
    );
    assert!(!res.text.contains(r#"href="/settings""#));
    assert!(!res.text.contains("Other speaker"));
    assert!(res.text.contains(">3</dd>") && res.text.contains("2 active days"));
    assert!(res.text.contains(">3m</dd>") && res.text.contains("1 utterance"));
    assert!(res.text.contains(">1.5</dd>"));
    assert!(res.text.contains(">2</dd>") && res.text.contains("1 open · 50% done"));

    let table = res.text.split_once("<table").unwrap().1;
    for (name, meetings, duration, tasks) in [
        ("Alice", "2", "2m", "1 / 2"),
        ("Blair", "1", "1m", "1 / 1"),
        ("Casey", "1", "0m", "0 / 0"),
    ] {
        assert!(
            table.split("<tr").any(|row| row.contains(name)
                && row.contains(&format!(">{meetings}</td>"))
                && row.contains(&format!(">{duration}</td>"))
                && row.contains(&format!(">{tasks}</td>"))),
            "{name}"
        );
    }
}

#[tokio::test]
async fn participation_includes_an_assignee_who_never_attended_or_spoke() {
    let state = dashboard().await;
    let id = dated_meeting(&state, "g1", "2026-01-02T18:00:00Z");
    seed_todos(
        &state,
        "g1",
        id,
        &[(Some("Only assignee"), "Check the recording")],
    );
    let res = Client::changed_admin(&state).get("/analytics").await;
    assert_eq!(res.status, 200);
    assert!(res.text.contains(">0m</dd>"));
    assert!(res.text.contains("No speaker data yet"));
    let table = res.text.split_once("<table").unwrap().1;
    let row = table
        .split("<tr")
        .find(|row| row.contains("Only assignee"))
        .unwrap();
    assert!(row.contains(">0</td>"));
    assert!(row.contains(">0m</td>"));
    assert!(row.contains(">0 / 1</td>"));
}

#[tokio::test]
async fn timeline_spans_thirty_local_days_across_dst() {
    let state = dashboard().await.with_clock(|| 1_773_030_600_000); // Mar 9, 2026, 04:30 UTC
    for start in [
        "2026-02-08T04:59:00Z", // Before the local window.
        "2026-02-08T05:00:00Z", // First local day.
        "2026-03-08T04:30:00Z", // Mar 7 in New York.
        "2026-03-08T06:00:00+01:00",
        "2026-03-09 03:50:00",  // Legacy SQLite, Mar 8 in New York.
        "2026-03-09T04:00:00Z", // Mar 9 in New York.
    ] {
        dated_meeting(&state, "g1", start);
    }
    let client = Client::changed_admin(&state);
    let res = client
        .raw(
            "GET",
            "/analytics",
            None,
            &[("cookie", "parley_tz=America%2FNew_York")],
        )
        .await;

    assert_eq!(res.status, 200);
    let chart = res
        .text
        .split_once(r#"id="meeting-timeline""#)
        .unwrap()
        .1
        .split_once("</figure>")
        .unwrap()
        .0;
    assert_eq!(chart.matches("<svg").count(), 30);
    for label in [
        "Feb 8, 2026 · 1 meeting",
        "Feb 9, 2026 · 0 meetings",
        "Mar 7, 2026 · 1 meeting",
        "Mar 8, 2026 · 2 meetings",
        "Mar 9, 2026 · 1 meeting",
    ] {
        assert!(chart.contains(label), "{label}");
    }
    assert!(!chart.contains("Feb 7, 2026"));
    // The bars never overflow, so the figure is not a tab stop; the details list carries the data.
    assert!(!chart.contains("tabindex"));
    let disclosure = chart.split_once("<details").unwrap().1;
    assert!(disclosure.contains(">View daily meeting counts</summary>"));
    let summary = disclosure
        .split_once(r#"<ul aria-label="Days with meetings""#)
        .unwrap()
        .1
        .split_once("</ul>")
        .unwrap()
        .0;
    assert!(summary.contains("Mar 8, 2026 · 2 meetings"));
    assert!(!summary.contains("0 meetings"));
}

#[tokio::test]
async fn talk_time_ranks_the_top_eight_speakers() {
    let state = dashboard().await;
    let id = meeting(&state, "g1", "voice", "Standup");
    let speakers: Vec<_> = (1..=9)
        .map(|i| json!({"displayName":format!("Speaker {i}"),"ms":i * 60000,"words":100 - i}))
        .collect();
    summary(&state, id, &json!(speakers));

    let res = Client::changed_admin(&state).get("/analytics").await;
    assert_eq!(res.status, 200);
    let (_, talk) = res.text.split_once(">Talk time by person</h2>").unwrap();
    let (talk, _) = talk.split_once("</ol>").unwrap();
    assert_rank(talk, (2..=9).rev());
    assert!(!talk.contains("Speaker 1"));
    assert!(talk.contains("91 words"));
}

#[tokio::test]
async fn timeline_explains_when_every_meeting_is_older_than_thirty_days() {
    let state = dashboard().await.with_clock(|| 1_773_030_600_000); // Mar 9, 2026
    dated_meeting(&state, "g1", "2026-01-02T12:00:00Z");
    let res = Client::changed_admin(&state).get("/analytics").await;
    assert_eq!(res.status, 200);
    assert!(res.text.contains("No meetings in the last 30 days."));
    assert!(!res.text.contains("No meetings yet"));
}

#[tokio::test]
async fn analytics_distinguishes_no_server_no_meetings_and_no_speakers() {
    let empty = state().await;
    let res = Client::changed_admin(&empty).get("/analytics").await;
    assert_eq!(res.status, 200);
    assert!(res.text.contains(">No Discord server yet</h2>"));

    let state = dashboard().await;
    let client = Client::changed_admin(&state);
    let res = client.get("/analytics").await;
    assert_eq!(res.status, 200);
    assert!(res.text.contains("No meetings yet"));
    assert!(res.text.contains(">0</dd>") && res.text.contains("0 open · 0% done"));
    assert!(!res.text.contains("NaN"));

    meeting(&state, "g1", "voice", "Standup");
    let res = client.get("/analytics").await;
    assert_eq!(res.status, 200);
    assert!(!res.text.contains("No meetings yet"));
    assert!(res.text.contains("No speaker data yet"));
    assert!(res.text.contains("No participation data yet"));
}

#[tokio::test]
async fn analytics_load_failure_renders_an_inline_error() {
    let state = dashboard().await;
    let id = meeting(&state, "g1", "voice", "Standup");
    summary(&state, id, &json!({"invalid":"talk time"}));
    let res = Client::changed_admin(&state).get("/analytics").await;
    assert_eq!(res.status, 500);
    assert!(res.text.contains(r#"role="alert""#));
    assert!(res.text.contains("Could not load analytics"));
}

fn dated_meeting(state: &AppState, guild: &str, date: &str) -> i64 {
    state
        .store
        .create_meeting(Some(guild), Some("voice"), Some("Standup"), Some(date))
        .unwrap()
}

fn summary(state: &AppState, id: i64, talk: &Value) {
    state
        .store
        .save_summary(id, &json!({"title":"Standup"}), talk, None, None, None)
        .unwrap();
}

fn assert_rank(mut html: &str, order: impl IntoIterator<Item = i32>) {
    for i in order {
        html = html.split_once(&format!("Speaker {i}")).unwrap().1;
    }
}

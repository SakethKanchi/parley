use super::*;

fn history_row(state: &AppState, channel: &str, name: &str, started: &str, title: &str) -> i64 {
    let id = state
        .store
        .create_meeting(Some("g1"), Some(channel), Some(name), Some(started))
        .unwrap();
    state.store.set_meeting_status(id, "done", None).unwrap();
    state
        .store
        .save_summary(
            id,
            &json!({"title": title, "tldr": "The team agreed to ship Friday."}),
            &json!([]),
            None,
            None,
            None,
        )
        .unwrap();
    id
}

fn live_session(id: i64, guild: &str, channel: &str, name: &str, phase: &str) -> LiveMeeting {
    LiveMeeting {
        meeting_id: id,
        guild_id: guild.into(),
        channel_id: channel.into(),
        channel_name: name.into(),
        started_at: DATE.into(),
        stopped_at: (phase == "processing").then(|| DATE.into()),
        phase: phase.into(),
    }
}

#[tokio::test]
async fn filtered_meetings_redirect_signed_out_visitors() {
    let state = dashboard().await;
    let response = Client::new(&state).get("/?channel=c1").await;
    assert_eq!(response.status, 303);
    assert_eq!(
        response.headers[header::LOCATION],
        "/login?next=%2F%3Fchannel%3Dc1"
    );
}

#[tokio::test]
async fn meetings_group_by_day_and_sort_by_start_time_in_the_viewers_zone() {
    let now = chrono::DateTime::parse_from_rfc3339("2026-01-02T03:00:00Z").unwrap();
    let state = dashboard()
        .await
        .with_clock(move || now.timestamp_millis() as u64);
    let newer = history_row(
        &state,
        "c1",
        "planning",
        "2026-01-02T01:30:00Z",
        "Newer today",
    );
    let older = history_row(
        &state,
        "c1",
        "planning",
        "2026-01-01T17:00:00Z",
        "Older today",
    );
    history_row(
        &state,
        "c1",
        "planning",
        "2025-12-31T17:00:00Z",
        "Yesterday sync",
    );
    history_row(
        &state,
        "c1",
        "planning",
        "2025-12-28T17:00:00Z",
        "Weekly sync",
    );
    history_row(
        &state,
        "c1",
        "planning",
        "2025-12-20T17:00:00Z",
        "Earlier work",
    );
    state
        .store
        .set_meeting_status(newer, "done", Some("2026-01-02T01:58:00Z"))
        .unwrap();
    state
        .store
        .add_attendee(newer, Some("u1"), Some("Maya Chen"))
        .unwrap();
    seed_todos(
        &state,
        "g1",
        newer,
        &[(None, "Open task"), (None, "Finished task")],
    );
    let client = Client::changed_admin(&state);
    let tasks = client.get("/api/guilds/g1/todos").await.json();
    let closed = tasks
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["task"] == "Finished task")
        .unwrap();
    let updated = client
        .send(
            "PATCH",
            &format!("/api/todos/{}", closed["id"]),
            Some(json!({"done":true})),
        )
        .await;
    assert_eq!(updated.status, 200);
    let response = client
        .raw(
            "GET",
            "/",
            None,
            &[("cookie", "parley_tz=America%2FNew_York")],
        )
        .await;
    assert_eq!(response.status, 200);
    let page = response.text;
    let ordered = [
        ">Today<".to_owned(),
        format!("href=\"/meetings/{newer}\""),
        format!("href=\"/meetings/{older}\""),
        ">Yesterday<".into(),
        "Yesterday sync".into(),
        ">This week<".into(),
        "Weekly sync".into(),
        ">Earlier<".into(),
        "Earlier work".into(),
    ];
    let mut rest = page.as_str();
    for expected in ordered {
        rest = rest
            .split_once(&expected)
            .unwrap_or_else(|| panic!("missing or misplaced {expected}"))
            .1;
    }
    for expected in [
        "The team agreed to ship Friday.",
        "Maya Chen",
        "1/2",
        "28m",
        "8:30 PM",
    ] {
        assert!(page.contains(expected), "missing {expected}");
    }
}

#[tokio::test]
async fn rows_show_each_speakers_share_of_the_talk_time() {
    let state = dashboard().await;
    let id = history_row(&state, "c1", "planning", DATE, "Standup");
    let client = Client::changed_admin(&state);
    assert!(!client.get("/").await.text.contains("width:75%"));
    state
        .store
        .save_summary(
            id,
            &json!({"title": "Standup"}),
            &json!([
                {"displayName": "Alice", "ms": 1_000},
                {"displayName": "Bob", "ms": 3_000}
            ]),
            None,
            None,
            None,
        )
        .unwrap();
    let page = client.get("/").await.text;
    let bob = page.find(r#"title="Bob" style="width:75%"#).unwrap();
    assert!(bob < page.find(r#"title="Alice" style="width:25%"#).unwrap());
}

#[tokio::test]
async fn legacy_sqlite_meetings_keep_their_date_and_duration() {
    let now = chrono::DateTime::parse_from_rfc3339("2026-01-02T12:00:00Z").unwrap();
    let state = dashboard()
        .await
        .with_clock(move || now.timestamp_millis() as u64);
    let id = state
        .store
        .create_meeting(
            Some("g1"),
            Some("c1"),
            Some("planning"),
            Some("2026-01-02 10:00:00"),
        )
        .unwrap();
    state
        .store
        .set_meeting_status(id, "empty", Some("2026-01-02 10:14:00"))
        .unwrap();

    let page = Client::changed_admin(&state).get("/").await.text;
    assert!(page.contains(">Today<"));
    assert!(page.contains("Jan 2, 10:00 AM"));
    assert!(page.contains("14m"));
}

#[tokio::test]
async fn channel_filter_uses_ids_and_keeps_other_servers_out() {
    let state = dashboard().await;
    let selected = history_row(&state, "c1", "planning", DATE, "The chosen meeting");
    let duplicate_name = history_row(&state, "c2", "planning", DATE, "Same name, other channel");
    let other_server = meeting(&state, "g2", "c1", "private channel");
    let client = Client::changed_admin(&state);
    let page = client.get("/?channel=c1").await.text;
    assert!(page.contains(r#"href="/?channel=c1" aria-current="page""#));
    assert!(page.find(">All channels<").unwrap() < page.find(r#"href="/?channel=c1""#).unwrap());
    assert!(page.contains(&format!(r#"href="/meetings/{selected}""#)));
    assert!(!page.contains(&format!(r#"href="/meetings/{duplicate_name}""#)));
    assert!(!page.contains(&format!(r#"href="/meetings/{other_server}""#)));
    let all = client.get("/").await.text;
    assert!(all.contains("Same name, other channel"));
    let blank = client.get("/?channel=").await.text;
    assert!(blank.contains(r#"href="/" aria-current="page""#));
    assert!(blank.contains("The chosen meeting") && blank.contains("Same name, other channel"));
    assert!(!blank.contains("No meetings in this channel"));
    let second_server = client
        .raw("GET", "/", None, &[("cookie", "parley_guild=g2")])
        .await
        .text;
    assert!(second_server.contains("private channel"));
    assert!(!second_server.contains("The chosen meeting"));
}

#[tokio::test]
async fn zero_utterance_failures_show_status_and_retry_when_audio_remains() {
    let now = chrono::DateTime::parse_from_rfc3339("2026-01-02T12:00:00Z").unwrap();
    let state = dashboard()
        .await
        .with_clock(move || now.timestamp_millis() as u64);
    let failed = history_row(&state, "c1", "planning", DATE, "The old title");
    state
        .store
        .set_meeting_status(failed, "summary_failed", None)
        .unwrap();
    let audio = crate::audio_dir(&state.data_dir, failed);
    fs::create_dir_all(&audio).unwrap();
    fs::write(audio.join("1_0.pcm"), [0; 32]).unwrap();
    let unrecoverable = meeting(&state, "g1", "c1", "planning");
    state
        .store
        .set_meeting_status(unrecoverable, "transcription_failed", None)
        .unwrap();
    let client = Client::changed_admin(&state);
    let page = client.get("/?channel=c1").await.text;
    assert!(page.contains("Summary failed"));
    assert!(page.contains("Transcription failed"));
    assert!(page.contains("Jan 2, 10:00 AM"));
    assert!(!page.contains("The old title"));
    assert!(page.contains(&format!(
        r#"method="post" action="/meetings/{failed}/retry""#
    )));
    assert!(page.contains(r#"name="next" value="/?channel=c1""#));
    assert!(page.contains(&format!(r#"hx-post="/meetings/{failed}/retry""#)));
    assert!(page.contains(r#"hx-disable="find button""#));
    assert!(page.contains("Retrying…"));
    assert!(!page.contains(&format!("/meetings/{unrecoverable}/retry")));
    assert!(!page.contains("0/0"));
    assert_eq!(
        page.matches("Open / total action items: </span>—").count(),
        2
    );

    let retry_slot = format!("retry-feedback-{failed}");
    assert!(page.contains(&format!(r##"hx-target="#{retry_slot}""##)));
    assert!(page.contains(&format!(r#"id="{retry_slot}""#)));
    fs::remove_file(audio.join("1_0.pcm")).unwrap();
    let failed_retry = client
        .raw(
            "POST",
            &format!("/meetings/{failed}/retry"),
            Some("next=%2F%3Fchannel%3Dc1"),
            &[FORM, ("hx-request", "true")],
        )
        .await;
    assert!(failed_retry.text.contains("cannot be retried"));
    assert!(failed_retry.text.contains(r#"role="alert""#));
    assert!(!failed_retry.headers.contains_key("hx-retarget"));
}

#[tokio::test]
async fn partial_transcriptions_offer_admin_retry_only_when_audio_remains() {
    let state = dashboard().await;
    let retryable = history_row(&state, "c1", "planning", DATE, "Partial with audio");
    let no_audio = history_row(&state, "c1", "planning", DATE, "Partial without audio");
    for id in [retryable, no_audio] {
        state
            .store
            .replace_utterances(id, &[utterance("Recovered some speech", 0)], false)
            .unwrap();
    }
    let audio = crate::audio_dir(&state.data_dir, retryable);
    fs::create_dir_all(&audio).unwrap();
    fs::write(audio.join("1_0.pcm"), [0; 32]).unwrap();

    let admin = Client::changed_admin(&state);
    let member_id = member(&state, "reader", &PASSWORD, false);
    let reader = Client::new(&state).member(&state, member_id);
    assert_eq!(
        reader
            .get(&format!("/api/meetings/{retryable}"))
            .await
            .json()["retry"]["eligible"],
        true
    );
    let page = admin.get("/").await.text;
    assert!(page.contains("Partial with audio"));
    assert!(page.contains("Transcription incomplete"));
    assert!(page.contains(&format!("/meetings/{retryable}/retry")));
    assert!(!page.contains(&format!("/meetings/{no_audio}/retry")));

    let page = reader.get("/").await.text;
    assert!(page.contains("Transcription incomplete"));
    assert!(!page.contains(&format!("/meetings/{retryable}/retry")));
}

#[tokio::test]
async fn processing_distinguishes_active_sessions_from_stuck_rows() {
    let now = chrono::DateTime::parse_from_rfc3339("2026-01-02T12:00:00Z").unwrap();
    let mut state = dashboard()
        .await
        .with_clock(move || now.timestamp_millis() as u64);
    let active = meeting(&state, "g1", "c1", "active processing channel");
    let stuck = meeting(&state, "g1", "c2", "stalled processing channel");
    for (id, end) in [
        (active, "2026-01-02T10:28:00Z"),
        (stuck, "2026-01-02T10:29:00Z"),
    ] {
        state
            .store
            .set_meeting_status(id, "processing", Some(end))
            .unwrap();
    }
    state.bot = Some(Arc::new(FakeBot {
        sessions: Mutex::new(vec![live_session(
            active,
            "g1",
            "c1",
            "active processing channel",
            "processing",
        )]),
        ..Default::default()
    }));
    let client = Client::changed_admin(&state);
    let ongoing = client.get("/?channel=c1").await.text;
    assert!(ongoing.contains(">Processing<"));
    assert!(!ongoing.contains("Stuck processing"));
    assert!(!ongoing.contains("Recording ·"));
    let stale = client.get("/?channel=c2").await.text;
    assert!(stale.contains("Stuck processing"));
    assert!(!stale.contains(&format!("/meetings/{stuck}/retry")));
}

#[tokio::test]
async fn detached_states_agree_with_reader_and_never_poll() {
    let now = chrono::DateTime::parse_from_rfc3339("2026-01-03T12:00:00Z").unwrap();
    let state = dashboard()
        .await
        .with_clock(move || now.timestamp_millis() as u64);
    let interrupted = meeting(&state, "g1", "recording", "orphaned");
    let stuck = meeting(&state, "g1", "processing", "unfinished");
    state
        .store
        .set_meeting_status(stuck, "processing", Some(DATE))
        .unwrap();
    let client = Client::changed_admin(&state);

    for (id, channel, label) in [
        (interrupted, "recording", "Recording interrupted"),
        (stuck, "processing", "Stuck processing"),
    ] {
        assert!(
            client
                .get(&format!("/?channel={channel}"))
                .await
                .text
                .contains(label)
        );
        let path = format!("/meetings/{id}");
        let page = client.get(&path).await.text;
        assert!(page.contains(label));
        assert!(!page.contains("still being recorded or processed"));
        assert!(!page.contains("bg-live"));
        assert!(!page.contains("every 5s"));
        let response = client
            .raw(
                "GET",
                &format!("{path}?poll=true"),
                None,
                &[("hx-request", "true")],
            )
            .await;
        assert_eq!(response.headers["hx-refresh"], "true");
    }
}

#[tokio::test]
async fn recordings_are_server_scoped_and_only_admins_see_stop() {
    let now = chrono::DateTime::parse_from_rfc3339("2026-01-02T10:14:02Z").unwrap();
    let mut state = dashboard()
        .await
        .with_clock(move || now.timestamp_millis() as u64);
    let recording = meeting(&state, "g1", "c1", "live room");
    state.bot = Some(Arc::new(FakeBot {
        sessions: Mutex::new(vec![
            live_session(recording, "g1", "c1", "live room", "recording"),
            live_session(900, "g2", "c2", "other server recording", "recording"),
        ]),
        members: vec![
            VoiceMember {
                id: "u1".into(),
                display_name: "Maya Chen".into(),
                bot: false,
            },
            VoiceMember {
                id: "b1".into(),
                display_name: "Voice bot".into(),
                bot: true,
            },
        ],
        ..Default::default()
    }));
    let recorded = history_row(&state, "c3", "planning", DATE, "Completed notes");
    let admin = Client::changed_admin(&state);
    let member_id = member(&state, "reader", &PASSWORD, false);
    let reader = Client::new(&state).member(&state, member_id);
    for (client, can_stop) in [(admin, true), (reader, false)] {
        let page = client.get("/").await.text;
        assert!(page.find("Recording · 14:02").unwrap() < page.find("Completed notes").unwrap());
        assert!(page.contains("Maya Chen") && !page.contains("Voice bot"));
        assert!(!page.contains("other server recording"));
        assert!(!page.contains(&format!(r#"href="/meetings/{recording}""#)));
        assert!(page.contains(&format!(r#"href="/meetings/{recorded}""#)));
        assert_eq!(
            page.contains(r#"method="post" action="/live/stop""#),
            can_stop
        );
        assert_eq!(page.contains(r#"name="channel" value="c1""#), can_stop);
        if can_stop {
            assert!(page.contains(r#"aria-label="Stop recording in #live room""#));
            assert!(page.contains(r#"name="guild" value="g1""#));
        }
    }
}

#[tokio::test]
async fn recording_rows_and_attendees_have_a_stable_order_and_show_overflow() {
    let mut state = dashboard().await;
    state.bot = Some(Arc::new(FakeBot {
        sessions: Mutex::new(vec![
            live_session(2, "g1", "c2", "Second room", "recording"),
            live_session(1, "g1", "c1", "First room", "recording"),
        ]),
        members: ["Will", "Val", "Tess", "May", "Ada"]
            .into_iter()
            .map(|name| VoiceMember {
                id: name.into(),
                display_name: name.into(),
                bot: false,
            })
            .collect(),
        ..Default::default()
    }));

    let page = Client::changed_admin(&state).get("/").await.text;
    assert!(page.find("#First room").unwrap() < page.find("#Second room").unwrap());
    assert!(page.find(r#"title="Ada""#).unwrap() < page.find(r#"title="Val""#).unwrap());
    assert!(!page.contains(r#"title="Will""#));
    assert!(page.contains(">+1<"));
    assert!(page.contains("Will"));
}

#[tokio::test]
async fn channel_filter_includes_only_recordings_in_the_selected_channel() {
    let mut state = dashboard().await;
    let live = meeting(&state, "g1", "c1", "live room");
    state.bot = Some(Arc::new(FakeBot {
        sessions: Mutex::new(vec![live_session(
            live,
            "g1",
            "c1",
            "live room",
            "recording",
        )]),
        ..Default::default()
    }));
    history_row(&state, "c2", "planning", DATE, "Planning notes");
    let client = Client::changed_admin(&state);

    let live_only = client.get("/?channel=c1").await.text;
    assert!(live_only.contains("Recording ·"));
    assert!(!live_only.contains("Planning notes"));
    assert!(!live_only.contains("No meetings in this channel"));

    let notes_only = client.get("/?channel=c2").await.text;
    assert!(notes_only.contains("Planning notes"));
    assert!(!notes_only.contains("Recording ·"));

    let empty = client.get("/?channel=missing").await.text;
    assert!(!empty.contains("Recording ·"));
    assert!(empty.contains("No meetings in this channel"));
}

#[tokio::test]
async fn malformed_htmx_channel_filter_returns_an_inline_error() {
    let state = dashboard().await;
    let res = Client::changed_admin(&state)
        .raw(
            "GET",
            "/?channel=c1&channel=c2",
            None,
            &[("hx-request", "true")],
        )
        .await;
    assert_eq!(res.status, 400);
    assert_eq!(res.headers["hx-retarget"], "#meeting-list-feedback");
    assert!(res.text.contains(r#"role="alert""#));
    assert!(!res.text.contains("<!doctype"));
}

#[tokio::test]
async fn empty_states_distinguish_no_server_no_history_and_no_channel_matches() {
    let no_servers = state().await;
    let admin = Client::changed_admin(&no_servers);
    let reader = member(&no_servers, "reader", "password", false);
    let reader = Client::new(&no_servers).member(&no_servers, reader);
    for path in ["/", "/live", "/action-items", "/analytics", "/search"] {
        let page = admin.get(path).await;
        assert_eq!(page.status, 200, "{path}");
        assert!(page.text.contains(">No Discord server yet</h2>"), "{path}");
        assert!(page.text.contains(">Invite the bot</a>"), "{path}");
        let page = reader.get(path).await;
        assert_eq!(page.status, 200, "{path}");
        assert!(page.text.contains(">No Discord server yet</h2>"), "{path}");
        assert!(!page.text.contains(">Invite the bot</a>"), "{path}");
        assert!(page.text.contains("Ask a Parley admin"), "{path}");
    }

    let state = dashboard().await;
    let client = Client::changed_admin(&state);
    assert!(client.get("/").await.text.contains("No meetings yet"));
    history_row(&state, "c1", "planning", DATE, "Meeting in planning");
    let page = client.get("/?channel=missing").await.text;
    assert!(page.contains("No meetings in this channel"));
    assert!(!page.contains("Meeting in planning"));
}

#[tokio::test]
async fn meetings_list_does_not_inherit_the_api_hundred_row_limit() {
    let state = dashboard().await;
    let first = meeting(&state, "g1", "c1", "planning");
    state
        .store
        .set_meeting_status(first, "empty", None)
        .unwrap();
    for _ in 0..100 {
        let id = meeting(&state, "g1", "c1", "planning");
        state.store.set_meeting_status(id, "empty", None).unwrap();
    }

    let client = Client::changed_admin(&state);
    assert_eq!(
        client
            .get("/api/guilds/g1/meetings")
            .await
            .json()
            .as_array()
            .unwrap()
            .len(),
        100
    );
    let page = client.get("/").await.text;
    assert!(page.contains(&format!(r#"href="/meetings/{first}""#)));
}

#[tokio::test]
async fn a_dashboard_retry_in_progress_is_processing_not_stuck() {
    let now = chrono::DateTime::parse_from_rfc3339("2026-01-03T12:00:00Z").unwrap();
    let state = dashboard()
        .await
        .with_clock(move || now.timestamp_millis() as u64);
    let id = meeting(&state, "g1", "c1", "retried yesterday");
    state
        .store
        .set_meeting_status(id, "processing", Some("2026-01-02T10:29:00Z"))
        .unwrap();
    let client = Client::changed_admin(&state);
    assert!(client.get("/").await.text.contains("Stuck processing"));

    state.retrying.lock().unwrap().insert(id);
    let page = client.get("/").await.text;
    assert!(page.contains(">Processing<"));
    assert!(!page.contains("Stuck processing"));

    state
        .store
        .set_meeting_status(id, "summary_failed", None)
        .unwrap();
    let claiming = client.get("/").await.text;
    assert!(claiming.contains(">Processing<"));
    assert!(!claiming.contains(">Summary failed<"));
    assert!(!claiming.contains(&format!("/meetings/{id}/retry")));
}

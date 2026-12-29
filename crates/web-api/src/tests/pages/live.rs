use std::{future::poll_fn, pin::Pin, time::Duration};

use axum::body::HttpBody;

use super::*;

fn live_session(id: i64, guild: &str, channel: &str, name: &str, phase: &str) -> LiveMeeting {
    LiveMeeting {
        meeting_id: id,
        guild_id: guild.into(),
        channel_id: channel.into(),
        channel_name: name.into(),
        started_at: DATE.into(),
        stopped_at: (phase == "processing").then(|| "2026-01-02 10:38:00".into()),
        phase: phase.into(),
    }
}

#[tokio::test]
async fn live_and_stream_require_sign_in() {
    let state = dashboard().await;
    let client = Client::new(&state);
    let page = client.get("/live").await;
    assert_eq!(page.status, 303);
    assert_eq!(page.headers[header::LOCATION], "/login?next=%2Flive");
    let stream = client.get("/live/stream").await;
    assert_eq!(stream.status, 401);
    assert!(!stream.headers.contains_key(header::LOCATION));
}

#[tokio::test]
async fn live_lists_recordings_and_processing_only_for_selected_server() {
    let now = chrono::DateTime::parse_from_rfc3339("2026-01-02T10:14:02Z").unwrap();
    let mut state = dashboard()
        .await
        .with_clock(move || now.timestamp_millis() as u64);
    let recording = meeting(&state, "g1", "c1", "mission briefing");
    let processing = meeting(&state, "g1", "c2", "lab");
    state
        .store
        .set_meeting_status(processing, "processing", None)
        .unwrap();
    state
        .store
        .add_attendee(processing, Some("u2"), Some("Captain Valor"))
        .unwrap();
    state.bot = Some(Arc::new(FakeBot {
        sessions: Mutex::new(vec![
            live_session(recording, "g1", "c1", "mission briefing", "recording"),
            live_session(processing, "g1", "c2", "lab", "processing"),
            live_session(999, "g2", "c3", "other server room", "recording"),
        ]),
        members: vec![VoiceMember {
            id: "u1".into(),
            display_name: "Maya Chen".into(),
            bot: false,
        }],
        ..Default::default()
    }));
    let client = Client::changed_admin(&state);
    let page = client.get("/live").await;
    assert_eq!(page.status, 200);
    assert!(page.text.contains("#mission briefing") && page.text.contains("14:02"));
    assert!(page.text.contains("Maya Chen") && page.text.contains("Captain Valor"));
    assert!(page.text.contains("Transcribing") && page.text.contains("38m"));
    assert!(
        page.text
            .contains(&format!(r#"href="/meetings/{processing}""#))
    );
    assert!(!page.text.contains("other server room"));
    state
        .store
        .replace_utterances(processing, &[utterance("Pipeline transcript", 0)], true)
        .unwrap();
    assert!(client.get("/live").await.text.contains("Writing notes"));

    let switched = client.form("/guild", "guild=g2&next=/live").await;
    let other = client
        .raw("GET", "/live", None, &[("cookie", &switched.cookie())])
        .await;
    assert!(other.text.contains("other server room"));
    assert!(!other.text.contains("mission briefing") && !other.text.contains("Captain Valor"));
}

#[tokio::test]
async fn sidebar_dot_only_appears_while_selected_server_is_recording() {
    let mut state = dashboard().await;
    let bot = Arc::new(FakeBot {
        sessions: Mutex::new(vec![live_session(
            999,
            "g2",
            "c3",
            "other server room",
            "recording",
        )]),
        ..Default::default()
    });
    state.bot = Some(bot.clone());
    let client = Client::changed_admin(&state);
    let page = client.get("/").await.text;
    assert!(!page.contains("Recording in progress"));
    assert!(
        client
            .get("/live")
            .await
            .text
            .contains("Nothing live right now")
    );
    bot.sessions
        .lock()
        .unwrap()
        .push(live_session(1, "g1", "c1", "standup", "recording"));
    assert!(client.get("/").await.text.contains("Recording in progress"));
    bot.sessions.lock().unwrap()[1].phase = "processing".into();
    assert!(!client.get("/").await.text.contains("Recording in progress"));
}

#[tokio::test]
async fn only_admins_can_stop_with_htmx_or_redirect_and_cannot_stop_another_server() {
    let mut state = dashboard().await;
    let bot = Arc::new(FakeBot {
        sessions: Mutex::new(vec![
            live_session(1, "g1", "c1", "standup", "recording"),
            live_session(2, "g1", "c2", "briefing", "recording"),
            live_session(999, "g2", "c3", "other server room", "recording"),
        ]),
        ..Default::default()
    });
    state.bot = Some(bot.clone());
    let id = member(&state, "reader", &PASSWORD, false);
    let reader = Client::new(&state).member(&state, id);
    let page = reader.get("/live").await.text;
    assert!(page.contains("#standup"));
    assert!(!page.contains("Stop recording"));
    let mut stream = subscribe(&reader, "/live").await;
    let fragment = next_event(&mut stream).await;
    assert!(fragment.contains("#standup"));
    assert!(!fragment.contains("Stop recording"));
    let mut stream = subscribe(&reader, "/").await;
    let fragment = next_event(&mut stream).await;
    assert!(fragment.contains("#standup"));
    assert!(!fragment.contains("Stop recording"));
    let refused = reader
        .form("/live/stop", "guild=g1&channel=c1&next=/live")
        .await;
    assert_eq!(refused.status, 403);
    assert_eq!(bot.live_meetings().len(), 3);

    let client = Client::changed_admin(&state);
    assert!(client.get("/live").await.text.contains("Stop recording"));
    assert_eq!(
        client
            .form("/live/stop", "guild=g2&channel=c3")
            .await
            .status,
        403
    );

    let fragment = client
        .raw(
            "POST",
            "/live/stop",
            Some("guild=g1&channel=c1&next=/live"),
            &[FORM, ("hx-request", "true")],
        )
        .await;
    assert_eq!(fragment.status, 200);
    assert!(fragment.text.contains("#briefing") && !fragment.text.contains("#standup"));
    assert!(!fragment.text.contains("<!doctype html>"));
    let redirect = client
        .form("/live/stop", "guild=g1&channel=c2&next=/%3Fchannel%3Dc2")
        .await;
    assert_eq!(redirect.status, 303);
    assert_eq!(redirect.headers[header::LOCATION], "/?channel=c2");
    let remaining = bot.live_meetings();
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].guild_id, "g2");
}

#[tokio::test]
async fn stop_errors_are_inline_with_and_without_htmx() {
    let mut state = dashboard().await;
    let client = Client::changed_admin(&state);
    let disconnected = client
        .form("/live/stop", "guild=g1&channel=c1&next=/live")
        .await;
    assert_eq!(disconnected.status, 400);
    assert!(disconnected.text.contains(r#"role="alert""#));
    assert!(
        disconnected
            .text
            .contains("Live recording is not managed by this server.")
    );
    let meetings = client
        .form("/live/stop", "guild=g1&channel=c1&next=/%3Fchannel%3Dc1")
        .await;
    assert_eq!(meetings.status, 400);
    assert!(meetings.text.contains("<title>Meetings · Parley</title>"));
    assert!(meetings.text.contains(r#"hx-get="/?channel=c1""#));
    assert!(
        meetings
            .text
            .contains("Live recording is not managed by this server.")
    );
    state.bot = Some(Arc::new(FakeBot::default()));
    let client = Client::changed_admin(&state);
    for headers in [&[FORM][..], &[FORM, ("hx-request", "true")][..]] {
        let stale = client
            .raw(
                "POST",
                "/live/stop",
                Some("guild=g1&channel=c1&next=/live"),
                &[headers, &[("cookie", "parley_guild=g2")]].concat(),
            )
            .await;
        assert_eq!(stale.status, 403);
        assert!(stale.text.contains(r#"role="alert""#));
        assert!(
            stale
                .text
                .contains("This page is for another server. Reload to continue.")
        );
    }
    let missing = client
        .raw(
            "POST",
            "/live/stop",
            Some("guild=g1&channel=c1&next=/live"),
            &[FORM, ("hx-request", "true")],
        )
        .await;
    assert_eq!(missing.status, 200);
    assert!(missing.text.contains(r#"role="alert""#));
    assert!(
        missing
            .text
            .contains("No active recording in that channel.")
    );
}

#[tokio::test]
async fn a_stale_stop_confirmation_leaves_the_next_recording_running() {
    let mut state = dashboard().await;
    let bot = Arc::new(FakeBot {
        sessions: Mutex::new(vec![live_session(1, "g1", "c1", "standup", "recording")]),
        ..Default::default()
    });
    state.bot = Some(bot.clone());
    let client = Client::changed_admin(&state);
    for path in ["/live", "/"] {
        let page = client.get(path).await.text;
        assert!(page.contains(r#"<input type="hidden" name="meeting" value="1">"#));
    }
    bot.sessions.lock().unwrap()[0].meeting_id = 2;

    let message = "That recording has already ended. Nothing was stopped.";
    let form = "guild=g1&channel=c1&meeting=1&next=/live";
    let inline = client
        .raw(
            "POST",
            "/live/stop",
            Some(form),
            &[FORM, ("hx-request", "true")],
        )
        .await;
    assert!(inline.text.contains(r#"role="alert""#) && inline.text.contains(message));
    assert_eq!(inline.headers["hx-retarget"], "#live-stop-feedback");
    let page = client.form("/live/stop", form).await;
    assert_eq!(page.status, 404);
    assert!(page.text.contains(message));
    assert_eq!(bot.live_meetings()[0].meeting_id, 2);

    let current = client
        .form("/live/stop", "guild=g1&channel=c1&meeting=2&next=/live")
        .await;
    assert_eq!(current.status, 303);
    assert!(bot.live_meetings().is_empty());
}

async fn subscribe(client: &Client, from: &str) -> Body {
    subscribe_to(client, from, "/live/stream").await
}

async fn subscribe_to(client: &Client, from: &str, stream: &str) -> Body {
    subscribe_with_event_id(client, from, stream, None).await
}

async fn subscribe_with_event_id(
    client: &Client,
    from: &str,
    stream: &str,
    last_id: Option<&str>,
) -> Body {
    let mut req = Request::builder()
        .uri(stream)
        .header(header::HOST, "test.local")
        .header(header::COOKIE, client.cookie.as_ref().unwrap())
        .header("hx-current-url", format!("http://test.local{from}"));
    if let Some(last_id) = last_id {
        req = req.header("last-event-id", last_id);
    }
    let req = req.body(Body::empty()).unwrap();
    let res = client.app.clone().oneshot(req).await.unwrap();
    assert_eq!(res.status(), 200);
    assert_eq!(res.headers()[header::CONTENT_TYPE], "text/event-stream");
    res.into_body()
}

async fn event(body: &mut Body) -> String {
    let frame = poll_fn(|cx| Pin::new(&mut *body).poll_frame(cx))
        .await
        .unwrap()
        .unwrap();
    String::from_utf8(frame.into_data().unwrap().to_vec()).unwrap()
}

async fn next_event(body: &mut Body) -> String {
    tokio::time::timeout(Duration::from_secs(1), event(body))
        .await
        .unwrap()
}

#[tokio::test]
async fn revoked_session_closes_an_idle_stream_with_signed_out_event() {
    let state = dashboard().await;
    let client = Client::changed_admin(&state);
    let page = client.get("/live").await;
    assert!(page.text.contains(r#"hx-sse:close="signed-out""#));
    let mut body = subscribe(&client, "/live").await;
    assert!(
        next_event(&mut body)
            .await
            .contains("Nothing live right now")
    );

    let (_, token) = client.cookie.as_deref().unwrap().split_once('=').unwrap();
    state.store.delete_session(token).unwrap();

    assert!(next_event(&mut body).await.contains("event: signed-out\n"));
    let end = tokio::time::timeout(
        Duration::from_secs(1),
        poll_fn(|cx| Pin::new(&mut body).poll_frame(cx)),
    )
    .await
    .unwrap();
    assert!(end.is_none());
    assert_eq!(client.get("/live/stream").await.status, 401);
}

#[tokio::test]
async fn an_open_live_stream_removes_stop_when_admin_access_changes() {
    let mut state = dashboard().await;
    state.bot = Some(Arc::new(FakeBot {
        sessions: Mutex::new(vec![live_session(1, "g1", "c1", "standup", "recording")]),
        ..Default::default()
    }));
    let id = member(&state, "recording-admin", &PASSWORD, true);
    let client = Client::new(&state).member(&state, id);
    let mut body = subscribe(&client, "/live").await;
    let initial = next_event(&mut body).await;
    assert!(initial.contains("Stop recording"));

    state
        .store
        .update_user(
            id,
            store::UserPatch {
                is_admin: Some(false),
                ..Default::default()
            },
        )
        .unwrap();
    let update = next_event(&mut body).await;
    assert!(update.contains("#standup"));
    assert!(!update.contains("Stop recording"));
}

#[tokio::test]
async fn stream_sends_scoped_updates_only_when_the_snapshot_changes() {
    let mut state = dashboard().await;
    let bot = Arc::new(FakeBot::default());
    state.bot = Some(bot.clone());
    let client = Client::changed_admin(&state);
    assert_eq!(client.get("/live/stream?guild=unknown").await.status, 403);
    let mut body = subscribe(&client, "/live").await;
    assert!(
        next_event(&mut body)
            .await
            .contains("Nothing live right now")
    );
    bot.sessions.lock().unwrap().push(live_session(
        999,
        "g2",
        "c2",
        "other server room",
        "recording",
    ));
    assert!(
        tokio::time::timeout(Duration::from_millis(100), event(&mut body))
            .await
            .is_err()
    );
    bot.sessions
        .lock()
        .unwrap()
        .push(live_session(1, "g1", "c1", "mission briefing", "recording"));
    let update = next_event(&mut body).await;
    assert!(update.contains("#mission briefing") && update.contains("Recording in progress"));
    assert!(update.contains(r#"hx-swap-oob="innerMorph:#live-lists""#));
    assert!(update.contains(r#"id="live-stop-1""#) && update.contains("hx-morph-skip"));
    assert!(!update.contains("other server room"));
    assert!(
        tokio::time::timeout(Duration::from_millis(100), event(&mut body))
            .await
            .is_err()
    );

    bot.sessions
        .lock()
        .unwrap()
        .retain(|session| session.guild_id == "g2");
    let ended = next_event(&mut body).await;
    assert!(ended.contains("sidebar-live-dot") && !ended.contains("Recording in progress"));
    assert!(ended.contains("Nothing live right now"));
}

#[tokio::test]
async fn stream_uses_requested_server_instead_of_selected_cookie() {
    let mut state = dashboard().await;
    state.bot = Some(Arc::new(FakeBot {
        sessions: Mutex::new(vec![
            live_session(1, "g1", "c1", "cookie server room", "recording"),
            live_session(2, "g2", "c2", "requested server room", "recording"),
        ]),
        ..Default::default()
    }));
    let mut client = Client::changed_admin(&state);
    client
        .cookie
        .as_mut()
        .unwrap()
        .push_str("; parley_guild=g1");
    let mut body = subscribe_to(&client, "/live", "/live/stream?guild=g2").await;
    let update = next_event(&mut body).await;
    assert!(update.contains("requested server room") && update.contains("Recording in progress"));
    assert!(!update.contains("cookie server room"));
}

#[tokio::test]
async fn meetings_recording_updates_keep_the_channel_filter() {
    let mut state = dashboard().await;
    let bot = Arc::new(FakeBot {
        sessions: Mutex::new(vec![live_session(
            1,
            "g1",
            "c1",
            "wanted room",
            "recording",
        )]),
        ..Default::default()
    });
    state.bot = Some(bot.clone());
    let client = Client::changed_admin(&state);
    let path = "/?channel=c%31";
    let page = client.get(path).await;
    assert!(page.text.contains("wanted room"));
    let mut body = subscribe(&client, path).await;
    let initial = next_event(&mut body).await;
    assert!(initial.contains("wanted room") && initial.contains("id: dashboard\n"));
    assert!(
        tokio::time::timeout(Duration::from_millis(60), event(&mut body))
            .await
            .is_err(),
        "a new stream should not reload the history"
    );

    bot.sessions
        .lock()
        .unwrap()
        .push(live_session(2, "g1", "c2", "other room", "recording"));
    assert!(
        next_event(&mut body)
            .await
            .contains("event: meetings-refresh")
    );
    assert!(
        tokio::time::timeout(Duration::from_millis(60), event(&mut body))
            .await
            .is_err()
    );

    let stop = client
        .raw(
            "POST",
            "/live/stop",
            Some("guild=g1&channel=c1&next=%2F%3Fchannel%3Dc%2531"),
            &[FORM, ("hx-request", "true")],
        )
        .await;
    assert_eq!(stop.status, 200);
    assert!(stop.text.contains("Recording in progress"));
    assert!(!stop.text.contains("other room"));
    let update = next_event(&mut body).await;
    assert!(update.contains("#meeting-recordings"));
    assert!(!update.contains("other room"));
}

#[tokio::test]
async fn dashboard_retry_lifecycle_refreshes_meetings_without_bot_phases() {
    let state = dashboard().await;
    let id = meeting(&state, "g1", "c1", "standup");
    state
        .store
        .set_meeting_status(id, "done", Some(DATE))
        .unwrap();
    let client = Client::changed_admin(&state);
    let mut body = subscribe(&client, "/").await;
    assert!(next_event(&mut body).await.contains("#meeting-recordings"));

    state.retrying.lock().unwrap().insert(id);
    assert!(
        next_event(&mut body)
            .await
            .contains("event: meetings-refresh")
    );
    assert!(client.get("/").await.text.contains(">Processing<"));

    state.retrying.lock().unwrap().remove(&id);
    assert!(
        next_event(&mut body)
            .await
            .contains("event: meetings-refresh")
    );
    assert!(!client.get("/").await.text.contains(">Processing<"));
}

#[tokio::test]
async fn processing_completion_refreshes_filtered_meetings_history() {
    let mut state = dashboard().await;
    let id = meeting(&state, "g1", "c1", "standup");
    state
        .store
        .set_meeting_status(id, "processing", Some(DATE))
        .unwrap();
    let bot = Arc::new(FakeBot {
        sessions: Mutex::new(vec![live_session(id, "g1", "c1", "standup", "processing")]),
        ..Default::default()
    });
    state.bot = Some(bot.clone());
    let client = Client::changed_admin(&state);
    let path = "/?channel=c1";
    let before = client.get(path).await.text;
    assert!(before.contains(">Processing<"));
    assert!(before.contains(r#"hx-trigger="meetings-refresh from:body""#));
    assert!(before.contains(r#"hx-get="/?channel=c1""#));
    let mut body = subscribe_with_event_id(&client, path, "/live/stream", Some("dashboard")).await;
    assert!(
        next_event(&mut body)
            .await
            .contains(r#"hx-swap-oob="innerMorph:#meeting-recordings""#)
    );
    assert!(
        next_event(&mut body)
            .await
            .contains("event: meetings-refresh")
    );

    state
        .store
        .set_meeting_status(id, "done", Some(DATE))
        .unwrap();
    bot.sessions.lock().unwrap().clear();
    assert!(
        next_event(&mut body)
            .await
            .contains("event: meetings-refresh")
    );
    let refreshed = client.get(path).await.text;
    assert!(refreshed.contains(&format!(r#"href="/meetings/{id}""#)));
    assert!(!refreshed.contains(">Processing<"));
}

use super::*;

const HX: (&str, &str) = ("hx-request", "true");

fn note(state: &AppState, guild: &str) -> i64 {
    let id = meeting(state, guild, "c", "war-room");
    let mut bob = utterance("I will check the backup antenna.", 258_000);
    bob.display_name = Some("Bob".into());
    bob.user_id = Some("u2".into());
    state
        .store
        .replace_utterances(
            id,
            &[utterance("We located the encrypted beacon.", 252_000), bob],
            true,
        )
        .unwrap();
    state
        .store
        .add_attendee(id, Some("u1"), Some("Alice"))
        .unwrap();
    state
        .store
        .add_attendee(id, Some("u2"), Some("Bob"))
        .unwrap();
    state
        .store
        .set_meeting_status(id, "done", Some("2026-01-02T10:28:00.000Z"))
        .unwrap();
    state.store.save_summary(id, &json!({
        "title":"Beacon review", "tldr":"We agreed to investigate the signal.",
        "topics":[{"title":"Signal source","points":["Alice located the encrypted beacon. [04:12]", "Bob will check the backup antenna.", "An unrelated claim."]}],
        "decisions":["Send a recon team."], "openQuestions":["Is there a fallback route?"]
    }), &json!([{"displayName":"Alice","ms":660_000,"pct":39}]), None, None, None).unwrap();
    seed_todos(
        state,
        guild,
        id,
        &[(Some("Alice"), "Confirm the signal source")],
    );
    id
}

#[tokio::test]
async fn meeting_sign_in_and_plain_missing_page() {
    let state = dashboard().await;
    let id = note(&state, "g1");
    let signed_out = Client::new(&state);
    for path in [
        format!("/meetings/{id}"),
        format!("/meetings/{id}/transcript"),
    ] {
        let response = signed_out.get(&path).await;
        assert_eq!(response.status, 303);
        let next: String = url::form_urlencoded::byte_serialize(path.as_bytes()).collect();
        assert_eq!(
            response.headers[header::LOCATION],
            format!("/login?next={next}").as_str()
        );
    }
    let client = Client::changed_admin(&state);
    for path in [
        "/meetings/9999",
        "/meetings/9999/transcript",
        "/meetings/not-a-number",
    ] {
        let response = client.get(path).await;
        assert_eq!(response.status, 404);
        assert!(response.text.contains(">Meeting not found</h1>"));
        assert!(response.text.contains(r#"href="/" class="btn btn-primary"#));
        assert!(
            response.headers[header::CONTENT_TYPE]
                .to_str()
                .unwrap()
                .starts_with("text/html")
        );
    }
}

#[tokio::test]
async fn htmx_errors_are_inline_for_deleted_meetings_and_invalid_filters() {
    let state = dashboard().await;
    let id = note(&state, "g1");
    let client = Client::changed_admin(&state);
    let path = format!("/meetings/{id}/transcript?q=beacon");
    let invalid = client
        .raw("GET", &format!("{path}&q=duplicate"), None, &[HX])
        .await;
    assert_eq!(invalid.status, 400);
    assert!(invalid.text.contains(r#"role="alert""#));
    assert!(!invalid.text.contains("<!doctype"));
    assert_eq!(invalid.headers["hx-retarget"], "#transcript-feedback");

    state.store.delete_meeting(id).unwrap();
    for (method, path, form) in [
        ("GET", format!("/meetings/{id}"), None),
        ("GET", path, None),
        ("POST", format!("/meetings/{id}/ask"), Some("question=Test")),
        ("POST", format!("/meetings/{id}/retry"), Some("")),
    ] {
        let response = client.raw(method, &path, form, &[FORM, HX]).await;
        assert_eq!(response.status, 404);
        assert!(response.text.contains(r#"role="alert""#));
        assert!(response.text.contains("Meeting not found"));
        assert!(!response.text.contains("<!doctype"));
    }
}

#[tokio::test]
async fn unknown_manage_value_leaves_both_meeting_tabs_available() {
    let state = dashboard().await;
    let id = note(&state, "g1");
    let client = Client::changed_admin(&state);
    for tab in ["", "/transcript"] {
        let page = client
            .get(&format!("/meetings/{id}{tab}?manage=bogus"))
            .await;
        assert_eq!(page.status, 200);
        assert!(page.text.contains("Beacon review"));
        assert!(!page.text.contains(r#"id="manage-heading""#));
    }
}

#[tokio::test]
async fn management_links_open_and_close_a_panel_on_either_tab() {
    let state = dashboard().await;
    let id = note(&state, "g1");
    let client = Client::changed_admin(&state);
    for tab in ["", "/transcript"] {
        let path = format!("/meetings/{id}{tab}");
        for (action, heading) in [
            ("merge", "Merge into this meeting"),
            ("delete", "Delete this meeting?"),
        ] {
            let url = format!("{path}?manage={action}");
            let headers = &[HX, ("hx-target", "div#meeting-tools")];
            let opened = client.raw("GET", &url, None, headers).await;
            assert_eq!(opened.status, 200);
            let trigger = opened
                .text
                .split_once(&format!(r#"href="{url}#manage-heading""#))
                .unwrap()
                .1
                .split_once('>')
                .unwrap()
                .0;
            assert!(trigger.contains(r#"aria-current="true""#));
            assert!(opened.text.contains(&format!(">{heading}</h2>")));
            assert!(
                opened
                    .text
                    .contains(r#"id="manage-heading" tabindex="-1" autofocus"#)
            );
            let cancel = format!("a#cancel-{action}");
            let closed = client
                .raw(
                    "GET",
                    &path,
                    None,
                    &[
                        HX,
                        ("hx-target", "div#meeting-tools"),
                        ("hx-source", &cancel),
                    ],
                )
                .await;
            assert_eq!(closed.status, 200);
            assert!(closed.text.contains("Beacon review"));
            assert!(!closed.text.contains(r#"id="manage-heading""#));
            let reopened = closed
                .text
                .split_once(&format!(r#"id="{action}-meeting""#))
                .unwrap()
                .1
                .split_once('>')
                .unwrap()
                .0;
            assert!(reopened.contains(" autofocus"));
        }
    }
    let error = client.form(&format!("/meetings/{id}/merge"), "").await;
    assert_eq!(error.status, 400);
    let panel = error
        .text
        .split_once(r#"id="merge-feedback""#)
        .unwrap()
        .1
        .split_once("</section>")
        .unwrap()
        .0;
    assert!(panel.contains("Select at least one meeting to merge."));
}

#[tokio::test]
async fn meeting_escapes_html_in_notes_and_transcript() {
    let state = dashboard().await;
    let id = note(&state, "g1");
    state
        .store
        .save_summary(
            id,
            &json!({"tldr":"<b>Notes</b>"}),
            &json!([]),
            None,
            None,
            None,
        )
        .unwrap();
    state
        .store
        .replace_utterances(id, &[utterance("<b>Transcript</b>", 0)], true)
        .unwrap();
    let client = Client::changed_admin(&state);
    for (tab, text) in [("", "Notes"), ("/transcript", "Transcript")] {
        let page = client.get(&format!("/meetings/{id}{tab}")).await;
        assert_eq!(page.status, 200);
        assert!(
            page.text
                .contains(&format!("&#60;b&#62;{text}&#60;/b&#62;"))
        );
        assert!(!page.text.contains(&format!("<b>{text}</b>")));
    }
}

#[tokio::test]
async fn empty_reader_displays_no_speech_status() {
    let state = dashboard().await;
    let id = meeting(&state, "g1", "c", "empty");
    state.store.set_meeting_status(id, "empty", None).unwrap();
    let page = Client::changed_admin(&state)
        .get(&format!("/meetings/{id}"))
        .await;
    assert_eq!(page.status, 200);
    assert!(
        page.text
            .contains(r#"role="group" aria-label="Meeting actions""#)
    );
    assert!(page.text.contains("No speech recorded"));
    assert!(page.text.contains("No notes are available"));
    assert!(!page.text.contains(r#"id="ask-question""#));
    let ask = Client::changed_admin(&state)
        .raw(
            "POST",
            &format!("/meetings/{id}/ask"),
            Some("question=What+was+decided%3F"),
            &[FORM, HX],
        )
        .await;
    assert_eq!(ask.status, 400);
    assert!(ask.text.contains("No transcript is available"));
}

#[tokio::test]
async fn notes_sections_and_navigation_follow_the_meetings_server() {
    let state = dashboard().await;
    let newer = state
        .store
        .create_meeting(
            Some("g2"),
            Some("c"),
            Some("newer-channel"),
            Some("2026-01-03T10:00:00.000Z"),
        )
        .unwrap();
    let id = note(&state, "g2");
    let older = state
        .store
        .create_meeting(
            Some("g2"),
            Some("c"),
            Some("older-channel"),
            Some("2026-01-01 10:00:00"),
        )
        .unwrap();
    let unrelated = note(&state, "g1");
    let lines = state.store.list_utterances(id).unwrap();
    let body = Client::changed_admin(&state)
        .get(&format!("/meetings/{id}"))
        .await;
    assert_eq!(body.status, 200);
    for content in [
        "Beacon review",
        "#war-room",
        "28m",
        "Alice",
        "We agreed to investigate the signal.",
        "Signal source",
        "Alice located the encrypted beacon.",
        "Bob will check the backup antenna.",
        "Send a recon team.",
        "Is there a fallback route?",
        "Confirm the signal source",
        "11m · 39%",
        "Defenders",
    ] {
        assert!(body.text.contains(content), "missing {content}");
    }
    let notes = body.text.split_once(">Summary</h2>").unwrap().1;
    assert_eq!(notes.matches("/transcript#line-").count(), 2);
    assert!(
        notes.contains("Related transcript at </span><span aria-hidden=\"true\">≈</span>04:18")
    );
    assert!(notes.contains("Transcript at </span>04:12"));
    // One lane per speaker; Bob is missing from the summary's talk time, so his lane comes from his lines.
    let stems = body
        .text
        .split_once("aria-labelledby=\"stems-heading\"")
        .unwrap()
        .1
        .split_once("</section>")
        .unwrap()
        .0;
    for content in ["Alice", "11m · 39%", "Bob", "Bob at 04:18"] {
        assert!(stems.contains(content), "stems missing {content}");
    }
    assert_eq!(stems.matches("/transcript#line-").count(), 2);
    assert!(body.text.contains("An unrelated claim."));
    assert!(body.text.contains("name=\"next\" value=\"/\""));
    for line in lines {
        assert!(
            body.text
                .contains(&format!("/meetings/{id}/transcript#line-{}", line.id))
        );
    }
    let nav = body.text.split_once("Neighboring meetings").unwrap().1;
    let (previous, next) = nav.split_once("Older meeting").unwrap();
    assert!(next.contains("Newer meeting"));
    assert!(previous.contains(&format!("href=\"/meetings/{older}\"")));
    assert!(next.contains(&format!("href=\"/meetings/{newer}\"")));
    assert!(
        !body
            .text
            .contains(&format!("href=\"/meetings/{unrelated}\""))
    );
}

#[tokio::test]
async fn talk_time_strip_names_attendees_who_never_spoke() {
    let state = dashboard().await;
    let id = meeting(&state, "g1", "voice", "Standup");
    for (user, name) in [("u1", "Speaker"), ("u2", "Listener")] {
        state
            .store
            .add_attendee(id, Some(user), Some(name))
            .unwrap();
    }
    let client = Client::changed_admin(&state);
    let path = format!("/meetings/{id}");
    // Without a transcript there is no strip, so the header lists everyone.
    let before = client.get(&path).await.text;
    assert!(before.contains(r#"<ul aria-label="Attendees""#));
    assert!(!before.contains("Also present:"));

    let line = store::UtteranceContent {
        display_name: Some("Speaker".into()),
        end_ms: Some(2_000),
        ..utterance("Hello", 0)
    };
    state.store.replace_utterances(id, &[line], true).unwrap();
    let after = client.get(&path).await.text;
    assert!(after.contains("Also present: Listener</p>"));
    assert!(!after.contains(r#"<ul aria-label="Attendees""#));
}

#[tokio::test]
async fn transcript_lists_anchored_lines_and_filters_by_text_and_speaker() {
    let state = dashboard().await;
    let id = note(&state, "g1");
    let path = format!("/meetings/{id}/transcript");
    let client = Client::changed_admin(&state);
    let full = client.get(&path).await;
    assert_eq!(full.status, 200);
    assert!(full.text.contains(r#"value="" aria-current="true""#));
    for (line, offset) in state
        .store
        .list_utterances(id)
        .unwrap()
        .iter()
        .zip(["04:12", "04:18"])
    {
        assert!(full.text.contains(&format!("id=\"line-{}\"", line.id)));
        assert!(full.text.contains(&format!("href=\"#line-{}\"", line.id)));
        assert!(full.text.contains(offset));
        assert!(full.text.contains(line.content.text.as_deref().unwrap()));
    }
    let matching = client
        .raw("GET", &format!("{path}?q=BEACON"), None, &[HX])
        .await;
    assert!(!matching.text.contains("<!doctype"));
    assert!(matching.text.contains("We located the encrypted beacon."));
    assert!(!matching.text.contains("I will check the backup antenna."));
    for (id, value) in [
        ("speaker-all", ""),
        ("speaker-1", "Alice"),
        ("speaker-2", "Bob"),
    ] {
        let button = format!(r#"id="{id}" type="submit" name="speaker" value="{value}""#);
        assert!(full.text.contains(&button));
        assert!(matching.text.contains(&button));
    }
    let speaker = client.get(&format!("{path}?speaker=Bob")).await;
    assert!(speaker.text.contains(r#"value="Bob" aria-current="true""#));
    assert!(!speaker.text.contains(r#"value="" aria-current="true""#));
    assert!(speaker.text.contains("I will check the backup antenna."));
    assert!(!speaker.text.contains("We located the encrypted beacon."));
    assert!(
        client
            .get(&format!("{path}?speaker=Bob&q=beacon"))
            .await
            .text
            .contains("No transcript lines match")
    );
    let empty = meeting(&state, "g1", "c", "empty");
    state
        .store
        .set_meeting_status(empty, "empty", None)
        .unwrap();
    assert!(
        client
            .get(&format!("/meetings/{empty}"))
            .await
            .text
            .contains("No notes are available")
    );
    assert!(
        client
            .get(&format!("/meetings/{empty}/transcript"))
            .await
            .text
            .contains("No transcript is available")
    );
}

#[tokio::test]
async fn check_off_swaps_one_item_and_native_form_redirects() {
    let state = dashboard().await;
    let id = note(&state, "g1");
    let todo = state
        .store
        .list_todos("g1", store::TodoFilter::default())
        .unwrap()
        .pop()
        .unwrap();
    let path = format!("/todos/{}/done", todo.id);
    let client = Client::changed_admin(&state);
    let checked = client
        .raw("POST", &path, Some("done=on"), &[FORM, HX])
        .await;
    assert_eq!(checked.status, 200);
    assert!(checked.text.contains("Confirm the signal source"));
    assert!(checked.text.contains("checked"));
    assert!(!checked.text.contains("<!doctype"));
    assert_eq!(state.store.get_todo(todo.id).unwrap().unwrap().done, 1);
    let missing = client.form("/todos/9999/done", "done=on").await;
    assert_eq!(missing.status, 404);
    assert!(missing.text.contains(">Action item not found</h1>"));
    assert!(
        missing
            .text
            .contains(r#"href="/action-items" class="btn btn-primary"#)
    );
    let unchecked = client.form(&path, "").await;
    assert_eq!(unchecked.status, 303);
    assert_eq!(
        unchecked.headers[header::LOCATION],
        format!("/meetings/{id}#action-items")
    );
    assert_eq!(state.store.get_todo(todo.id).unwrap().unwrap().done, 0);
}

#[tokio::test]
async fn ask_renders_an_answer_in_both_modes_and_an_inline_error() {
    let state = dashboard().await;
    let id = note(&state, "g2");
    provider(&state, "g2", "fake");
    let client = Client::changed_admin(&state);
    let path = format!("/meetings/{id}/ask");
    let page = client.get(&format!("/meetings/{id}")).await;
    assert_eq!(page.text.matches(r#"hx-config="timeout:0""#).count(), 2);
    assert!(page.text.contains(r#"id="ask-answer" aria-live="polite">"#));
    assert!(page.text.contains("Asking…"));
    for tab in ["", "/transcript"] {
        let reader = client.get(&format!("/meetings/{id}{tab}")).await;
        let (before_ask, _) = reader.text.split_once(r#"id="ask-heading""#).unwrap();
        assert!(before_ask.contains(r#"id="action-items""#));
    }
    let answer = client
        .raw(
            "POST",
            &path,
            Some("question=When+do+we+ship%3F"),
            &[FORM, HX],
        )
        .await;
    assert_eq!(answer.status, 200);
    assert!(answer.text.contains("When do we ship?"));
    assert!(answer.text.contains("Fake answer"));
    assert!(!answer.text.contains("<!doctype"));
    let native = client.form(&path, "suggestion=What+was+decided%3F").await;
    assert_eq!(native.status, 200);
    assert!(native.text.contains("Beacon review") && native.text.contains("Fake answer"));
    let invalid = client
        .raw("POST", &path, Some("question=+"), &[FORM, HX])
        .await;
    assert_eq!(invalid.status, 400);
    assert!(invalid.text.contains("role=\"alert\""));
    assert!(invalid.text.contains("Type a question first."));
    assert!(!invalid.text.contains("<!doctype"));
    let missing_form = client.raw("POST", &path, None, &[HX]).await;
    assert_eq!(missing_form.status, 415);
    assert!(missing_form.text.contains(r#"role="alert""#));
    assert!(!missing_form.text.contains("<!doctype"));
}

#[tokio::test]
async fn merge_refuses_a_target_that_can_replace_its_transcript_on_retry() {
    let state = dashboard().await;
    provider(&state, "g1", "fake");
    let target = note(&state, "g1");
    let source = note(&state, "g1");
    state
        .store
        .set_transcription_complete(target, Some(false))
        .unwrap();
    let audio = crate::audio_dir(&state.data_dir, target);
    fs::create_dir_all(&audio).unwrap();
    fs::write(audio.join("1_0.pcm"), [0; 32]).unwrap();

    let path = format!("/meetings/{target}");
    let client = Client::changed_admin(&state);
    let response = client
        .form(&format!("{path}/merge"), &format!("source={source}"))
        .await;
    assert_eq!(response.status, 409);
    assert!(response.text.contains("Retry transcription before merging"));
    assert!(state.store.get_meeting(source).unwrap().is_some());
    assert_eq!(state.store.list_utterances(target).unwrap().len(), 2);
    assert!(client.get(&path).await.text.contains("Retry transcription"));
}

#[tokio::test]
async fn merge_refuses_a_source_with_audio_that_still_needs_transcription() {
    let state = dashboard().await;
    provider(&state, "g1", "fake");
    let target = note(&state, "g1");
    let complete = note(&state, "g1");
    let source = note(&state, "g1");
    state
        .store
        .set_transcription_complete(source, Some(false))
        .unwrap();
    let audio = crate::audio_dir(&state.data_dir, source);
    fs::create_dir_all(&audio).unwrap();
    fs::write(audio.join("1_0.pcm"), [0; 32]).unwrap();

    let client = Client::changed_admin(&state);
    let response = client
        .form(
            &format!("/meetings/{target}/merge"),
            &format!("source={complete}&source={source}"),
        )
        .await;
    assert_eq!(response.status, 409);
    assert!(response.text.contains(&format!(
        "Retry transcription of meeting {source} (#war-room, 2026-01-02) before merging"
    )));
    assert!(audio.join("1_0.pcm").is_file());
    for id in [target, complete, source] {
        assert_eq!(state.store.list_utterances(id).unwrap().len(), 2);
        assert_eq!(state.store.get_meeting(id).unwrap().unwrap().status, "done");
    }
}

#[tokio::test]
async fn retry_without_speech_keeps_the_meeting_and_says_so() {
    let state = dashboard().await;
    let socket = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .unwrap();
    {
        let mut env = state.env.write().unwrap();
        env.summarizers.openai.base_url = format!("http://{}/v1", socket.local_addr().unwrap());
        env.summarizers.openai.api_key = Some(test_secret());
    }
    let stt = tokio::spawn(async move {
        let app = Router::new().route(
            "/v1/audio/transcriptions",
            axum::routing::post(|_: axum::body::Bytes| async { axum::Json(json!({"text":" "})) }),
        );
        axum::serve(socket, app).await.unwrap();
    });
    set_guild_config(
        &state.store,
        "g1",
        json!({"summarizerProvider":"fake","sttProvider":"openai"})
            .as_object()
            .unwrap(),
    )
    .unwrap();
    let id = note(&state, "g1");
    state
        .store
        .set_transcription_complete(id, Some(false))
        .unwrap();
    let audio = crate::audio_dir(&state.data_dir, id);
    fs::create_dir_all(&audio).unwrap();
    fs::write(audio.join("1_0.pcm"), [0; 32]).unwrap();

    let client = Client::changed_admin(&state);
    let path = format!("/meetings/{id}");
    let api = client.post(&format!("/api{path}/retry"), json!({})).await;
    assert_eq!(api.status, 502);
    assert!(
        api.json()["error"]
            .as_str()
            .unwrap()
            .contains("found no speech")
    );
    assert_eq!(client.form(&format!("{path}/retry"), "").await.status, 303);
    wait_for_reprocessing(&state, id).await;
    let page = client.get(&path).await.text;
    assert!(page.contains("The retry found no speech in the saved audio."));
    assert!(!page.contains("Could not retry transcription"));
    assert!(page.contains("Retry transcription"));
    assert!(page.contains("We agreed to investigate the signal."));
    let transcript = client.get(&format!("{path}/transcript")).await.text;
    assert!(transcript.contains("We located the encrypted beacon."));
    assert!(audio.join("1_0.pcm").is_file());
    stt.abort();
}

#[tokio::test]
async fn successful_page_merge_completes_empty_and_failed_targets() {
    let state = dashboard().await;
    provider(&state, "g1", "fake");
    let client = Client::changed_admin(&state);
    for status in ["empty", "transcription_failed"] {
        let target = meeting(&state, "g1", "c", "war-room");
        let source = note(&state, "g1");
        state
            .store
            .set_meeting_status(target, status, None)
            .unwrap();
        let path = format!("/meetings/{target}");
        let response = client
            .form(&format!("{path}/merge"), &format!("source={source}"))
            .await;
        assert_eq!(response.status, 303);
        wait_for_reprocessing(&state, target).await;
        assert_eq!(
            state.store.get_meeting(target).unwrap().unwrap().status,
            "done"
        );
        assert!(state.store.get_summary(target).unwrap().is_some());
        let page = client.get(&path).await.text;
        assert!(!page.contains("Transcription failed"));
        assert!(!page.contains("No speech recorded"));
    }
}

#[tokio::test]
async fn failed_background_retry_explains_failure_without_exposing_track_names() {
    let state = dashboard().await;
    provider(&state, "g1", "fake");
    let id = note(&state, "g1");
    state
        .store
        .set_transcription_complete(id, Some(false))
        .unwrap();
    let audio = crate::audio_dir(&state.data_dir, id);
    fs::create_dir_all(&audio).unwrap();
    fs::write(audio.join("private-track-name.pcm"), [0; 32]).unwrap();
    let client = Client::changed_admin(&state);
    let path = format!("/meetings/{id}");
    let response = client.form(&format!("{path}/retry"), "").await;
    assert_eq!(response.status, 303);
    wait_for_reprocessing(&state, id).await;
    let page = client.get(&path).await.text;
    assert!(page.contains("Could not retry transcription"));
    assert!(page.contains(r#"role="alert""#));
    assert!(!page.contains("private-track-name"));
    assert!(page.contains("Retry transcription"));
    assert_eq!(state.store.get_meeting(id).unwrap().unwrap().status, "done");
}

#[tokio::test]
async fn untitled_meeting_uses_the_same_local_start_time_on_all_pages() {
    let now = chrono::DateTime::parse_from_rfc3339("2026-01-05T12:00:00Z").unwrap();
    let state = dashboard()
        .await
        .with_clock(move || now.timestamp_millis() as u64);
    let target = note(&state, "g1");
    let id = meeting(&state, "g1", "untitled", "channel-name");
    state.store.set_meeting_status(id, "done", None).unwrap();
    state
        .store
        .replace_utterances(id, &[utterance("Unmistakable search phrase", 0)], true)
        .unwrap();
    seed_todos(&state, "g1", id, &[(None, "Untitled task")]);
    let client = Client::changed_admin(&state);
    let title = "Jan 2, 5:00 AM";
    for path in [
        "/?channel=untitled".to_owned(),
        format!("/meetings/{id}"),
        "/search?q=Unmistakable".into(),
        "/action-items".into(),
        format!("/meetings/{target}?manage=merge"),
    ] {
        let page = client
            .raw(
                "GET",
                &path,
                None,
                &[("cookie", "parley_tz=America%2FNew_York")],
            )
            .await;
        assert_eq!(page.status, 200, "{path}");
        assert!(page.text.contains(&format!(">{title}<")), "{path}");
        if path.ends_with("manage=merge") {
            let label = page
                .text
                .split_once(&format!("name=\"source\" value=\"{id}\""))
                .unwrap()
                .1
                .split_once("</label>")
                .unwrap()
                .0;
            assert_eq!(label.matches(title).count(), 1);
        }
    }
}

#[tokio::test]
async fn retry_appears_for_failed_and_partial_meetings_but_processing_is_not_stuck() {
    let now = chrono::DateTime::parse_from_rfc3339("2026-01-02T10:45:00Z").unwrap();
    let state = dashboard()
        .await
        .with_clock(move || now.timestamp_millis() as u64);
    let id = note(&state, "g1");
    let client = Client::changed_admin(&state);
    let path = format!("/meetings/{id}");
    let retry = format!("{path}/retry");
    provider(&state, "g1", "fake");
    state
        .store
        .set_meeting_status(id, "summary_failed", None)
        .unwrap();
    let failed = client.get(&path).await.text;
    assert!(failed.contains("Summary failed") && failed.contains("Retry summary"));
    let response = client.form(&retry, "next=//elsewhere.invalid").await;
    assert_eq!(response.status, 303);
    assert_eq!(response.headers[header::LOCATION], "/");
    wait_for_reprocessing(&state, id).await;
    assert_eq!(state.store.get_meeting(id).unwrap().unwrap().status, "done");
    state
        .store
        .set_transcription_complete(id, Some(false))
        .unwrap();
    let audio = crate::audio_dir(&state.data_dir, id);
    fs::create_dir_all(&audio).unwrap();
    fs::write(audio.join("1_0.pcm"), [0; 32]).unwrap();
    let partial = client.get(&path).await.text;
    assert!(
        partial.contains("Transcription incomplete") && partial.contains("Retry transcription")
    );
    state
        .store
        .set_meeting_status(id, "processing", None)
        .unwrap();
    let processing = client.get(&path).await.text;
    assert!(processing.contains("Processing"));
    assert!(!processing.contains("Stuck processing"));
    assert!(!processing.contains("every 5s"));
    assert!(!processing.contains(&format!("action=\"{retry}\"")));
}

#[tokio::test]
async fn retry_redirects_and_keeps_validation_errors_inline() {
    let state = dashboard().await;
    let id = note(&state, "g1");
    let path = format!("/meetings/{id}");
    let retry = format!("{path}/retry");
    let client = Client::changed_admin(&state);
    let invalid = client.raw("POST", &retry, Some(""), &[FORM, HX]).await;
    assert_eq!(invalid.status, 502);
    assert!(invalid.text.contains("cannot be retried"));
    assert!(!invalid.text.contains("<!doctype"));
    assert!(!invalid.headers.contains_key("hx-redirect"));

    provider(&state, "g1", "fake");
    state
        .store
        .set_meeting_status(id, "summary_failed", None)
        .unwrap();
    for (headers, status, redirect_header, next) in [
        (&[FORM][..], 303, "location", "/?channel=c"),
        (&[FORM, HX][..], 200, "hx-redirect", "/?channel=c"),
        (&[FORM, HX][..], 200, "hx-redirect", "/"),
    ] {
        state
            .store
            .set_meeting_status(id, "summary_failed", None)
            .unwrap();
        let form = if next == "/" {
            "next=//elsewhere.invalid"
        } else {
            "next=%2F%3Fchannel%3Dc"
        };
        let response = client.raw("POST", &retry, Some(form), headers).await;
        assert_eq!(response.status, status);
        assert_eq!(response.headers[redirect_header], next);
        wait_for_reprocessing(&state, id).await;
        assert_eq!(state.store.get_meeting(id).unwrap().unwrap().status, "done");
    }
}

#[tokio::test]
async fn processing_reader_refreshes_when_meeting_is_ready() {
    let mut state = dashboard().await;
    let id = meeting(&state, "g1", "c", "war-room");
    let bot = Arc::new(FakeBot {
        sessions: Mutex::new(vec![LiveMeeting {
            meeting_id: id,
            guild_id: "g1".into(),
            channel_id: "c".into(),
            channel_name: "war-room".into(),
            started_at: DATE.into(),
            stopped_at: Some(DATE.into()),
            phase: "processing".into(),
        }]),
        ..Default::default()
    });
    state.bot = Some(bot.clone());
    let client = Client::changed_admin(&state);
    let path = format!("/meetings/{id}/transcript?poll=true");
    state
        .store
        .set_meeting_status(id, "processing", None)
        .unwrap();
    assert_eq!(client.raw("GET", &path, None, &[HX]).await.status, 204);
    for (tab, expected) in [
        ("", "Notes appear when processing finishes."),
        (
            "/transcript",
            "The transcript appears when processing finishes.",
        ),
    ] {
        let page = client.get(&format!("/meetings/{id}{tab}")).await;
        assert!(page.text.contains("every 5s"));
        assert!(page.text.contains(expected));
        assert!(!page.text.contains(r#"id="ask-question""#));
    }
    bot.sessions.lock().unwrap()[0].phase = "recording".into();
    let recording = client.get(&format!("/meetings/{id}")).await;
    let status = recording
        .text
        .split_once(r#"aria-label="Meeting status""#)
        .unwrap()
        .1
        .split_once("</section>")
        .unwrap()
        .0;
    assert!(status.contains(r#"data-elapsed-since=""#));
    assert!(status.contains(r#"href="/live""#));
    bot.sessions.lock().unwrap().clear();
    state.store.set_meeting_status(id, "done", None).unwrap();
    let response = client.raw("GET", &path, None, &[HX]).await;
    assert_eq!(response.status, 200);
    assert_eq!(response.headers["hx-refresh"], "true");
}

#[tokio::test]
async fn members_can_read_and_export_but_cannot_mutate_meetings_or_todos() {
    let state = dashboard().await;
    let id = note(&state, "g1");
    let source = note(&state, "g1");
    state
        .store
        .set_meeting_status(id, "summary_failed", None)
        .unwrap();
    let todo = state
        .store
        .list_todos("g1", store::TodoFilter::default())
        .unwrap()
        .pop()
        .unwrap();
    let reader = member(&state, "reader", &PASSWORD, false);
    let client = Client::new(&state).member(&state, reader);
    let path = format!("/meetings/{id}");
    let page = client.get(&path).await;
    assert_eq!(page.status, 200);
    assert!(page.text.contains("Confirm the signal source"));
    assert!(page.text.contains("An admin can retry this."));
    for (action, form) in [
        ("merge", format!("source={source}")),
        ("delete", "confirm=yes".into()),
        ("retry", String::new()),
    ] {
        assert!(!page.text.contains(&format!("{path}/{action}")));
        assert_eq!(
            client.form(&format!("{path}/{action}"), &form).await.status,
            403
        );
        assert_eq!(
            client
                .raw("POST", &format!("{path}/{action}"), None, &[])
                .await
                .status,
            403
        );
    }
    let todo_path = format!("/todos/{}/done", todo.id);
    assert!(!page.text.contains(&todo_path));
    assert_eq!(client.form(&todo_path, "done=on").await.status, 403);
    assert_eq!(client.raw("POST", &todo_path, None, &[]).await.status, 403);
    let response = client.get(&format!("{path}/export")).await;
    assert_eq!(response.status, 200);
    assert!(
        response.headers[header::CONTENT_DISPOSITION]
            .to_str()
            .unwrap()
            .ends_with(".md\"")
    );
    assert!(
        response.text.contains("## Full transcript") && response.text.contains("encrypted beacon")
    );
}

#[tokio::test]
async fn merge_is_same_server_and_delete_requires_confirmation() {
    let state = dashboard().await;
    provider(&state, "g1", "fake");
    let target = note(&state, "g1");
    let source = note(&state, "g1");
    let second = note(&state, "g1");
    let other = note(&state, "g2");
    let path = format!("/meetings/{target}");
    let client = Client::changed_admin(&state);
    let merge = client.get(&format!("{path}?manage=merge")).await;
    assert!(
        merge
            .text
            .contains("Parley deletes their notes and untouched action items")
    );
    assert!(
        merge
            .text
            .contains("regenerates the notes for this meeting.")
    );
    assert!(merge.text.contains("This cannot be undone."));
    assert!(merge.text.contains(r##"hx-target="#merge-feedback""##));
    for id in [source, second] {
        assert!(
            merge
                .text
                .contains(&format!("name=\"source\" value=\"{id}\""))
        );
    }
    assert!(
        !merge
            .text
            .contains(&format!("name=\"source\" value=\"{other}\""))
    );
    assert_eq!(
        client
            .form(&format!("{path}/merge"), &format!("source={other}"))
            .await
            .status,
        400
    );
    assert!(state.store.get_meeting(other).unwrap().is_some());
    let empty = client
        .raw("POST", &format!("{path}/merge"), Some(""), &[FORM, HX])
        .await;
    assert_eq!(empty.status, 400);
    assert!(empty.text.contains("Select at least one meeting to merge."));
    assert!(empty.text.contains(r#"role="alert" class="alert""#));
    assert!(empty.text.contains(r#"tabindex="-1""#));
    assert!(!empty.text.contains("<!doctype"));
    assert!(!empty.text.contains("sourceIds"));
    let merged = client
        .form(
            &format!("{path}/merge"),
            &format!("source={source}&source={second}"),
        )
        .await;
    assert_eq!(merged.status, 303);
    assert_eq!(
        merged.headers[header::LOCATION],
        format!("{path}?merged=true")
    );
    wait_for_reprocessing(&state, target).await;
    assert!(state.store.get_meeting(source).unwrap().is_none());
    assert!(state.store.get_meeting(second).unwrap().is_none());
    assert_eq!(state.store.list_utterances(target).unwrap().len(), 6);
    assert_eq!(client.form(&format!("{path}/delete"), "").await.status, 400);
    assert!(state.store.get_meeting(target).unwrap().is_some());
    let confirm = client.get(&format!("{path}?manage=delete")).await;
    assert!(confirm.text.contains("This cannot be undone"));
    assert!(confirm.text.contains(r##"hx-target="#delete-feedback""##));
    let native_error = client.form(&format!("{path}/delete"), "").await;
    let panel = native_error
        .text
        .split_once(r#"id="delete-feedback""#)
        .unwrap()
        .1
        .split_once("</section>")
        .unwrap()
        .0;
    assert!(panel.contains("Confirm before deleting this meeting."));
    assert!(panel.contains(r#"role="alert" class="alert""#));
    let deleted = client.form(&format!("{path}/delete"), "confirm=yes").await;
    assert_eq!(deleted.status, 303);
    assert_eq!(deleted.headers[header::LOCATION], "/");
    assert!(state.store.get_meeting(target).unwrap().is_none());
}

#[tokio::test]
async fn failed_resummary_after_merge_reports_the_merge_and_offers_retry() {
    let state = dashboard().await;
    provider(&state, "g1", "openai");
    let target = note(&state, "g1");
    let source = note(&state, "g1");
    let path = format!("/meetings/{target}");
    let client = Client::changed_admin(&state);
    let response = client
        .form(&format!("{path}/merge"), &format!("source={source}"))
        .await;
    assert_eq!(response.status, 303);
    let next = response.headers[header::LOCATION].to_str().unwrap();
    wait_for_reprocessing(&state, target).await;
    let page = client.get(next).await;
    assert!(
        page.text
            .contains("Meetings merged. The summary could not be regenerated.")
    );
    assert!(page.text.contains("Retry summary"));
    assert!(!page.text.contains("Merge into this meeting"));
    assert!(state.store.get_meeting(source).unwrap().is_none());
}

#[tokio::test]
async fn htmx_merge_and_delete_redirect_after_success() {
    let state = dashboard().await;
    provider(&state, "g1", "fake");
    let target = note(&state, "g1");
    let source = note(&state, "g1");
    let path = format!("/meetings/{target}");
    let client = Client::changed_admin(&state);
    let merged = client
        .raw(
            "POST",
            &format!("{path}/merge"),
            Some(&format!("source={source}&tab=transcript")),
            &[FORM, HX],
        )
        .await;
    assert_eq!(merged.status, 200);
    assert_eq!(
        merged.headers["hx-redirect"],
        format!("{path}/transcript?merged=true")
    );
    wait_for_reprocessing(&state, target).await;
    assert!(state.store.get_meeting(source).unwrap().is_none());

    let deleted = client
        .raw(
            "POST",
            &format!("{path}/delete"),
            Some("confirm=yes"),
            &[FORM, HX],
        )
        .await;
    assert_eq!(deleted.status, 200);
    assert_eq!(deleted.headers["hx-redirect"], "/");
    assert!(state.store.get_meeting(target).unwrap().is_none());
}

#[tokio::test]
async fn retry_and_merge_redirect_while_provider_is_still_working() {
    use tokio::{net::TcpListener, sync::Semaphore, time::timeout};

    let state = dashboard().await;
    let socket = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    state.env.write().unwrap().summarizers.ollama_url =
        format!("http://{}", socket.local_addr().unwrap());
    provider(&state, "g1", "ollama");

    let provider_gate = Arc::new(Semaphore::new(0));
    let provider_entered = Arc::new(Semaphore::new(0));
    let provider_task = {
        let gate = provider_gate.clone();
        let entered = provider_entered.clone();
        tokio::spawn(async move {
            let app = Router::new().route("/api/chat", axum::routing::post(move || {
                let gate = gate.clone();
                let entered = entered.clone();
                async move {
                    entered.add_permits(1);
                    gate.acquire().await.unwrap().forget();
                    axum::Json(json!({"message":{"content":r#"{"tldr":"Regenerated from the transcript."}"#}}))
                }
            }));
            axum::serve(socket, app).await.unwrap();
        })
    };

    let target = note(&state, "g1");
    let source = note(&state, "g1");
    let spare = note(&state, "g1");
    state
        .store
        .set_meeting_status(target, "summary_failed", None)
        .unwrap();
    let client = Client::changed_admin(&state);
    let path = format!("/meetings/{target}");
    for (action, body) in [
        ("retry", String::new()),
        ("merge", format!("source={source}")),
    ] {
        let endpoint = format!("{path}/{action}");
        let res = timeout(
            std::time::Duration::from_secs(2),
            client.raw("POST", &endpoint, Some(&body), &[FORM, HX]),
        )
        .await
        .expect("response waited for the provider");
        assert_eq!(res.status, 200);
        timeout(
            std::time::Duration::from_secs(2),
            provider_entered.acquire(),
        )
        .await
        .unwrap()
        .unwrap()
        .forget();
        let next = res.headers["hx-redirect"].to_str().unwrap();
        let loading = client.get(next).await;
        assert!(loading.text.contains("Processing"));
        assert!(!loading.text.contains("Merge selected meetings"));
        assert_eq!(
            client
                .raw("GET", &format!("{path}?poll=true"), None, &[HX])
                .await
                .status,
            204
        );
        assert_eq!(
            client
                .raw("POST", &endpoint, Some(&body), &[FORM, HX])
                .await
                .status,
            409
        );
        let api = format!("/api/meetings/{target}");
        assert_eq!(
            state.store.get_meeting(target).unwrap().unwrap().status,
            "processing"
        );
        assert!(state.has_unfinished_meetings());
        assert_eq!(client.send("DELETE", &api, None).await.status, 409);
        assert_eq!(
            client
                .send(
                    "POST",
                    &format!("{api}/merge"),
                    Some(json!({"sourceIds":[spare]}))
                )
                .await
                .status,
            409
        );
        let retry = client.send("POST", &format!("{api}/retry"), None).await;
        assert_eq!(retry.status, 502);
        assert!(retry.text.contains("still being recorded or processed"));
        provider_gate.add_permits(1);
        wait_for_reprocessing(&state, target).await;
        let ready = client.get(next).await;
        assert!(ready.text.contains("Regenerated from the transcript."));
        assert!(!ready.text.contains("every 5s"));
        assert!(!state.has_unfinished_meetings());
    }
    let api_merge = format!("/api/meetings/{target}/merge");
    let page_delete = format!("{path}/delete");
    let (merged, ()) = tokio::join!(
        client.send("POST", &api_merge, Some(json!({"sourceIds": [spare]}))),
        async {
            timeout(
                std::time::Duration::from_secs(2),
                provider_entered.acquire(),
            )
            .await
            .unwrap()
            .unwrap()
            .forget();
            assert_eq!(
                state.store.get_meeting(target).unwrap().unwrap().status,
                "done"
            );
            assert!(state.has_unfinished_meetings());
            assert_eq!(client.form(&page_delete, "confirm=yes").await.status, 409);
            let api = format!("/api/meetings/{target}");
            assert_eq!(client.send("DELETE", &api, None).await.status, 409);
            let other = note(&state, "g1");
            let steal = client
                .send(
                    "POST",
                    &format!("/api/meetings/{other}/merge"),
                    Some(json!({"sourceIds": [target]})),
                )
                .await;
            assert_eq!(steal.status, 409);
            assert!(state.store.get_meeting(target).unwrap().is_some());
            provider_gate.add_permits(1);
        },
    );
    assert_eq!(merged.status, 200);
    assert!(!state.has_unfinished_meetings());
    provider_task.abort();
}

async fn wait_for_reprocessing(state: &AppState, id: i64) {
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        while crate::meetings::retrying(state).contains(&id) {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("reprocessing did not finish");
}

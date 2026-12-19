use super::*;

const HX: (&str, &str) = ("hx-request", "true");

fn autofocus_target(html: &str) -> &str {
    let mut tags = html.split('<').filter_map(|part| {
        let (tag, _) = part.split_once('>')?;
        tag.split_ascii_whitespace()
            .any(|attr| attr == "autofocus")
            .then_some(tag)
    });
    let target = tags.next().expect("no autofocus target");
    assert!(tags.next().is_none(), "more than one autofocus target");
    target
}

fn action_meeting(state: &AppState, guild: &str, title: &str) -> i64 {
    let id = meeting(state, guild, "ops", "operations");
    state
        .store
        .save_summary(id, &json!({"title": title}), &json!([]), None, None, None)
        .unwrap();
    id
}

fn todo_id(state: &AppState, guild: &str, task: &str) -> i64 {
    state
        .store
        .list_todos(guild, store::TodoFilter::default())
        .unwrap()
        .into_iter()
        .find(|todo| todo.task == task)
        .unwrap()
        .id
}

fn completed(state: &AppState, id: i64) {
    state
        .store
        .update_todo(
            id,
            &store::TodoPatch {
                done: Some(true),
                ..Default::default()
            },
        )
        .unwrap();
}

#[tokio::test]
async fn signed_out_action_items_redirect_to_login() {
    let state = dashboard().await;
    let res = Client::new(&state).get("/action-items").await;
    assert_eq!(res.status, 303);
    assert_eq!(res.headers[header::LOCATION], "/login?next=%2Faction-items");
}

#[tokio::test]
async fn stale_action_item_filters_reload_the_full_page_after_a_server_switch() {
    let state = dashboard().await;
    let first = action_meeting(&state, "g1", "First meeting");
    seed_todos(&state, "g1", first, &[(None, "First server task")]);
    let second = action_meeting(&state, "g2", "Second meeting");
    seed_todos(&state, "g2", second, &[(None, "Second server task")]);
    let client = Client::changed_admin(&state);
    let original = client.get("/action-items").await;
    for control in [
        r#"hx-get="/action-items?person=unassigned""#,
        r#"<form method="get" action="/action-items""#,
    ] {
        let tag = original
            .text
            .split_once(control)
            .unwrap()
            .1
            .split_once('>')
            .unwrap()
            .0;
        assert!(tag.contains("hx-vals=") && tag.contains("g1"));
    }

    let filtered = "/action-items?person=unassigned&guild=g1";
    let current = client.raw("GET", filtered, None, &[HX]).await;
    assert_eq!(current.status, 200);
    assert!(current.text.contains("First server task"));
    let switched = client.form("/guild", "guild=g2&next=%2Faction-items").await;
    let selection = switched.cookie();
    let stale = client
        .raw("GET", filtered, None, &[HX, ("cookie", &selection)])
        .await;
    assert_eq!(stale.status, 204);
    assert_eq!(stale.headers["hx-refresh"], "true");
    assert!(stale.text.is_empty());

    let full = client
        .raw("GET", filtered, None, &[("cookie", &selection)])
        .await;
    assert!(full.text.contains("Second server task"));
    assert!(!full.text.contains("First server task"));
}

#[tokio::test]
async fn filters_count_items_and_completed_does_not_inflate_open_headline() {
    let state = dashboard().await;
    let id = action_meeting(&state, "g1", "Rollout planning");
    for (user, name) in [("u1", "Alice"), ("u2", "Bob")] {
        state
            .store
            .add_attendee(id, Some(user), Some(name))
            .unwrap();
    }
    seed_todos(
        &state,
        "g1",
        id,
        &[
            (Some("Alice, Bob"), "Send the checklist"),
            (Some("Guest"), "Review the draft"),
            (None, "Pick a date"),
            (Some("Completed Owner"), "Book the venue"),
        ],
    );
    completed(&state, todo_id(&state, "g1", "Book the venue"));
    state
        .store
        .update_todo(
            todo_id(&state, "g1", "Review the draft"),
            &store::TodoPatch {
                assignees: Some(vec![store::TodoAssignee {
                    user_id: None,
                    name: Some("Guest & Co".into()),
                }]),
                ..Default::default()
            },
        )
        .unwrap();
    let other = action_meeting(&state, "g2", "Other planning");
    seed_todos(&state, "g2", other, &[(None, "Other server's task")]);

    let client = Client::changed_admin(&state);
    let page = client.get("/action-items").await;
    assert_eq!(page.status, 200);
    for text in [
        "3 open across 3 people",
        "Not linked to a Discord member",
        "Rollout planning",
        "Jan 2",
    ] {
        assert!(page.text.contains(text), "missing {text}");
    }
    assert!(page.text.contains(&format!("href=\"/meetings/{id}\"")));
    assert!(!page.text.contains("Book the venue") && !page.text.contains("Other server"));
    let text = page
        .text
        .split_once("aria-label=\"Filter by assignee\"")
        .unwrap()
        .1
        .split_once("</nav>")
        .unwrap()
        .0;
    for (name, count) in [
        ("Everyone", "3"),
        ("Alice", "1"),
        ("Bob", "1"),
        ("Unassigned", "1"),
    ] {
        let option = text
            .split_once(name)
            .unwrap()
            .1
            .split_once("</a>")
            .unwrap()
            .0;
        assert!(option.contains(&format!(">{count}<")), "{name}: {option}");
    }
    for (query, only) in [
        ("discord%3Au1", "Send the checklist"),
        ("name%3Aguest+%26+co", "Review the draft"),
        ("unassigned", "Pick a date"),
    ] {
        let page = client.get(&format!("/action-items?person={query}")).await;
        assert_eq!(page.status, 200);
        for task in ["Send the checklist", "Review the draft", "Pick a date"] {
            assert_eq!(page.text.contains(task), task == only);
        }
        assert!(page.text.contains(&format!(
            "href=\"/action-items?person={query}\" aria-current=\"true\""
        )));
    }
    let all = client.get("/action-items?completed=1").await;
    assert!(all.text.contains("Book the venue") && all.text.contains("Completed Owner"));
    assert!(all.text.contains("3 open across 3 people"));
}

#[tokio::test]
async fn checking_off_removes_the_item_from_the_open_fragment_and_preserves_the_filter() {
    let state = dashboard().await;
    let id = action_meeting(&state, "g1", "Source");
    seed_todos(
        &state,
        "g1",
        id,
        &[(None, "Ship the update"), (Some("Guest"), "Stay open")],
    );
    let id = todo_id(&state, "g1", "Ship the update");
    let client = Client::changed_admin(&state);
    let res = client
        .raw(
            "POST",
            &format!("/todos/{id}/done?person=unassigned&guild=g1"),
            Some("done=on"),
            &[FORM, HX],
        )
        .await;
    assert_eq!(res.status, 200);
    assert!(
        !res.text.contains("<!doctype")
            && !res.text.contains("Ship the update")
            && !res.text.contains("Stay open")
    );
    assert!(res.text.contains("No open action items"));
    assert!(autofocus_target(&res.text).contains(r#"aria-pressed="false""#));
    let all = client.get("/action-items?completed=1").await;
    assert!(all.text.contains("Ship the update"));
    let kept = client
        .raw(
            "POST",
            &format!("/todos/{id}/done?completed=1&guild=g1"),
            Some("done=on"),
            &[FORM, HX],
        )
        .await;
    assert!(autofocus_target(&kept.text).contains(&format!(r#"id="action-check-{id}""#)));
    let res = client
        .form(&format!("/todos/{id}/done?completed=1&guild=g1"), "")
        .await;
    assert_eq!(res.status, 303);
    assert_eq!(res.headers[header::LOCATION], "/action-items?completed=1");
    assert!(
        client
            .get("/action-items")
            .await
            .text
            .contains("Ship the update")
    );
}

#[tokio::test]
async fn editing_is_inline_and_updates_the_meeting_view() {
    let state = dashboard().await;
    let meeting = action_meeting(&state, "g1", "Launch plan");
    seed_todos(&state, "g1", meeting, &[(None, "Old task")]);
    let task = todo_id(&state, "g1", "Old task");
    let client = Client::changed_admin(&state);
    let editor = client.get(&format!("/action-items?edit={task}")).await;
    assert!(editor.text.contains("value=\"Old task\""));
    let path = format!("/todos/{task}/edit?guild=g1");
    let invalid = client
        .raw("POST", &path, Some("task=+++"), &[FORM, HX])
        .await;
    assert_eq!(invalid.status, 400);
    let row = invalid
        .text
        .split_once(&format!(r#"id="action-item-{task}""#))
        .unwrap()
        .1
        .split_once("</li>")
        .unwrap()
        .0;
    assert!(row.contains("role=\"alert\"") && row.contains("Action item text cannot be empty"));
    let res = client.form(&path, "task=++New+task++").await;
    assert_eq!(res.status, 303);
    assert!(client.get("/action-items").await.text.contains("New task"));
    assert!(
        client
            .get(&format!("/meetings/{meeting}"))
            .await
            .text
            .contains("New task")
    );
}

#[tokio::test]
async fn reassign_supports_past_attendees_existing_unlinked_names_and_no_owner() {
    let state = dashboard().await;
    let id = action_meeting(&state, "g1", "Source");
    seed_todos(&state, "g1", id, &[(Some("Guest"), "Check the entry")]);
    let previous = meeting(&state, "g1", "ops", "archive");
    for (user, name) in [("u1", "Alice"), ("u2", "Bob")] {
        state
            .store
            .add_attendee(previous, Some(user), Some(name))
            .unwrap();
    }
    let id = todo_id(&state, "g1", "Check the entry");
    let client = Client::changed_admin(&state);
    let editor = client.get(&format!("/action-items?reassign={id}")).await;
    assert!(autofocus_target(&editor.text).contains(r#"name="assignee" value="discord:u1""#));
    for name in ["Alice", "Bob", "Guest"] {
        assert!(editor.text.contains(name));
    }
    let path = format!("/todos/{id}/reassign?guild=g1");
    let bad = client.form(&path, "assignee=discord%3Au9").await;
    assert_eq!(bad.status, 400);
    let res = client.raw("POST", &path, Some("assignee=discord%3Au1&assignee=discord%3Au2&assignee=name%3Aguest&assignee=discord%3Au1"), &[FORM, HX]).await;
    assert_eq!(res.status, 200);
    let todo = state.store.get_todo(id).unwrap().unwrap();
    let names = todo
        .assignees
        .iter()
        .map(|a| (a.user_id.as_deref(), a.name.as_deref()))
        .collect::<Vec<_>>();
    assert_eq!(
        names,
        [
            (Some("u1"), Some("Alice")),
            (Some("u2"), Some("Bob")),
            (None, Some("Guest"))
        ]
    );
    assert_eq!(client.form(&path, "").await.status, 303);
    let page = client.get("/action-items?person=unassigned").await;
    assert!(page.text.contains("Check the entry"));
}

#[tokio::test]
async fn delete_notice_survives_redirect_undo_restores_only_latest_and_dismiss_clears_it() {
    let state = dashboard().await;
    let meeting = action_meeting(&state, "g1", "Source");
    seed_todos(
        &state,
        "g1",
        meeting,
        &[(None, "First task"), (None, "Second task")],
    );
    let first = todo_id(&state, "g1", "First task");
    let second = todo_id(&state, "g1", "Second task");
    let mut client = Client::changed_admin(&state);
    let session = client.cookie.clone().unwrap();
    for id in [first, second] {
        let res = client
            .form(&format!("/todos/{id}/delete?guild=g1"), "")
            .await;
        assert_eq!(res.status, 303);
        client.cookie = Some(format!("{session}; {}", res.cookie()));
    }
    let page = client.get("/action-items").await;
    assert!(!page.text.contains("First task") && page.text.contains("Action item deleted"));
    assert!(page.text.contains(&format!("/todos/{second}/restore")));
    assert_eq!(
        client
            .form(&format!("/todos/{first}/restore?guild=g1"), "")
            .await
            .status,
        404
    );
    let restored = client
        .raw(
            "POST",
            &format!("/todos/{second}/restore?guild=g1"),
            Some(""),
            &[FORM, HX],
        )
        .await;
    assert_eq!(restored.status, 200);
    assert!(
        restored.text.contains("Second task") && !restored.text.contains("Action item deleted")
    );
    assert!(autofocus_target(&restored.text).contains(&format!(r#"id="action-check-{second}""#)));
    assert!(
        restored.text.contains(
            r#"hx-swap-oob="textContent:#action-items-announcement">Action item restored."#
        )
    );
    assert!(
        state
            .store
            .get_todo(first)
            .unwrap()
            .unwrap()
            .deleted_at
            .is_some()
    );
    let deleted = client
        .raw(
            "POST",
            &format!("/todos/{second}/delete?guild=g1"),
            Some(""),
            &[FORM, HX],
        )
        .await;
    assert!(deleted.text.contains(">Undo</button>"));
    assert!(autofocus_target(&deleted.text).starts_with("button "));
    assert!(
        deleted.text.contains(
            r#"hx-swap-oob="textContent:#action-items-announcement">Action item deleted."#
        )
    );
    client.cookie = Some(format!("{session}; {}", deleted.cookie()));
    let dismissed = client
        .raw(
            "POST",
            "/todos/undo/dismiss?guild=g1",
            Some(""),
            &[FORM, HX],
        )
        .await;
    assert_eq!(dismissed.status, 200);
    assert!(!dismissed.text.contains("Undo"));
    assert!(
        dismissed.headers[header::SET_COOKIE]
            .to_str()
            .unwrap()
            .contains("Max-Age=0")
    );
}

#[tokio::test]
async fn undo_cookie_has_ten_minute_lifetime_and_tracks_https() {
    let state = dashboard().await.with_trusted_proxy("loopback").unwrap();
    let meeting = action_meeting(&state, "g1", "Source");
    seed_todos(
        &state,
        "g1",
        meeting,
        &[(None, "First task"), (None, "Second task")],
    );
    let client = Client::changed_admin(&state);
    for (task, scheme) in [("First task", "http"), ("Second task", "https")] {
        let id = todo_id(&state, "g1", task);
        let deleted = client
            .raw(
                "POST",
                &format!("/todos/{id}/delete?guild=g1"),
                Some(""),
                &[FORM, HX, ("x-forwarded-proto", scheme)],
            )
            .await;
        assert_eq!(deleted.status, 200);
        let cookie = deleted.headers[header::SET_COOKIE].to_str().unwrap();
        assert!(cookie.contains("; Max-Age=600"));
        assert_eq!(cookie.ends_with("; Secure"), scheme == "https");
    }
}

#[tokio::test]
async fn merge_keeps_oldest_text_and_source_unions_assignees_and_requires_all_done() {
    let state = dashboard().await;
    let early = action_meeting(&state, "g1", "Original meeting");
    let later = action_meeting(&state, "g1", "Other meeting");
    for id in [early, later] {
        for (user, name) in [("u1", "Alice"), ("u2", "Bob")] {
            state
                .store
                .add_attendee(id, Some(user), Some(name))
                .unwrap();
        }
    }
    seed_todos(&state, "g1", early, &[(Some("Alice"), "Original text")]);
    seed_todos(
        &state,
        "g1",
        later,
        &[(Some("Alice, Bob"), "Duplicate text"), (None, "Third task")],
    );
    let oldest = todo_id(&state, "g1", "Original text");
    let newer = todo_id(&state, "g1", "Duplicate text");
    let third = todo_id(&state, "g1", "Third task");
    completed(&state, oldest);
    let client = Client::changed_admin(&state);
    let mode = client.get("/action-items?completed=1&merge=1").await;
    assert!(mode.text.contains("Select at least two action items"));
    assert!(mode.text.contains("Cancel to change filters."));
    assert!(
        mode.text
            .contains(" inert>\n    <nav aria-label=\"Filter by assignee\"")
    );
    assert!(mode.text.find(">Merge selected<").unwrap() < mode.text.find(">Cancel<").unwrap());
    assert!(autofocus_target(&mode.text).contains(r#"name="ids""#));
    let path = "/todos/merge?completed=1&guild=g1";
    let bad = client
        .raw(
            "POST",
            path,
            Some(&format!("ids={oldest}&ids={oldest}")),
            &[FORM, HX],
        )
        .await;
    assert_eq!(bad.status, 400);
    assert!(
        bad.text.contains("role=\"alert\"")
            && bad
                .text
                .contains("Select at least two action items to merge.")
    );
    let merged = client
        .raw(
            "POST",
            path,
            Some(&format!("ids={newer}&ids={oldest}")),
            &[FORM, HX],
        )
        .await;
    assert_eq!(merged.status, 200);
    assert!(merged.text.contains("Original text") && !merged.text.contains("Duplicate text"));
    assert!(merged.text.contains(&format!("href=\"/meetings/{early}\"")));
    let kept = state.store.get_todo(oldest).unwrap().unwrap();
    assert_eq!((kept.meeting_id, kept.done), (Some(early), 0));
    assert_eq!(
        kept.assignees
            .iter()
            .map(|a| a.name.as_deref().unwrap())
            .collect::<Vec<_>>(),
        ["Alice", "Bob"]
    );
    completed(&state, oldest);
    completed(&state, third);
    assert_eq!(
        client
            .form(path, &format!("ids={oldest}&ids={third}"))
            .await
            .status,
        303
    );
    assert_eq!(state.store.get_todo(oldest).unwrap().unwrap().done, 1);
}

#[tokio::test]
async fn members_never_get_action_item_mutation_controls_and_posts_are_forbidden() {
    let state = dashboard().await;
    let meeting = action_meeting(&state, "g1", "Source");
    seed_todos(&state, "g1", meeting, &[(None, "Visible task")]);
    let task = todo_id(&state, "g1", "Visible task");
    let client = Client::new(&state).member(&state, member(&state, "reader", &PASSWORD, false));
    for path in [
        "/action-items".into(),
        format!("/action-items?edit={task}"),
        format!("/action-items?reassign={task}"),
        "/action-items?merge=1".into(),
    ] {
        let page = client.get(&path).await;
        assert_eq!(page.status, 200);
        assert!(page.text.contains("Visible task"));
        assert!(!page.text.contains("/todos/") && !page.text.contains("Merge duplicates"));
    }
    for (path, body) in [
        (format!("/todos/{task}/done?guild=g1"), "done=on"),
        (format!("/todos/{task}/edit"), "task=Other"),
        (format!("/todos/{task}/reassign"), ""),
        (format!("/todos/{task}/delete"), ""),
        (format!("/todos/{task}/restore"), ""),
        ("/todos/merge".into(), ""),
        ("/todos/undo/dismiss".into(), ""),
    ] {
        let res = client.form(&path, body).await;
        assert_eq!(res.status, 403, "{path}");
        assert!(res.text.contains("role=\"alert\""));
    }
}

#[tokio::test]
async fn action_item_writes_cannot_target_another_server_or_an_outdated_server_selection() {
    let state = dashboard().await;
    let id = action_meeting(&state, "g2", "Other source");
    seed_todos(
        &state,
        "g2",
        id,
        &[(None, "Other task"), (None, "Second other task")],
    );
    let id = todo_id(&state, "g2", "Other task");
    let second = todo_id(&state, "g2", "Second other task");
    let client = Client::changed_admin(&state);
    assert_eq!(
        client
            .form(&format!("/todos/{id}/delete?guild=g1"), "")
            .await
            .status,
        404
    );
    assert_eq!(
        client
            .form(&format!("/todos/{id}/done?guild=g2"), "done=on")
            .await
            .status,
        409
    );
    assert_eq!(
        client
            .form("/todos/merge?guild=g1", &format!("ids={id}&ids={second}"))
            .await
            .status,
        404
    );
    let todo = state.store.get_todo(id).unwrap().unwrap();
    assert_eq!(todo.done, 0);
    assert!(todo.deleted_at.is_none());
}

#[tokio::test]
async fn distinguishes_no_server_no_open_action_items_and_no_action_items() {
    let no_server = state().await;
    let client = Client::changed_admin(&no_server);
    assert!(
        client
            .get("/action-items")
            .await
            .text
            .contains(">No Discord server yet</h2>")
    );

    let state = dashboard().await;
    let client = Client::changed_admin(&state);
    for path in ["/action-items", "/action-items?completed=1"] {
        let page = client.get(path).await.text;
        assert!(page.contains("No action items yet"));
        assert!(!page.contains("Turn on Show completed"));
    }

    let meeting = action_meeting(&state, "g1", "Source");
    seed_todos(&state, "g1", meeting, &[(None, "Review the draft")]);
    let page = client.get("/action-items").await.text;
    assert!(page.contains(">1 open</p>"));
    assert!(!page.contains("across 0 people"));

    completed(&state, todo_id(&state, "g1", "Review the draft"));
    let page = client.get("/action-items").await.text;
    assert!(page.contains("No open action items"));
    assert!(page.contains("Turn on Show completed"));
}

#[tokio::test]
async fn load_failure_has_an_alert_and_a_retry_link() {
    let state = dashboard().await;
    let meeting = action_meeting(&state, "g1", "Source");
    seed_todos(&state, "g1", meeting, &[(None, "Visible task")]);
    let client = Client::changed_admin(&state);
    state
        .store
        .with_connection(|db| {
            db.execute_batch("ALTER TABLE todo_assignees RENAME TO unavailable_todo_assignees")?;
            Ok(())
        })
        .unwrap();

    let failed = client.raw("GET", "/action-items", None, &[HX]).await;
    assert_eq!(failed.status, 500);
    let alert = failed
        .text
        .split_once(r#"role="alert""#)
        .unwrap()
        .1
        .split_once("</p>")
        .unwrap()
        .0;
    assert!(alert.contains("<svg"));
    assert!(!alert.split_once('>').unwrap().0.contains("bg-surface"));
    assert!(!alert.split_once('>').unwrap().0.contains("border"));
    assert!(alert.contains("Could not load action items."));
    assert!(failed.text.contains("Retry") && !failed.text.contains("<!doctype"));
}

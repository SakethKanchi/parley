use super::*;

#[tokio::test]
async fn a_model_only_patch_validates_against_the_stored_stt_provider() {
    let state = state().await;
    store::config::set_guild_config(
        &state.store,
        "g1",
        json!({"sttProvider":"openai"}).as_object().unwrap(),
    )
    .unwrap();
    let client = Client::changed_admin(&state);
    let path = "/api/guilds/g1/config";
    let invalid = client
        .send("PATCH", path, Some(json!({"sttModel":"tiny"})))
        .await;
    assert_eq!(invalid.status, 400);
    assert!(
        invalid.json()["error"]
            .as_str()
            .unwrap()
            .contains("Invalid openai model")
    );
    let valid = client
        .send("PATCH", path, Some(json!({"sttModel":"gpt-transcribe"})))
        .await;
    assert_eq!(valid.status, 200);
    assert_eq!(valid.json()["config"]["sttModel"], "gpt-transcribe");
}

#[tokio::test]
async fn switching_to_openai_replaces_a_saved_local_model() {
    let state = state().await;
    state.env.write().unwrap().summarizers.openai.api_key = Some(test_secret());
    store::config::set_guild_config(
        &state.store,
        "g1",
        json!({"sttModel":"tiny"}).as_object().unwrap(),
    )
    .unwrap();
    let saved = Client::changed_admin(&state)
        .send(
            "PATCH",
            "/api/guilds/g1/config",
            Some(json!({"sttProvider":"openai"})),
        )
        .await;
    assert_eq!(saved.status, 200);
    assert_eq!(saved.json()["config"]["sttModel"], "whisper-1");
}

#[tokio::test]
async fn get_api_guilds_and_meetings_and_todos() {
    let state = state().await;
    let id = meeting(&state, "g1", "c", "gen");
    seed_todos(&state, "g1", id, &[(Some("Al"), "x")]);
    let client = Client::changed_admin(&state);
    assert_eq!(
        client.get("/api/guilds").await.json(),
        json!([{"id":"g1","name":"g1"}])
    );
    assert_eq!(
        client
            .get("/api/guilds/g1/meetings")
            .await
            .json()
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let todos = client.get("/api/guilds/g1/todos").await.json();
    let list = todos.as_array().unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(
        client
            .send(
                "PATCH",
                &format!("/api/todos/{}", list[0]["id"]),
                Some(json!({"done":true}))
            )
            .await
            .status,
        200
    );
    assert_eq!(
        client.get("/api/guilds/g1/todos?open=1").await.json(),
        json!([])
    );
}

#[tokio::test]
async fn action_item_edit_delete_restore_merge_and_people_routes() {
    let state = state().await;
    let id = meeting(&state, "g1", "c", "gen");
    state
        .store
        .add_attendee(id, Some("u1"), Some("Alice Wong"))
        .unwrap();
    state
        .store
        .add_attendee(id, Some("u2"), Some("Bob"))
        .unwrap();
    seed_todos(
        &state,
        "g1",
        id,
        &[(Some("Alice"), "one"), (Some("Bob"), "two")],
    );
    let client = Client::changed_admin(&state);
    assert_eq!(
        client.get("/api/guilds/g1/people").await.json(),
        json!([{"userId":"u1","name":"Alice Wong"},{"userId":"u2","name":"Bob"}])
    );
    let todos = client.get("/api/guilds/g1/todos").await.json();
    let todos = todos.as_array().unwrap();
    let one = todos.iter().find(|t| t["task"] == "one").unwrap();
    let two = todos.iter().find(|t| t["task"] == "two").unwrap();
    assert_eq!(
        one["assignees"],
        json!([{"userId":"u1","name":"Alice Wong"}])
    );
    let first = format!("/api/todos/{}", one["id"]);
    let second = format!("/api/todos/{}", two["id"]);
    let edited = client
        .send(
            "PATCH",
            &first,
            Some(json!({"task":"one, sharper","assignees":[{"userId":"u2"}]})),
        )
        .await
        .json();
    assert_eq!(edited["todo"]["task"], "one, sharper");
    assert_eq!(edited["todo"]["done"], 0);
    assert_eq!(
        edited["todo"]["assignees"],
        json!([{"userId":"u2","name":"Bob"}])
    );
    for (path, patch, status) in [
        (&first, json!({"task":""}), 400),
        (&first, json!({"assignees":"Bob"}), 400),
        (&second, json!({"task":"one, sharper"}), 409),
        (&"/api/todos/9999".to_owned(), json!({"done":true}), 404),
    ] {
        assert_eq!(client.send("PATCH", path, Some(patch)).await.status, status);
    }
    assert_eq!(client.send("DELETE", &second, None).await.status, 200);
    assert_eq!(
        client
            .get("/api/guilds/g1/todos")
            .await
            .json()
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        client
            .post(&format!("{second}/restore"), json!({}))
            .await
            .status,
        200
    );
    let merged = client
        .post("/api/todos/merge", json!({"ids":[one["id"],two["id"]]}))
        .await
        .json();
    assert_eq!(merged["todo"]["id"], one["id"]);
    assert_eq!(
        client
            .get("/api/guilds/g1/todos")
            .await
            .json()
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        client
            .post("/api/todos/merge", json!({"ids":[one["id"]]}))
            .await
            .status,
        400
    );
}

#[tokio::test]
async fn non_admins_cannot_edit_delete_restore_or_merge_action_items() {
    let state = state().await;
    let meeting = meeting(&state, "g1", "c", "gen");
    seed_todos(
        &state,
        "g1",
        meeting,
        &[(Some("Al"), "x"), (Some("Al"), "y")],
    );
    let client =
        Client::new(&state).member(&state, member(&state, "bob", PASSWORD.as_str(), false));
    let todos = client.get("/api/guilds/g1/todos").await.json();
    let a = &todos[0]["id"];
    let b = &todos[1]["id"];
    for (method, path, payload) in [
        (
            "PATCH",
            format!("/api/todos/{a}"),
            Some(json!({"task":"z"})),
        ),
        ("DELETE", format!("/api/todos/{a}"), None),
        ("POST", format!("/api/todos/{a}/restore"), None),
        (
            "POST",
            "/api/todos/merge".into(),
            Some(json!({"ids":[a,b]})),
        ),
    ] {
        assert_eq!(client.send(method, &path, payload).await.status, 403);
    }
    assert_eq!(client.get("/api/guilds/g1/todos").await.json(), todos);
}

#[tokio::test]
async fn get_config_returns_providers_and_patch_validates() {
    let state = state().await;
    let client = Client::changed_admin(&state);
    let path = "/api/guilds/g1/config";
    let data = client.get(path).await.json();
    assert!(
        data["providers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["provider"] == "openrouter")
    );
    assert!(data["secrets"]["openrouter"].is_boolean());
    assert_eq!(data["defaultModels"]["openrouter"], "openai/gpt-4o-mini");
    assert_eq!(data["config"]["summarizerProvider"], "gemini");
    assert!(data["config"]["summaryPrompt"].is_null());
    let bad = client
        .send("PATCH", path, Some(json!({"provider":"not-a-provider"})))
        .await;
    assert_eq!(bad.status, 400);
    let model = client
        .send("PATCH", path, Some(json!({"whisperModel":"base"})))
        .await;
    assert_eq!(model.status, 200);
    assert_eq!(model.json()["config"]["whisperModel"], "base");
    let prompt = "Return JSON meeting notes.";
    let set = client
        .send("PATCH", path, Some(json!({"summaryPrompt":prompt})))
        .await;
    assert_eq!(set.status, 200);
    assert_eq!(set.json()["config"]["summaryPrompt"], prompt);
    assert_eq!(
        client.get(path).await.json()["config"]["summaryPrompt"],
        prompt
    );
    for (prompt, status) in [
        (json!("   "), 400),
        (Value::Null, 200),
        (json!(format!("  {}  ", "x".repeat(20_000))), 200),
    ] {
        let response = client
            .send("PATCH", path, Some(json!({"summaryPrompt":prompt})))
            .await;
        assert_eq!(response.status, status);
        if prompt.is_null() {
            assert_eq!(response.json()["config"]["summaryPrompt"], Value::Null);
        }
    }
}

#[tokio::test]
async fn get_provider_models_returns_a_catalog_and_rejects_unknown_providers() {
    let state = state().await;
    let client = Client::changed_admin(&state);
    let _cache = OLLAMA_CACHE_TEST.lock().await;
    let catalog = client
        .get("/api/providers/ollama/models?refresh=1")
        .await
        .json();
    assert_eq!(catalog["provider"], "ollama");
    assert_eq!(catalog["source"], "curated");
    assert_eq!(catalog["error"], "fetch failed");
    let models = catalog["models"].as_array().unwrap();
    assert!(!models.is_empty());
    assert!(
        models
            .iter()
            .all(|m| m["id"].is_string() && m["label"].is_string())
    );
    assert_eq!(catalog["default"], "llama3");
    assert_eq!(client.get("/api/providers/nope/models").await.status, 400);
}

#[tokio::test]
async fn get_config_includes_stt_providers_with_the_sidecar_default() {
    let client = Client::changed_admin(&state().await);
    let config = client.get("/api/guilds/g1/config").await.json();
    let providers: Vec<_> = config["sttProviders"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| &p["provider"])
        .collect();
    assert_eq!(providers, ["sidecar", "openai"]);
    assert_eq!(config["config"]["sttProvider"], "sidecar");
}

#[tokio::test]
async fn post_system_sidecar_start_stop_drives_the_controller() {
    let mut state = state().await;
    let sidecar = Arc::new(FakeSidecar::default());
    state.sidecar = Some(sidecar.clone());
    let client = Client::changed_admin(&state);
    let started = client.send("POST", "/api/system/sidecar/start", None).await;
    assert_eq!(started.status, 200);
    assert_eq!(started.json()["sidecar"]["state"], "running");
    let stopped = client.send("POST", "/api/system/sidecar/stop", None).await;
    assert_eq!(stopped.json()["sidecar"]["state"], "stopped");
    assert_eq!(*sidecar.0.lock().unwrap(), ["start", "stop"]);
    assert_eq!(
        client.get("/api/system/status").await.json()["sidecar"]["state"],
        "stopped"
    );
}

#[tokio::test]
async fn switching_a_guild_to_a_cloud_stt_provider_auto_stops_the_sidecar() {
    let mut state = state().await;
    state.env.write().unwrap().summarizers.openai.api_key = Some(test_secret());
    let sidecar = Arc::new(FakeSidecar(Mutex::new(vec!["start"])));
    state.sidecar = Some(sidecar.clone());
    let client = Client::changed_admin(&state);
    for (provider, status, action) in [
        ("openai", "stopped", "stop"),
        ("sidecar", "running", "start"),
    ] {
        let res = client
            .send(
                "PATCH",
                "/api/guilds/g1/config",
                Some(json!({"sttProvider":provider})),
            )
            .await;
        assert_eq!(res.status, 200);
        let body = res.json();
        assert_eq!(body["config"]["sttProvider"], provider);
        assert_eq!(body["sidecar"]["state"], status);
        assert_eq!(sidecar.0.lock().unwrap().last(), Some(&action));
    }
}

#[tokio::test]
async fn get_api_guilds_merges_live_client_cache_with_db_guilds_no_duplicates() {
    let mut state = state().await;
    meeting(&state, "g1", "c", "gen");
    state.bot = Some(Arc::new(FakeBot {
        guilds: vec![
            Channel {
                id: "g1".into(),
                name: "Guild One".into(),
            },
            Channel {
                id: "g2".into(),
                name: "Fresh Guild".into(),
            },
        ],
        ..Default::default()
    }));
    assert_eq!(
        Client::changed_admin(&state)
            .get("/api/guilds")
            .await
            .json(),
        json!([{"id":"g1","name":"Guild One"},{"id":"g2","name":"Fresh Guild"}])
    );
}

#[tokio::test]
async fn todos_assignee_filter_and_assignees_endpoint() {
    let state = state().await;
    let id = meeting(&state, "g1", "c", "gen");
    seed_todos(&state, "g1", id, &[(Some("Alice"), "a"), (None, "c")]);
    let client = Client::changed_admin(&state);
    for (query, count) in [
        ("", 2),
        ("?assignee=Alice", 1),
        ("?assignee=__unassigned__", 1),
    ] {
        assert_eq!(
            client
                .get(&format!("/api/guilds/g1/todos{query}"))
                .await
                .json()
                .as_array()
                .unwrap()
                .len(),
            count
        );
    }
    let assignees = client.get("/api/guilds/g1/assignees").await.json();
    assert_eq!(assignees, json!([{"assignee":null},{"assignee":"Alice"}]));
}

#[tokio::test]
async fn get_api_meetings_id_returns_bundle() {
    let state = state().await;
    let id = meeting(&state, "g1", "c", "gen");
    state
        .store
        .replace_utterances(id, &[utterance("hello", 0)], true)
        .unwrap();
    state
        .store
        .save_summary(
            id,
            &json!({"tldr":"hi","actionItems":[]}),
            &json!([]),
            Some("test:m"),
            None,
            None,
        )
        .unwrap();
    let bundle = Client::changed_admin(&state)
        .get(&format!("/api/meetings/{id}"))
        .await
        .json();
    assert_eq!(bundle["meeting"]["id"], id);
    assert_eq!(bundle["summary"]["notes"]["tldr"], "hi");
    assert_eq!(bundle["utterances"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn merge_cleans_source_audio_and_leaves_the_target_retryable_on_summary_failure() {
    let state = state().await;
    let target = meeting(&state, "g1", "c", "target");
    let source = meeting(&state, "g1", "c", "source");
    for id in [target, source] {
        state
            .store
            .replace_utterances(id, &[utterance("speech", 0)], true)
            .unwrap();
        state.store.set_meeting_status(id, "done", None).unwrap();
    }
    state
        .store
        .save_summary(target, &json!({"tldr":"old"}), &json!([]), None, None, None)
        .unwrap();
    provider(&state, "g1", "openai");
    let audio = crate::audio_dir(&state.data_dir, source);
    fs::create_dir_all(&audio).unwrap();
    fs::write(audio.join("1_0.pcm"), [0; 32]).unwrap();
    let client = Client::changed_admin(&state);
    let path = format!("/api/meetings/{target}");
    let response = client
        .post(&format!("{path}/merge"), json!({"sourceIds":[source]}))
        .await;
    assert_eq!(response.status, 502);
    assert_eq!(
        response.json(),
        json!({"error":"OPENAI_API_KEY is not set in .env","merged":[source]})
    );
    assert_eq!(
        state.store.get_meeting(target).unwrap().unwrap().status,
        "summary_failed"
    );
    assert_eq!(client.get(&path).await.json()["retry"]["eligible"], true);
    assert!(state.store.get_meeting(source).unwrap().is_none());
    assert!(!audio.exists());
}

#[tokio::test]
async fn merge_refuses_saved_audio_that_was_not_fully_transcribed() {
    let state = state().await;
    provider(&state, "g1", "fake");
    let client = Client::changed_admin(&state);
    for (complete, incomplete_target) in [
        (Some(false), false),
        (None, false),
        (Some(false), true),
        (None, true),
    ] {
        let incomplete = meeting(&state, "g1", "c", "standup");
        let other = meeting(&state, "g1", "c", "other");
        for id in [incomplete, other] {
            state
                .store
                .replace_utterances(id, &[utterance("speech", 0)], true)
                .unwrap();
            state.store.set_meeting_status(id, "done", None).unwrap();
        }
        state
            .store
            .set_transcription_complete(incomplete, complete)
            .unwrap();
        let audio = crate::audio_dir(&state.data_dir, incomplete);
        fs::create_dir_all(&audio).unwrap();
        fs::write(audio.join("1_0.pcm"), [0; 32]).unwrap();
        let (target, source) = if incomplete_target {
            (incomplete, other)
        } else {
            (other, incomplete)
        };
        let path = format!("/api/meetings/{target}/merge");
        let body = json!({"sourceIds":[source]});
        let refused = client.post(&path, body.clone()).await;
        assert_eq!(refused.status, 409);
        let expected = if incomplete_target {
            "Retry transcription before merging into this meeting.".into()
        } else {
            format!("Retry transcription of meeting {source} (#standup, 2026-01-02) before merging")
        };
        assert!(refused.text.contains(&expected), "{}", refused.text);
        for id in [incomplete, other] {
            assert_eq!(state.store.list_utterances(id).unwrap().len(), 1);
            assert_eq!(state.store.get_meeting(id).unwrap().unwrap().status, "done");
        }
        assert!(audio.join("1_0.pcm").is_file());

        // Without saved audio nothing can be lost, whatever the completion flag says.
        fs::remove_dir_all(&audio).unwrap();
        assert_eq!(client.post(&path, body).await.status, 200);
        assert_eq!(state.store.list_utterances(target).unwrap().len(), 2);
    }
}

#[tokio::test]
async fn merge_keeps_the_source_when_the_target_is_deleted_during_the_request() {
    let state = state().await;
    provider(&state, "g1", "fake");
    let target = meeting(&state, "g1", "c", "target");
    let source = meeting(&state, "g1", "c", "source");
    for id in [target, source] {
        state
            .store
            .replace_utterances(id, &[utterance("speech", 0)], true)
            .unwrap();
        state.store.set_meeting_status(id, "done", None).unwrap();
    }
    let client = Client::changed_admin(&state);
    // The merge reads the provider settings after it looks up the meetings, so holding them
    // lets the delete land between that lookup and the merge transaction.
    let (locked, wait) = std::sync::mpsc::channel();
    let deleting = std::thread::spawn({
        let state = state.clone();
        move || {
            let _env = state.env.write().unwrap();
            locked.send(()).unwrap();
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            while !state.api_merges.lock().unwrap().contains_key(&target) {
                assert!(
                    std::time::Instant::now() < deadline,
                    "the merge never started"
                );
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
            state.store.delete_meeting(target).unwrap();
        }
    });
    wait.recv().unwrap();
    let response = client
        .post(
            &format!("/api/meetings/{target}/merge"),
            json!({"sourceIds":[source]}),
        )
        .await;
    deleting.join().unwrap();
    assert_eq!(response.status, 404);
    assert_eq!(response.json(), json!({"error":"meeting not found"}));
    assert_eq!(state.store.list_utterances(source).unwrap().len(), 1);
    let kept = client.get(&format!("/api/meetings/{source}")).await;
    assert_eq!(kept.status, 200);
}

#[tokio::test]
async fn delete_and_merge_refuse_active_meetings() {
    let state = state().await;
    let active = meeting(&state, "g1", "c", "live");
    let done = meeting(&state, "g1", "c", "done");
    state.store.set_meeting_status(done, "done", None).unwrap();
    let audio = crate::audio_dir(&state.data_dir, active);
    fs::create_dir_all(&audio).unwrap();
    fs::write(audio.join("1_0.pcm"), [0; 32]).unwrap();
    let client = Client::changed_admin(&state);
    let live_path = format!("/api/meetings/{active}");
    let done_path = format!("/api/meetings/{done}");
    for status in ["recording", "processing"] {
        state
            .store
            .set_meeting_status(active, status, None)
            .unwrap();
        for response in [
            client.send("DELETE", &live_path, None).await,
            client
                .post(&format!("{live_path}/merge"), json!({"sourceIds":[done]}))
                .await,
            client
                .post(&format!("{done_path}/merge"), json!({"sourceIds":[active]}))
                .await,
        ] {
            assert_eq!(response.status, 409);
            assert_eq!(
                response.json(),
                json!({"error":"This meeting is still being recorded or processed."})
            );
        }
        assert_eq!(
            state.store.get_meeting(active).unwrap().unwrap().status,
            status
        );
        assert_eq!(
            state.store.get_meeting(done).unwrap().unwrap().status,
            "done"
        );
        assert!(audio.join("1_0.pcm").is_file());
    }
}

#[tokio::test]
async fn meeting_detail_offers_retry_for_partial_done_audio() {
    let state = state().await;
    let id = meeting(&state, "g1", "c", "gen");
    state
        .store
        .replace_utterances(
            id,
            &[store::UtteranceContent {
                text: Some("partial".into()),
                ..Default::default()
            }],
            false,
        )
        .unwrap();
    state.store.set_meeting_status(id, "done", None).unwrap();
    let client = Client::changed_admin(&state);
    let path = format!("/api/meetings/{id}");
    assert_eq!(client.get(&path).await.json()["retry"]["eligible"], false);
    let audio = crate::audio_dir(&state.data_dir, id);
    fs::create_dir_all(&audio).unwrap();
    fs::write(audio.join("1_0.pcm"), [0; 32]).unwrap();
    let retry = &client.get(&path).await.json()["retry"];
    assert_eq!(retry["eligible"], true);
    assert_eq!(retry["action"], "retranscribe");
}

#[tokio::test]
async fn post_ask_returns_an_answer_using_the_guild_provider() {
    let state = state().await;
    let id = meeting(&state, "g1", "c", "gen");
    state
        .store
        .replace_utterances(id, &[utterance("ship friday", 0)], true)
        .unwrap();
    provider(&state, "g1", "fake");
    let client = Client::changed_admin(&state);
    let path = format!("/api/guilds/g1/meetings/{id}/ask");
    let answer = client
        .post(&path, json!({"question":"when do we ship?"}))
        .await;
    assert_eq!(answer.status, 200);
    assert!(answer.json()["answer"].is_string());
    assert_eq!(client.post(&path, json!({"question":""})).await.status, 400);
}

#[tokio::test]
async fn get_api_system_status_reports_bot_and_connection_managed() {
    let mut state = state().await;
    state.bot = Some(Arc::new(FakeBot::default()));
    let data = Client::changed_admin(&state)
        .get("/api/system/status")
        .await
        .json();
    assert_eq!(data["managed"], true);
    assert_eq!(data["bot"]["connected"], true);
    assert_eq!(data["bot"]["user"]["tag"], "Parley#1");
    assert!(data["connection"].is_object());
    assert!(data["connection"]["discordToken"].get("value").is_none());
}

#[tokio::test]
async fn a_failed_provider_key_write_leaves_both_in_memory_settings_unchanged() {
    let mut state = state().await;
    state.env_file = state.data_dir.join("missing").join(".env");
    let response = Client::changed_admin(&state)
        .send(
            "PUT",
            "/api/providers/openai/key",
            Some(json!({"key":test_secret()})),
        )
        .await;
    assert_eq!(response.status, 400);
    assert_eq!(response.json(), json!({"error":"Could not save settings."}));
    let env = state.env.read().unwrap();
    assert!(!store::secrets::secret_status(&env.settings).openai);
    assert!(env.summarizers.openai.api_key.is_none());
}

#[tokio::test]
async fn put_api_system_connection_requires_a_recognized_field() {
    let client = Client::changed_admin(&state().await);
    assert_eq!(
        client
            .send("PUT", "/api/system/connection", Some(json!({"nope":"x"})))
            .await
            .status,
        400
    );
}

#[tokio::test]
async fn post_api_system_bot_action_is_rejected_when_unmanaged() {
    let client = Client::changed_admin(&state().await);
    assert_eq!(
        client
            .send("POST", "/api/system/bot/start", None)
            .await
            .status,
        400
    );
}

#[tokio::test]
async fn d3_non_admin_user_gets_403_on_admin_gated_routes() {
    let mut state = state().await;
    let id = meeting(&state, "g1", "c", "gen");
    state.bot = Some(Arc::new(FakeBot {
        sessions: Mutex::new(vec![session(id, "g1", "c", "recording")]),
        ..Default::default()
    }));
    let client =
        Client::new(&state).member(&state, member(&state, "bob", PASSWORD.as_str(), false));
    for (method, path, body) in [
        (
            "PUT",
            "/api/providers/openai/key".into(),
            Some(json!({"key":test_secret()})),
        ),
        (
            "PUT",
            "/api/system/connection".into(),
            Some(json!({"sttUrl":"http://127.0.0.1:1"})),
        ),
        ("POST", "/api/system/bot/start".into(), None),
        ("POST", "/api/system/sidecar/start".into(), None),
        ("DELETE", format!("/api/meetings/{id}"), None),
        (
            "POST",
            format!("/api/meetings/{id}/merge"),
            Some(json!({"sourceIds":[999]})),
        ),
        ("POST", format!("/api/meetings/{id}/retry"), None),
        ("POST", "/api/guilds/g1/live/c/stop".into(), None),
    ] {
        let response = client.send(method, &path, body).await;
        assert_eq!(response.status, 403, "{method} {path}");
    }
    assert_eq!(
        client.get("/api/guilds/g1/live").await.json()["live"][0]["meetingId"],
        id
    );
    let path = "/api/guilds/g1/config";
    let before = client.get(path).await;
    assert_eq!(before.status, 200);
    let patch = json!({"summaryPrompt":"Write concise notes."});
    let denied = client.send("PATCH", path, Some(patch.clone())).await;
    assert_eq!(denied.status, 403);
    assert_eq!(denied.json(), json!({"error":"Admin access required."}));
    assert_eq!(
        client.get(path).await.json()["config"],
        before.json()["config"]
    );

    let admin = Client::changed_admin(&state);
    assert_eq!(admin.send("PATCH", path, Some(patch)).await.status, 200);
    let updated = client.get(path).await;
    assert_eq!(updated.status, 200);
    assert_eq!(
        updated.json()["config"]["summaryPrompt"],
        "Write concise notes."
    );
}

#[tokio::test]
async fn d3_admin_user_passes_the_admin_gated_routes_rejected_downstream_not_by_require_admin() {
    let client = Client::changed_admin(&state().await);
    assert_eq!(
        client
            .send(
                "PUT",
                "/api/providers/nope/key",
                Some(json!({"key":test_secret()}))
            )
            .await
            .status,
        400
    );
    assert_eq!(
        client
            .send("POST", "/api/system/bot/start", None)
            .await
            .status,
        400
    );
}

#[tokio::test]
async fn get_api_meetings_id_export_returns_full_json_with_all_utterances() {
    let state = state().await;
    let id = meeting(&state, "g1", "c", "planning");
    state
        .store
        .add_attendee(id, Some("u1"), Some("Alice"))
        .unwrap();
    let utterances: Vec<_> = (0..40)
        .map(|i| utterance(&format!("line {i}"), i * 1000))
        .collect();
    state
        .store
        .replace_utterances(id, &utterances, true)
        .unwrap();
    state
        .store
        .save_summary(
            id,
            &json!({"tldr":"did stuff","actionItems":[]}),
            &json!([]),
            Some("fake:m"),
            None,
            None,
        )
        .unwrap();
    let res = Client::changed_admin(&state)
        .get(&format!("/api/meetings/{id}/export"))
        .await;
    assert_eq!(res.status, 200);
    assert_eq!(
        res.headers[header::CONTENT_DISPOSITION],
        format!("attachment; filename=\"meeting-{id}-2026-01-02.json\"")
    );
    let body = res.json();
    assert_eq!(body["utterances"].as_array().unwrap().len(), 40);
    assert_eq!(body["attendees"][0], "Alice");
    assert_eq!(body["summary"]["notes"]["tldr"], "did stuff");
}

#[tokio::test]
async fn get_api_meetings_id_export_format_md_returns_a_markdown_download() {
    let state = state().await;
    let id = meeting(&state, "g1", "c", "planning");
    state
        .store
        .replace_utterances(id, &[utterance("hello world", 65_000)], true)
        .unwrap();
    state
        .store
        .save_summary(
            id,
            &json!({"tldr":"summary here","actionItems":[]}),
            &json!([]),
            Some("fake:m"),
            None,
            None,
        )
        .unwrap();
    let res = Client::changed_admin(&state)
        .get(&format!("/api/meetings/{id}/export?format=md"))
        .await;
    assert_eq!(res.status, 200);
    assert_eq!(
        res.headers[header::CONTENT_TYPE],
        "text/markdown; charset=utf-8"
    );
    assert!(res.text.starts_with("# planning"));
    assert!(res.text.contains("[01:05] Alice:** hello world"));
}

#[tokio::test]
async fn get_api_meetings_id_export_404s_for_a_missing_meeting() {
    let client = Client::changed_admin(&state().await);
    assert_eq!(client.get("/api/meetings/9999/export").await.status, 404);
}

fn session(id: i64, guild: &str, channel: &str, phase: &str) -> LiveMeeting {
    LiveMeeting {
        meeting_id: id,
        guild_id: guild.into(),
        channel_id: channel.into(),
        channel_name: "standup".into(),
        started_at: DATE.into(),
        stopped_at: (phase == "processing").then(|| DATE.into()),
        phase: phase.into(),
    }
}

#[tokio::test]
async fn get_guilds_g_live_returns_the_bot_live_sessions_scoped_by_guild() {
    let mut state = state().await;
    let id = meeting(&state, "g1", "c1", "standup");
    state
        .store
        .add_attendee(id, Some("u1"), Some("Alice"))
        .unwrap();
    state.bot = Some(Arc::new(FakeBot {
        sessions: Mutex::new(vec![
            session(id, "g1", "c1", "recording"),
            session(99, "g2", "cz", "recording"),
        ]),
        ..Default::default()
    }));
    let live = Client::changed_admin(&state)
        .get("/api/guilds/g1/live")
        .await
        .json()["live"]
        .clone();
    assert_eq!(live.as_array().unwrap().len(), 1);
    assert_eq!(live[0]["channelName"], "standup");
    assert_eq!(
        live[0]["attendees"],
        json!([{"id":"u1","displayName":"Alice"}])
    );
}

#[tokio::test]
async fn post_guilds_g_live_channel_id_stop_stops_a_recording() {
    let mut state = state().await;
    state.bot = Some(Arc::new(FakeBot {
        sessions: Mutex::new(vec![session(1, "g1", "c1", "recording")]),
        ..Default::default()
    }));
    let client = Client::changed_admin(&state);
    let path = "/api/guilds/g1/live/c1/stop";
    assert_eq!(client.send("POST", path, None).await.status, 200);
    assert_eq!(
        client.get("/api/guilds/g1/live").await.json(),
        json!({"live":[]})
    );
    let missing = client.send("POST", path, None).await;
    assert_eq!(missing.status, 404);
    assert_eq!(
        missing.json(),
        json!({"ok":false,"error":"No active recording in that channel."})
    );
}

#[tokio::test]
async fn live_endpoints_degrade_gracefully_with_no_bot_attached() {
    let client = Client::changed_admin(&state().await);
    assert_eq!(
        client.get("/api/guilds/g1/live").await.json(),
        json!({"live":[]})
    );
    assert_eq!(
        client
            .send("POST", "/api/guilds/g1/live/c1/stop", None)
            .await
            .status,
        400
    );
}

#[tokio::test]
async fn phase_passes_through_processing_entries_skip_the_live_roster_override() {
    let mut state = state().await;
    let rec = meeting(&state, "g1", "c1", "standup");
    let proc = meeting(&state, "g1", "c2", "retro");
    state
        .store
        .add_attendee(rec, Some("u1"), Some("Alice"))
        .unwrap();
    state
        .store
        .add_attendee(proc, Some("u2"), Some("Bob"))
        .unwrap();
    state.bot = Some(Arc::new(FakeBot {
        sessions: Mutex::new(vec![
            session(rec, "g1", "c1", "recording"),
            session(proc, "g1", "c2", "processing"),
        ]),
        members: vec![
            VoiceMember {
                id: "z".into(),
                display_name: "Zoe".into(),
                bot: false,
            },
            VoiceMember {
                id: "b".into(),
                display_name: "Bot".into(),
                bot: true,
            },
        ],
        ..Default::default()
    }));
    let response = Client::changed_admin(&state)
        .get("/api/guilds/g1/live")
        .await
        .json();
    let live = response["live"].as_array().unwrap();
    assert_eq!(live.len(), 2);
    let recording = live.iter().find(|s| s["phase"] == "recording").unwrap();
    let processing = live.iter().find(|s| s["phase"] == "processing").unwrap();
    assert_eq!(
        recording["attendees"],
        json!([{"id":"z","displayName":"Zoe"}])
    );
    assert_eq!(
        processing["attendees"],
        json!([{"id":"u2","displayName":"Bob"}])
    );
    assert_eq!(processing["stoppedAt"], DATE);
}

#[tokio::test]
async fn post_api_meetings_id_retry_re_summarizes_and_returns_done() {
    let state = state().await;
    let id = meeting(&state, "g1", "c", "gen");
    state
        .store
        .replace_utterances(id, &[utterance("ship on friday", 0)], true)
        .unwrap();
    state.store.set_transcription_complete(id, None).unwrap();
    state
        .store
        .set_meeting_status(id, "summary_failed", None)
        .unwrap();
    provider(&state, "g1", "fake");
    let client = Client::changed_admin(&state);
    let path = format!("/api/meetings/{id}");
    let bundle = client.get(&path).await.json();
    assert_eq!(bundle["retry"]["eligible"], true);
    assert_eq!(bundle["retry"]["action"], "resummarize");
    let res = client.send("POST", &format!("{path}/retry"), None).await;
    assert_eq!(res.status, 200);
    let body = res.json();
    assert_eq!(body["ok"], true);
    assert_eq!(body["status"], "done");
    assert_eq!(body["meeting"]["status"], "done");
}

#[tokio::test]
async fn get_api_commands_returns_the_command_catalog() {
    let client = Client::changed_admin(&state().await);
    let response = client.get("/api/commands").await.json();
    let commands = response["commands"].as_array().unwrap();
    for name in ["join", "leave", "summary", "setup"] {
        assert!(commands.iter().any(|c| c["name"] == name));
    }
    assert_eq!(
        commands.iter().find(|c| c["name"] == "setup").unwrap()["admin"],
        true
    );
}

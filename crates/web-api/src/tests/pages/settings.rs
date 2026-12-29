use super::*;
use store::config::get_guild_config;

const HX: (&str, &str) = ("hx-request", "true");

async fn submit(client: &Client, section: &str, body: &str) -> TestResponse {
    client
        .raw(
            "POST",
            &format!("/settings/{section}"),
            Some(body),
            &[FORM, HX],
        )
        .await
}

#[tokio::test]
async fn settings_require_admin_for_page_and_all_actions() {
    let state = dashboard().await;
    let signed_out = Client::new(&state).get("/settings").await;
    assert_eq!(signed_out.status, 303);
    assert_eq!(
        signed_out.headers[header::LOCATION],
        "/login?next=%2Fsettings"
    );

    let id = member(&state, "viewer", &PASSWORD, false);
    let viewer = Client::new(&state).member(&state, id);
    let page = viewer.get("/settings").await;
    assert_eq!(page.status, 403);
    assert!(page.text.contains("Administrator access required"));
    assert!(page.text.contains("Ask a server admin for access."));
    assert!(!page.text.contains("Edit credentials"));
    assert!(!viewer.get("/").await.text.contains("href=\"/settings\""));
    assert_eq!(viewer.get("/settings/models/gemini").await.status, 403);
    for section in ["transcription", "notes"] {
        let path = format!("/settings/{section}/downloads");
        assert_eq!(viewer.raw("GET", &path, None, &[HX]).await.status, 403);
        assert_eq!(viewer.form(&path, "guild=g1&action=pull").await.status, 403);
    }
    for path in [
        "connection",
        "notes",
        "transcription",
        "keys",
        "delivery",
        "recording",
        "bot",
        "sidecar",
        "updates",
        "commands",
    ] {
        assert_eq!(
            submit(&viewer, path, "action=start").await.status,
            403,
            "{path}"
        );
    }
}

#[tokio::test]
async fn settings_manages_custom_commands_and_redeploys_them() {
    let mut state = dashboard().await;
    let bot = Arc::new(FakeBot::default());
    state.bot = Some(bot.clone());
    let admin = Client::changed_admin(&state);
    let create = "guild=g1&action=create&name=Standup-Digest&description=Summarize+the+standup&kind=prompt&prompt=List+blockers&webhookUrl=&context=meeting&inputDescription=Focus&privateReply=on";

    let added = submit(&admin, "commands", create).await;
    assert_eq!(added.status, 200);
    assert!(added.text.contains("Command added."));
    assert!(added.text.contains("/standup-digest"));
    let saved = state.store.list_custom_commands("g1").unwrap();
    assert_eq!(saved.len(), 1);
    let command = &saved[0];
    assert_eq!(command.spec.prompt.as_deref(), Some("List blockers"));
    assert_eq!(command.spec.input_description.as_deref(), Some("Focus"));
    assert!(command.spec.private_reply && !command.spec.admin_only);
    assert_eq!(*bot.deployed.lock().unwrap(), ["g1"]);

    let duplicate = submit(&admin, "commands", create).await;
    assert_eq!(duplicate.status, 400);
    assert!(duplicate.text.contains("already exists"));
    for body in [
        "guild=g1&action=create&name=join&description=x&kind=prompt&prompt=x&context=none",
        "guild=g1&action=create&name=hook&description=x&kind=webhook&webhookUrl=http%3A%2F%2Fexample.com&context=none",
        "guild=g2&action=create&name=other&description=x&kind=prompt&prompt=x&context=none",
    ] {
        assert_eq!(submit(&admin, "commands", body).await.status, 400, "{body}");
    }

    let id = command.id;
    let updated = submit(
        &admin,
        "commands",
        &format!("guild=g1&action=update&id={id}&name=standup-digest&description=New+text&kind=webhook&prompt=ignored&webhookUrl=https%3A%2F%2Fagent.example.com%2Fhook&context=action_items&adminOnly=on"),
    )
    .await;
    assert_eq!(updated.status, 200);
    let command = state.store.get_custom_command("g1", id).unwrap().unwrap();
    assert_eq!(command.spec.description, "New text");
    assert_eq!(command.spec.prompt, None);
    assert!(command.spec.admin_only);

    let deleted = submit(
        &admin,
        "commands",
        &format!("guild=g1&action=delete&id={id}"),
    )
    .await;
    assert_eq!(deleted.status, 200);
    assert!(state.store.list_custom_commands("g1").unwrap().is_empty());
    assert_eq!(bot.deployed.lock().unwrap().len(), 3);
    assert_eq!(
        submit(
            &admin,
            "commands",
            &format!("guild=g1&action=delete&id={id}")
        )
        .await
        .status,
        404
    );
}

#[tokio::test]
async fn settings_reopens_the_submitted_command_editor_with_unsaved_fields() {
    let state = dashboard().await;
    let admin = Client::changed_admin(&state);
    let saved = submit(
        &admin,
        "commands",
        "guild=g1&action=create&name=standup&description=Stored+description&kind=prompt&prompt=Stored+prompt&context=none",
    )
    .await;
    assert_eq!(saved.status, 200);
    let command = state.store.list_custom_commands("g1").unwrap().remove(0);

    let duplicate = submit(
        &admin,
        "commands",
        "guild=g1&action=create&name=standup&description=Unsaved+description&kind=prompt&prompt=Unsaved%0Aprompt&context=meeting&privateReply=on",
    )
    .await;
    assert_eq!(duplicate.status, 400);
    assert!(duplicate.text.contains("already exists"));
    let (before, new_form) = duplicate.text.split_once("id=\"command-new\"").unwrap();
    assert!(before.rsplit_once("<details").unwrap().1.contains(" open>"));
    assert!(new_form.contains("value=\"Unsaved description\""));
    assert!(new_form.contains("Unsaved\nprompt</textarea>"));
    assert!(new_form.contains("name=\"privateReply\" class=\"mt-0.5 size-4 shrink-0\" checked"));

    let id = command.id;
    let invalid = admin
        .form(
            "/settings/commands",
            &format!("guild=g1&action=update&id={id}&name=standup&description=Edited+description&kind=webhook&webhookUrl=http%3A%2F%2Fexample.com%2Fhook&context=action_items"),
        )
        .await;
    assert_eq!(invalid.status, 400);
    assert!(invalid.text.contains("Use an https:// URL."));
    let editor = format!("id=\"command-{id}\"");
    let (before, edit_form) = invalid.text.split_once(&editor).unwrap();
    assert!(before.rsplit_once("<details").unwrap().1.contains(" open>"));
    assert!(edit_form.contains("value=\"Edited description\""));
    assert!(edit_form.contains("value=\"http://example.com/hook\""));
    assert!(edit_form.contains("value=\"webhook\" selected"));
    assert!(edit_form.contains("value=\"action_items\" selected"));
    assert_eq!(
        state.store.get_custom_command("g1", id).unwrap(),
        Some(command)
    );
}

#[tokio::test]
async fn settings_reopens_the_saved_command_when_discord_rejects_deployment() {
    let mut state = dashboard().await;
    state.bot = Some(Arc::new(FailingBot {
        request_error: true,
    }));
    let admin = Client::changed_admin(&state);
    let failed = submit(
        &admin,
        "commands",
        "guild=g1&action=create&name=standup&description=List+blockers&kind=prompt&prompt=Focus+on+new+blockers&context=meeting",
    )
    .await;
    assert_eq!(failed.status, 502);
    assert!(
        failed
            .text
            .contains("Saved, but Discord did not take the new command list.")
    );
    let saved = state.store.list_custom_commands("g1").unwrap();
    assert_eq!(saved.len(), 1);
    let editor = format!("id=\"command-{}\"", saved[0].id);
    let (before, form) = failed.text.split_once(&editor).unwrap();
    assert!(before.rsplit_once("<details").unwrap().1.contains(" open>"));
    assert!(form.contains("name=\"action\" value=\"update\""));
    assert!(form.contains("Focus on new blockers</textarea>"));
}

#[tokio::test]
async fn settings_explains_when_the_primary_notes_provider_is_not_configured() {
    let state = dashboard().await;
    let admin = Client::changed_admin(&state);
    let notes = admin.get("/settings?section=notes").await;
    assert!(notes.text.contains("Gemini is not configured."));
    assert!(notes.text.contains(">API keys</a>"));
    let fallback = notes.text.split_once("id=\"fallback-provider\"").unwrap().1;
    assert!(
        fallback
            .split_once("</select>")
            .unwrap()
            .0
            .split_once("value=\"openai\"")
            .unwrap()
            .1
            .split_once('>')
            .unwrap()
            .0
            .contains("disabled hidden")
    );
    let invalid = submit(&admin, "notes", "guild=g1&fallbackProvider=openai").await;
    assert_eq!(invalid.status, 400);
    assert!(invalid.text.contains("Cannot use openai as fallback"));

    let commands = admin.get("/settings?section=commands").await;
    assert!(commands.text.contains("Gemini is not configured."));
    assert!(commands.text.contains("disabled>Build with AI</button>"));
    provider(&state, "g1", "ollama");
    let commands = admin.get("/settings?section=commands").await;
    assert!(!commands.text.contains("is not configured."));
    assert!(
        commands
            .text
            .contains("class=\"btn btn-primary\">Build with AI</button>")
    );
}

#[tokio::test]
async fn settings_builds_a_command_from_a_description_without_saving_it() {
    let mut state = dashboard().await;
    let bot = Arc::new(FakeBot::default());
    state.bot = Some(bot.clone());
    // A local stand-in for Ollama's chat API; the first answer is usable, the second is not.
    let answers = Arc::new(Mutex::new(vec![
        "Sure! Here you go: I hope this helps.".to_owned(),
        "```json\n{\"name\":\"blockers\",\"description\":\"List blockers from the last standup\",\"context\":\"meeting\",\"inputDescription\":null,\"adminOnly\":false,\"privateReply\":true,\"instructions\":\"List each blocker and its owner.\"}\n```".to_owned(),
    ]));
    let app = axum::Router::new().route(
        "/api/chat",
        axum::routing::post({
            let answers = answers.clone();
            move || async move {
                let content = answers.lock().unwrap().pop().unwrap();
                axum::Json(json!({"message": {"content": content}}))
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await });
    state.env.write().unwrap().summarizers.ollama_url = format!("http://{address}");
    provider(&state, "g1", "ollama");
    let admin = Client::changed_admin(&state);
    let request =
        "guild=g1&action=draft&request=%2Fblockers+lists+blockers+from+standup%2C+only+for+me";

    let preview = submit(&admin, "commands", request).await;
    assert_eq!(preview.status, 200);
    assert!(preview.text.contains("Preview: not in Discord yet"));
    assert!(preview.text.contains("Add /blockers to Discord"));
    assert!(preview.text.contains("name=\"name\" value=\"blockers\""));
    assert!(preview.text.contains("name=\"context\" value=\"meeting\""));
    assert!(preview.text.contains("name=\"privateReply\" value=\"on\""));
    assert!(preview.text.contains("List each blocker and its owner."));
    assert!(state.store.list_custom_commands("g1").unwrap().is_empty());
    assert!(bot.deployed.lock().unwrap().is_empty());

    let unusable = submit(&admin, "commands", request).await;
    assert_eq!(unusable.status, 502);
    assert!(unusable.text.contains("not a usable command"));
    assert!(
        unusable
            .text
            .contains("/blockers lists blockers from standup, only for me</textarea>")
    );

    let empty = submit(&admin, "commands", "guild=g1&action=draft&request=+").await;
    assert_eq!(empty.status, 400);
}

#[tokio::test]
async fn settings_stores_the_webhook_signing_secret_without_showing_it() {
    let state = dashboard().await;
    let admin = Client::changed_admin(&state);
    let short = submit(&admin, "commands", "guild=g1&action=secret&key=short").await;
    assert_eq!(short.status, 400);

    let secret = test_secret();
    let saved = submit(
        &admin,
        "commands",
        &format!("guild=g1&action=secret&key={secret}"),
    )
    .await;
    assert_eq!(saved.status, 200);
    assert!(saved.text.contains("Signing secret saved."));
    assert!(!saved.text.contains(&secret));
    let page = admin.get("/settings?section=commands").await;
    assert!(page.text.contains(">Set</span>"));
    assert!(!page.text.contains(&secret));
    let line = format!("COMMAND_WEBHOOK_SECRET={secret}");
    assert!(
        fs::read_to_string(&state.env_file)
            .unwrap()
            .lines()
            .any(|entry| entry == line)
    );

    let removed = submit(&admin, "commands", "guild=g1&action=remove-secret").await;
    assert_eq!(removed.status, 200);
    assert!(removed.text.contains("Not set"));
    assert!(
        state
            .env
            .read()
            .unwrap()
            .settings
            .command_webhook_secret()
            .is_empty()
    );
}

/// Serves GitHub's latest-release answer: `/latest` has a release, `/none` has none yet.
async fn release_feed() -> String {
    let app = axum::Router::new()
        .route(
            "/latest",
            axum::routing::get(|| async { axum::Json(json!({"tag_name": "v99.0.0"})) }),
        )
        .route(
            "/none",
            axum::routing::get(|| async { axum::http::StatusCode::NOT_FOUND }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await });
    format!("http://{address}")
}

#[tokio::test]
async fn settings_saves_update_schedule_and_shows_a_newer_release_to_admins() {
    use crate::updates::{Frequency, Updates};
    let mut state = dashboard().await;
    let feed = release_feed().await;
    state.updates = Arc::new(Updates::with_source(
        Frequency::Daily,
        format!("{feed}/latest"),
    ));
    let admin = Client::changed_admin(&state);
    let id = member(&state, "viewer", &PASSWORD, false);
    let viewer = Client::new(&state).member(&state, id);

    let saved = submit(&admin, "updates", "frequency=monthly").await;
    assert_eq!(saved.status, 200);
    assert!(saved.text.contains("value=\"monthly\" selected"));
    assert_eq!(state.updates.frequency(), Frequency::Monthly);
    assert!(
        fs::read_to_string(&state.env_file)
            .unwrap()
            .lines()
            .any(|line| line == "UPDATE_CHECK=monthly")
    );
    assert_eq!(
        submit(&admin, "updates", "frequency=hourly").await.status,
        400
    );

    assert!(!admin.get("/").await.text.contains("Update available"));
    let checked = submit(&admin, "updates", "action=check").await;
    assert_eq!(checked.status, 200);
    assert!(checked.text.contains("Parley 99.0.0 is available"));
    assert!(
        checked
            .text
            .contains("https://github.com/SakethKanchi/parley/releases/tag/v99.0.0")
    );
    assert!(admin.get("/").await.text.contains("Update available"));
    assert!(!viewer.get("/").await.text.contains("Update available"));
}

#[tokio::test]
async fn settings_reports_when_no_release_exists_or_github_is_unreachable() {
    use crate::updates::{Frequency, Updates};
    let mut state = dashboard().await;
    let feed = release_feed().await;
    state.updates = Arc::new(Updates::with_source(
        Frequency::Daily,
        format!("{feed}/none"),
    ));
    let admin = Client::changed_admin(&state);
    let none = submit(&admin, "updates", "action=check").await;
    assert_eq!(none.status, 200);
    assert!(none.text.contains("no release published yet"));
    assert!(!admin.get("/").await.text.contains("Update available"));

    let mut state = dashboard().await;
    let closed = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    state.updates = Arc::new(Updates::with_source(
        Frequency::Daily,
        format!("http://{closed}/latest"),
    ));
    let admin = Client::changed_admin(&state);
    let failed = submit(&admin, "updates", "action=check").await;
    assert_eq!(failed.status, 502);
    assert!(failed.text.contains("Could not reach GitHub"));
}

#[tokio::test]
async fn settings_saves_connection_and_provider_keys_without_echoing_them() {
    let mut state = dashboard().await;
    state.bot = Some(Arc::new(FakeBot::default()));
    let sidecar = Arc::new(FakeSidecar::default());
    state.sidecar = Some(sidecar.clone());
    let admin = Client::changed_admin(&state);
    let token = test_secret();
    let key = test_secret();
    let connection = submit(
        &admin,
        "connection",
        &format!("discordToken={token}&discordClientId=12345&sttUrl=http%3A%2F%2F127.0.0.1%3A8010"),
    )
    .await;
    assert_eq!(connection.status, 200);
    assert!(!connection.text.contains(&token));
    assert!(connection.text.contains("Connection settings saved."));
    assert_eq!(*sidecar.0.lock().unwrap(), ["set_url"]);

    let saved = submit(
        &admin,
        "keys",
        &format!("provider=openai&action=save&key={key}"),
    )
    .await;
    assert_eq!(saved.status, 200);
    assert!(saved.text.contains("Key set"));
    assert!(!saved.text.contains(&key));
    let disk = fs::read_to_string(&state.env_file).unwrap();
    for (name, value) in [
        ("DISCORD_TOKEN", token.as_str()),
        ("DISCORD_CLIENT_ID", "12345"),
        ("STT_URL", "http://127.0.0.1:8010"),
        ("OPENAI_API_KEY", key.as_str()),
    ] {
        assert!(
            disk.lines().any(
                |line| line.strip_prefix(name).and_then(|s| s.strip_prefix('=')) == Some(value)
            ),
            "{name} was not saved"
        );
    }

    let page = admin.get("/settings").await;
    assert_eq!(page.status, 200);
    assert!(page.text.contains("Parley#1"));
    assert!(page.text.contains("/setup"));
    assert!(!page.text.contains(&key));
    assert!(!page.text.contains(&token));
    let reset = submit(&admin, "connection", "clearClientId=on&resetSttUrl=on").await;
    assert_eq!(reset.status, 200);
    let disk = fs::read_to_string(&state.env_file).unwrap();
    assert!(disk.lines().any(|line| line == "DISCORD_CLIENT_ID="));
    assert!(disk.lines().any(|line| line == "STT_URL="));
    assert_eq!(*sidecar.0.lock().unwrap(), ["set_url", "set_url"]);

    let empty = submit(&admin, "keys", "provider=openai&action=save&key=").await;
    assert_eq!(empty.status, 400);
    assert!(empty.text.contains("Enter a new API key"));
    let removed = submit(&admin, "keys", "provider=openai&action=remove").await;
    assert_eq!(removed.status, 200);
    assert!(removed.text.contains("API key removed."));
    assert!(
        fs::read_to_string(&state.env_file)
            .unwrap()
            .lines()
            .any(|line| line == "OPENAI_API_KEY=")
    );
}

#[tokio::test]
async fn settings_saves_each_guild_section_and_keeps_other_servers_unchanged() {
    let state = dashboard().await;
    let admin = Client::changed_admin(&state);
    let key = test_secret();
    assert_eq!(
        submit(
            &admin,
            "keys",
            &format!("provider=openai&action=save&key={key}")
        )
        .await
        .status,
        200
    );

    let notes = submit(
        &admin,
        "notes",
        "guild=g1&provider=ollama&model=local-model&fallbackProvider=openai&fallbackModel=backup-model&summary_language=fr",
    )
    .await;
    assert_eq!(notes.status, 200);
    assert!(notes.text.contains("Notes settings saved."));
    assert!(
        notes
            .text
            .contains("tabindex=\"-1\" hx-on:load=\"this.focus()\">Notes settings saved.")
    );
    assert!(!notes.text.contains("id=\"recording\""));
    assert_eq!(
        submit(
            &admin,
            "notes",
            "guild=g1&action=prompt&summaryPrompt=Keep+it+brief"
        )
        .await
        .status,
        200
    );

    let local = submit(
        &admin,
        "transcription",
        "guild=g1&sttProvider=sidecar&language=de",
    )
    .await;
    assert_eq!(local.status, 200);
    assert_eq!(
        submit(
            &admin,
            "transcription",
            "guild=g1&sttProvider=openai&sttModel=gpt-4o-transcribe"
        )
        .await
        .status,
        200
    );
    assert_eq!(
        submit(
            &admin,
            "delivery",
            "guild=g1&notesChannelId=123&useThread=on"
        )
        .await
        .status,
        200
    );
    let response = admin.form("/settings/recording", "guild=g1").await;
    assert_eq!(response.status, 303);
    assert_eq!(
        response.headers[header::LOCATION],
        "/settings?section=recording&saved=recording"
    );

    let config = get_guild_config(&state.store, "g1").unwrap();
    assert_eq!(config.summarizer_provider.as_deref(), Some("ollama"));
    assert_eq!(config.summarizer_model.as_deref(), Some("local-model"));
    assert_eq!(
        config.summarizer_fallback_provider.as_deref(),
        Some("openai")
    );
    assert_eq!(
        config.summarizer_fallback_model.as_deref(),
        Some("backup-model")
    );
    assert_eq!(config.summary_language.as_deref(), Some("fr"));
    assert_eq!(config.summary_prompt.as_deref(), Some("Keep it brief"));
    assert_eq!(config.stt_provider.as_deref(), Some("openai"));
    assert_eq!(config.stt_model.as_deref(), Some("gpt-4o-transcribe"));
    assert_eq!(config.whisper_model.as_deref(), Some("small"));
    assert_eq!(config.language.as_deref(), Some("de"));
    assert_eq!(config.notes_channel_id.as_deref(), Some("123"));
    assert_eq!(config.use_thread, Some(true));
    assert_eq!(config.auto_join, Some(false));
    let other = get_guild_config(&state.store, "g2").unwrap();
    assert_eq!(other.summarizer_provider.as_deref(), Some("gemini"));
    assert_eq!(other.auto_join, Some(true));

    assert_eq!(submit(&admin, "recording", "guild=g2").await.status, 400);
    let prompt = admin.get("/settings?section=notes").await;
    let (before, _) = prompt.text.split_once("value=\"restore\"").unwrap();
    let disclosure = before.rsplit_once("<details").unwrap().1;
    assert!(disclosure.contains("Replace the saved custom prompt with Parley’s default?"));
    assert!(!disclosure.split_once('>').unwrap().0.ends_with(" open"));
    assert_eq!(
        submit(&admin, "notes", "guild=g1&action=restore")
            .await
            .status,
        200
    );
    assert_eq!(
        submit(&admin, "delivery", "guild=g1&notesChannelId=")
            .await
            .status,
        200
    );
    let reset = get_guild_config(&state.store, "g1").unwrap();
    assert!(reset.summary_prompt.is_none());
    assert!(reset.notes_channel_id.is_none());
    assert_eq!(reset.use_thread, Some(false));
}

#[tokio::test]
async fn settings_preserves_a_configured_channel_when_the_bot_cannot_list_it() {
    let state = dashboard().await;
    set_guild_config(
        &state.store,
        "g1",
        json!({"notesChannelId":"123"}).as_object().unwrap(),
    )
    .unwrap();
    let admin = Client::changed_admin(&state);
    let page = admin.get("/settings?section=delivery").await;
    assert!(page.text.contains("Current channel (not listed)"));
    assert!(page.text.contains("No text channels are listed."));
    assert!(page.text.contains(">Open Connection</a>"));
    assert!(
        page.text
            .contains("value=\"123\" selected>Current channel (not listed)")
    );
}

#[tokio::test]
async fn recording_saves_skipped_channels_and_keeps_ones_the_bot_cannot_list() {
    let mut state = dashboard().await;
    state.bot = Some(Arc::new(FakeBot::default()));
    set_guild_config(
        &state.store,
        "g1",
        json!({"autoJoinExcludedChannels":["99"]})
            .as_object()
            .unwrap(),
    )
    .unwrap();
    let admin = Client::changed_admin(&state);
    let page = admin.get("/settings?section=recording").await.text;
    let checked = |id: &str| {
        let input = page.split_once(&format!("name=\"skip-{id}\"")).unwrap().1;
        input.split_once('>').unwrap().0.ends_with(" checked")
    };
    assert!(checked("99"));
    assert!(!checked("20"));
    assert!(page.contains("Channel 99 (not listed)"));

    let skipped = || {
        get_guild_config(&state.store, "g1")
            .unwrap()
            .auto_join_excluded_channels
    };
    let body = "guild=g1&autoJoin=on&skip-99=on&skip-20=on";
    assert_eq!(submit(&admin, "recording", body).await.status, 200);
    assert_eq!(skipped(), ["20", "99"]);
    let bad = submit(&admin, "recording", "guild=g1&skip-general=on").await;
    assert_eq!(bad.status, 400);
    assert_eq!(skipped(), ["20", "99"]);
    assert_eq!(submit(&admin, "recording", "guild=g1").await.status, 200);
    assert!(skipped().is_empty());
}

#[tokio::test]
async fn settings_reports_shared_validation_errors_inline() {
    let mut state = dashboard().await;
    state.bot = Some(Arc::new(FakeBot::default()));
    let admin = Client::changed_admin(&state);
    for (section, body, error) in [
        (
            "connection",
            "sttUrl=invalid",
            "STT URL is not a valid URL.",
        ),
        (
            "notes",
            "guild=g1&action=prompt&summaryPrompt=+",
            "Summary prompt must be non-empty",
        ),
        (
            "notes",
            "guild=g1&summary_language=xx",
            "Invalid summary language.",
        ),
        (
            "transcription/downloads",
            "guild=g1&action=use&model=unknown",
            "Choose a model from the list.",
        ),
        (
            "keys",
            "provider=ollama&action=save&key=test",
            "has no editable API key.",
        ),
    ] {
        let response = submit(&admin, section, body).await;
        assert_eq!(response.status, 400, "{section}");
        assert!(
            response.text.contains("role=\"alert\"")
                && response
                    .text
                    .contains("tabindex=\"-1\" hx-on:load=\"this.focus()\"")
                && response.text.contains(error),
            "{section}"
        );
    }
    let response = admin
        .form("/settings/transcription", "guild=g1&language=xx")
        .await;
    assert_eq!(response.status, 400);
    assert!(
        response.text.contains("<title>Settings") && response.text.contains("Invalid language.")
    );
}

#[tokio::test]
async fn settings_supports_keyless_provider_selection_and_default_models() {
    let state = dashboard().await;
    let admin = Client::changed_admin(&state);
    let missing = submit(&admin, "notes", "guild=g1&provider=openai").await;
    assert_eq!(missing.status, 400);
    assert!(missing.text.contains("Add OpenAI API key"));
    let key = test_secret();
    let saved = submit(
        &admin,
        "notes",
        &format!("guild=g1&action=provider-key&provider=openai&key={key}"),
    )
    .await;
    assert_eq!(saved.status, 200);
    assert!(saved.text.contains("hx-swap-oob=\"true\"") && saved.text.contains("Key set"));
    assert!(!saved.text.contains(&key));
    let config = get_guild_config(&state.store, "g1").unwrap();
    assert_eq!(config.summarizer_provider.as_deref(), Some("openai"));
    assert_eq!(config.summarizer_model.as_deref(), Some("gpt-4o-mini"));
}

#[tokio::test]
async fn unavailable_settings_catalog_keeps_known_and_custom_models_usable() {
    let state = dashboard().await;
    let admin = Client::changed_admin(&state);
    let catalog = {
        let _cache = OLLAMA_CACHE_TEST.lock().await;
        admin.get("/settings/models/ollama?refresh=1").await
    };
    assert_eq!(catalog.status, 200);
    assert!(catalog.text.contains("Model list unavailable"));
    assert!(catalog.text.contains("llama3.1"));
    let response = submit(
        &admin,
        "notes",
        "guild=g1&provider=ollama&model=locally-installed",
    )
    .await;
    assert_eq!(response.status, 200);
    assert_eq!(
        get_guild_config(&state.store, "g1")
            .unwrap()
            .summarizer_model
            .as_deref(),
        Some("locally-installed")
    );
}

#[tokio::test]
async fn settings_manages_local_models_and_polls_until_downloaded() {
    use axum::{Json, Router, extract::State, http::StatusCode, routing::get};
    use std::sync::atomic::{AtomicU8, AtomicUsize};

    type Standin = (Arc<FakeSidecar>, Arc<AtomicU8>, Arc<AtomicUsize>);
    let mut state = dashboard().await;
    let sidecar = Arc::new(FakeSidecar::default());
    let download = Arc::new(AtomicU8::new(0));
    let list_calls = Arc::new(AtomicUsize::new(0));
    let app = Router::new()
        .route(
            "/models",
            get(
                |State((sidecar, download, list_calls)): State<Standin>| async move {
                    list_calls.fetch_add(1, Ordering::Relaxed);
                    if sidecar.status()["state"] != "running" {
                        return (StatusCode::SERVICE_UNAVAILABLE, Json(json!({})));
                    }
                    let status = download.load(Ordering::Relaxed);
                    (StatusCode::OK, Json(json!({"active":null,"models":[{
                        "id":"moonshine-tiny-en","downloaded":status == 2,
                        "download":{
                            "state":match status { 1 => "downloading", 3 => "failed", _ => "idle" },
                            "progress":(status == 1).then_some(0.5),
                            "error":(status == 3).then_some("Download interrupted.")
                        }
                    }]})))
                },
            ),
        )
        .route(
            "/models/moonshine-tiny-en",
            axum::routing::delete(
                |State((sidecar, download, _)): State<Standin>| async move {
                    if sidecar.status()["state"] != "running" {
                        return (StatusCode::SERVICE_UNAVAILABLE, Json(json!({})));
                    }
                    download.store(0, Ordering::Relaxed);
                    (StatusCode::OK, Json(json!({"ok":true})))
                },
            ),
        )
        .route(
            "/models/moonshine-tiny-en/download",
            axum::routing::post(
                |State((sidecar, download, _)): State<Standin>| async move {
                    if sidecar.status()["state"] != "running" {
                        return (StatusCode::SERVICE_UNAVAILABLE, Json(json!({})));
                    }
                    download.store(1, Ordering::Relaxed);
                    (StatusCode::ACCEPTED, Json(json!({"state":"downloading"})))
                },
            ),
        )
        .with_state((sidecar.clone(), download.clone(), list_calls.clone()));
    state.env.write().unwrap().settings.stt_url = serve_standin(app).await;
    state.sidecar = Some(sidecar.clone());
    set_guild_config(
        &state.store,
        "g1",
        json!({"sttProvider":"sidecar","language":"de"})
            .as_object()
            .unwrap(),
    )
    .unwrap();
    let admin = Client::changed_admin(&state);
    let path = "/settings/transcription/downloads";
    let before = admin.get("/settings?section=transcription").await;
    assert_eq!(before.status, 200);
    for label in [
        "Whisper Small",
        "Moonshine Tiny (English)",
        "NVIDIA Parakeet",
        "Many languages",
    ] {
        assert!(before.text.contains(label), "{label} missing");
    }
    assert!(before.text.contains("Downloads on first use"));
    assert!(
        before
            .text
            .contains("Start the local transcription service to see which models are on disk.")
    );
    assert!(
        before
            .text
            .contains("Use this model: Moonshine Tiny (English)")
    );
    assert!(!before.text.contains("Remove Moonshine Tiny (English)"));
    assert!(before.text.contains("Download Moonshine Tiny (English)"));
    assert!(!before.text.contains("Status unavailable"));
    assert!(!before.text.contains("hx-trigger=\"every 1s\""));
    assert_eq!(list_calls.load(Ordering::Relaxed), 0);
    let form = |action: &str| format!("guild=g1&action={action}&model=moonshine-tiny-en");
    let unavailable = admin
        .raw("POST", path, Some(&form("use")), &[FORM, HX])
        .await;
    assert_eq!(unavailable.status, 400);
    assert_eq!(
        get_guild_config(&state.store, "g1")
            .unwrap()
            .whisper_model
            .as_deref(),
        Some("small")
    );

    sidecar.stop().await.unwrap();
    let started = admin.form(path, &form("download")).await;
    assert_eq!(started.status, 303);
    let poll = admin.raw("GET", path, None, &[HX]).await;
    assert!(poll.text.contains("hx-trigger=\"every 1s\""));
    assert!(poll.text.contains("Downloading"));
    assert!(poll.text.contains("50%"));
    let before_progress = poll.text.split_once("<p>Downloading").unwrap().0;
    assert!(
        !before_progress
            .rsplit_once("<div")
            .unwrap()
            .1
            .contains("role=\"status\"")
    );
    assert_eq!(*sidecar.0.lock().unwrap(), ["start", "stop", "start"]);

    download.store(2, Ordering::Relaxed);
    let poll = admin.raw("GET", path, None, &[HX]).await;
    assert!(poll.text.contains("role=\"status\">Downloaded"));
    assert!(poll.text.contains("Remove Moonshine Tiny (English)"));
    assert!(poll.text.contains("Use this model"));
    assert!(!poll.text.contains("hx-trigger=\"every 1s\""));
    sidecar.stop().await.unwrap();
    let used = admin
        .raw("POST", path, Some(&form("use")), &[FORM, HX])
        .await;
    assert_eq!(used.status, 200);
    assert!(used.text.contains("does not support German"));
    assert!(used.text.contains("Selected"));
    let config = get_guild_config(&state.store, "g1").unwrap();
    assert_eq!(config.whisper_model.as_deref(), Some("moonshine-tiny-en"));
    assert_eq!(config.language.as_deref(), Some("de"));
    assert_eq!(config.stt_provider.as_deref(), Some("sidecar"));
    assert_eq!(
        get_guild_config(&state.store, "g2")
            .unwrap()
            .whisper_model
            .as_deref(),
        Some("small")
    );

    sidecar.stop().await.unwrap();
    let removed = admin
        .raw("POST", path, Some(&form("remove")), &[FORM, HX])
        .await;
    assert_eq!(removed.status, 200);
    assert_eq!(download.load(Ordering::Relaxed), 0);
    assert!(removed.text.contains("Downloads on first use"));
    assert!(!removed.text.contains("Use this model"));

    download.store(3, Ordering::Relaxed);
    let failed = admin.raw("GET", path, None, &[HX]).await;
    assert!(
        failed
            .text
            .contains("role=\"status\">Failed: Download interrupted.")
    );
    assert!(!failed.text.contains("hx-trigger=\"every 1s\""));
}

async fn serve_standin(app: axum::Router) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    format!("http://{address}")
}

#[tokio::test]
async fn settings_explains_unreachable_unmanaged_sidecar() {
    let state = dashboard().await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    state.env.write().unwrap().settings.stt_url =
        format!("http://{}", listener.local_addr().unwrap());
    drop(listener);
    let admin = Client::changed_admin(&state);
    let failed = submit(
        &admin,
        "transcription/downloads",
        "guild=g1&action=download&model=small",
    )
    .await;
    assert_eq!(failed.status, 502);
    assert!(failed.text.contains("managed outside this dashboard"));
}

#[tokio::test]
async fn settings_pulls_ollama_models_and_refreshes_the_catalog() {
    use axum::{
        Json, Router,
        body::Bytes,
        routing::{get, post},
    };
    use std::{convert::Infallible, sync::atomic::AtomicBool, time::Duration};
    use tokio::sync::Notify;

    let state = dashboard().await;
    let complete = Arc::new(Notify::new());
    let installed = Arc::new(AtomicBool::new(false));
    let app = Router::new()
        .route(
            "/api/pull",
            post({
                let complete = complete.clone();
                let installed = installed.clone();
                move |Json(body): Json<Value>| {
                    let (complete, installed) = (complete.clone(), installed.clone());
                    async move {
                        let headers = [("content-type", "application/x-ndjson")];
                        if body["model"] == "missing-model" {
                            return (headers, Body::from("{\"error\":\"model not found\"}\n"));
                        }
                        assert_eq!(body, json!({"model":"test-model:new","stream":true}));
                        let events = futures_util::stream::unfold(0, move |index| {
                            let (complete, installed) = (complete.clone(), installed.clone());
                            async move {
                                let body = match index {
                                    // Split a record across chunks and include multiple records in one chunk.
                                    0 => "{\"status\":\"pulling manifest\"}\n{\"status\":\"pull",
                                    1 => "ing model\",\"total\":10,\"completed\":3}\n",
                                    2 => {
                                        complete.notified().await;
                                        installed.store(true, Ordering::Relaxed);
                                        "{\"status\":\"success\"}\n"
                                    }
                                    _ => return None,
                                };
                                Some((
                                    Ok::<_, Infallible>(Bytes::from_static(body.as_bytes())),
                                    index + 1,
                                ))
                            }
                        });
                        (headers, Body::from_stream(events))
                    }
                }
            }),
        )
        .route(
            "/api/tags",
            get({
                let installed = installed.clone();
                move || {
                    let installed = installed.clone();
                    async move {
                        let mut models = vec![json!({"name":"already-local:latest"})];
                        if installed.load(Ordering::Relaxed) {
                            models.push(json!({"name":"test-model:new"}));
                        }
                        Json(json!({"models":models}))
                    }
                }
            }),
        );
    state.env.write().unwrap().summarizers.ollama_url = serve_standin(app).await;
    let admin = Client::changed_admin(&state);
    let path = "notes/downloads";
    let pull = "guild=g1&action=pull&model=test-model%3Anew";
    assert_eq!(submit(&admin, path, pull).await.status, 400);
    assert!(
        !admin
            .get("/settings?section=notes")
            .await
            .text
            .contains("Pull a model")
    );
    set_guild_config(
        &state.store,
        "g1",
        json!({"summarizerProvider":"ollama"}).as_object().unwrap(),
    )
    .unwrap();
    let initial = admin.get("/settings?section=notes").await;
    assert!(initial.text.contains("Pull a model"));
    assert!(!initial.text.contains("hx-trigger=\"every 1s\""));
    for model in ["with+spaces", "has%0Acontrol", &"a".repeat(201)] {
        let invalid = submit(&admin, path, &format!("guild=g1&action=pull&model={model}")).await;
        assert_eq!(invalid.status, 400);
        assert!(
            invalid
                .text
                .contains("without spaces or control characters")
        );
    }
    let ollama_cache = OLLAMA_CACHE_TEST.lock().await;
    let catalog = admin.get("/settings/models/ollama?refresh=1").await;
    assert!(catalog.text.contains("already-local:latest"));
    assert!(!catalog.text.contains("test-model:new"));

    let response = admin.form("/settings/notes/downloads", pull).await;
    assert_eq!(response.status, 303);
    assert_eq!(submit(&admin, path, pull).await.status, 409);
    let wait_for = |needle: &'static str| {
        let admin = &admin;
        async move {
            tokio::time::timeout(Duration::from_secs(3), async {
                loop {
                    let poll = admin
                        .raw("GET", "/settings/notes/downloads", None, &[HX])
                        .await;
                    assert_eq!(poll.status, 200);
                    if poll.text.contains(needle) {
                        return poll;
                    }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .expect("Ollama pull did not reach the expected state")
        }
    };
    let progress = wait_for("30%").await;
    assert!(progress.text.contains("Downloading"));
    let before_progress = progress.text.split_once("<p>Downloading").unwrap().0;
    assert!(
        !before_progress
            .rsplit_once("<div")
            .unwrap()
            .1
            .contains("role=\"status\"")
    );
    complete.notify_one();
    let finished = wait_for("Pull complete").await;
    assert!(!finished.text.contains("hx-trigger=\"every 1s\""));
    assert_eq!(finished.headers["hx-trigger"], "ollama-models-changed");
    let catalog = admin.get("/settings/models/ollama").await;
    assert!(catalog.text.contains("test-model:new"));
    drop(ollama_cache);
    assert!(
        admin
            .get("/settings?section=notes")
            .await
            .text
            .contains("value=\"test-model:new\"")
    );
    assert_eq!(
        submit(&admin, path, "guild=g1&action=pull&model=missing-model")
            .await
            .status,
        200
    );
    let failed = wait_for("Could not pull missing-model").await;
    assert!(!failed.text.contains("hx-trigger=\"every 1s\""));
    assert!(!failed.headers.contains_key("hx-trigger"));
}

#[tokio::test]
async fn settings_controls_bot_and_sidecar_and_reports_unmanaged_services() {
    let mut state = dashboard().await;
    state.bot = Some(Arc::new(FakeBot::default()));
    let sidecar = Arc::new(FakeSidecar::default());
    state.sidecar = Some(sidecar.clone());
    let admin = Client::changed_admin(&state);
    for (action, bot_status, sidecar_status) in [
        ("start", "Bot start requested.", "Running"),
        ("restart", "Bot restart requested.", "Running"),
        ("stop", "Bot stop requested.", "Stopped"),
    ] {
        let button = format!("action={action}");
        let bot = submit(&admin, "bot", &button).await;
        assert_eq!(bot.status, 200);
        assert!(bot.text.contains(bot_status));
        assert!(!bot.text.contains("value=\"start\" class=\"btn\">Start"));
        assert!(bot.text.contains("value=\"stop\" class=\"btn\">Stop"));
        let sidecar = submit(&admin, "sidecar", &button).await;
        assert_eq!(sidecar.status, 200);
        assert!(sidecar.text.contains(sidecar_status));
        assert_eq!(
            sidecar.text.contains("value=\"restart\">Restart"),
            sidecar_status == "Running"
        );
    }
    assert_eq!(*sidecar.0.lock().unwrap(), ["start", "restart", "stop"]);

    state.bot = None;
    state.sidecar = None;
    let unmanaged = Client::changed_admin(&state);
    let page = unmanaged.get("/settings").await;
    assert!(page.text.contains("managed outside this dashboard"));
    assert!(!page.text.contains("npm start"));
    let error = submit(&unmanaged, "bot", "action=restart").await;
    assert_eq!(error.status, 400);
    assert!(error.text.contains("Bot is not managed by this server."));
}

#[tokio::test]
async fn settings_reports_service_action_success_after_a_plain_form_post() {
    let mut state = dashboard().await;
    state.bot = Some(Arc::new(FakeBot::default()));
    state.sidecar = Some(Arc::new(FakeSidecar::default()));
    let admin = Client::changed_admin(&state);

    for (service, section, name) in [
        ("bot", "connection", "Bot"),
        ("sidecar", "transcription", "Local transcription service"),
    ] {
        for action in ["start", "restart", "stop"] {
            let post = admin
                .form(&format!("/settings/{service}"), &format!("action={action}"))
                .await;
            assert_eq!(post.status, 303);
            let location = post.headers[header::LOCATION].to_str().unwrap();
            assert_eq!(
                location,
                format!("/settings?section={section}&saved={service}-{action}")
            );
            let page = admin.get(location).await;
            assert_eq!(page.status, 200);
            assert!(page.text.contains(&format!("{name} {action} requested.")));
            assert!(page.text.contains(&format!(
                "href=\"/settings?section={section}\" aria-current=\"page\""
            )));
        }
    }
}

struct FailingBot {
    request_error: bool,
}

#[async_trait::async_trait]
impl BotControl for FailingBot {
    fn status(&self) -> Value {
        json!({"state":"error","hasCreds":true})
    }

    async fn restart(&self) -> Result<Value, String> {
        if self.request_error {
            Err("Internal bot failure detail".into())
        } else {
            Ok(json!({"ok":false,"error":"Internal bot failure detail"}))
        }
    }

    async fn start(&self) -> Result<Value, String> {
        unreachable!()
    }

    async fn stop(&self) -> Result<Value, String> {
        unreachable!()
    }

    fn live_meetings(&self) -> Vec<LiveMeeting> {
        Vec::new()
    }

    async fn stop_meeting(&self, _: &str, _: &str, _: Option<i64>) -> Result<Value, String> {
        unreachable!()
    }

    fn guilds(&self) -> Vec<Channel> {
        Vec::new()
    }

    fn voice_channels(&self, _: &str) -> Vec<Channel> {
        Vec::new()
    }

    fn text_channels(&self, _: &str) -> Vec<Channel> {
        Vec::new()
    }

    fn voice_members(&self, _: &str, _: &str) -> Vec<VoiceMember> {
        Vec::new()
    }

    async fn deploy_commands(&self, _: &str) -> Result<(), String> {
        Err("Discord rejected the new command list".into())
    }

    async fn deliver(
        &self,
        _: &store::Meeting,
        _: &GuildConfig,
        _: &summarizers::Notes,
        _: &[pipeline::TalkTime],
    ) -> Result<(), String> {
        unreachable!()
    }
}

#[tokio::test]
async fn settings_reports_both_reconnect_failures_inline() {
    for (request_error, status, bot_message, save_message) in [
        (
            true,
            500,
            "Bot action failed. Check the service logs.",
            "Could not apply connection settings. Check the service logs.",
        ),
        (
            false,
            502,
            "Bot action failed. Check the Discord credentials and try again.",
            "Connection settings saved, but the bot could not reconnect.",
        ),
    ] {
        let mut state = dashboard().await;
        state.bot = Some(Arc::new(FailingBot { request_error }));
        let admin = Client::changed_admin(&state);

        for (route, form, message) in [
            ("bot", "action=restart", bot_message),
            ("connection", "discordClientId=12345", save_message),
        ] {
            let response = submit(&admin, route, form).await;
            assert_eq!(response.status, status);
            let (_, alert) = response.text.split_once("role=\"alert\"").unwrap();
            assert!(alert.split_once("</p>").unwrap().0.contains(message));
            assert!(!response.text.contains("Internal bot failure detail"));
        }
    }
}

#[tokio::test]
async fn settings_rejects_replacing_and_clearing_application_id_together() {
    let mut state = dashboard().await;
    state.bot = Some(Arc::new(FakeBot::default()));
    let admin = Client::changed_admin(&state);
    assert_eq!(
        submit(&admin, "connection", "discordClientId=12345")
            .await
            .status,
        200
    );

    let form = "discordClientId=67890&clearClientId=on";
    for response in [
        submit(&admin, "connection", form).await,
        admin.form("/settings/connection", form).await,
    ] {
        assert_eq!(response.status, 400);
        let (_, alert) = response.text.split_once("role=\"alert\"").unwrap();
        assert!(
            alert
                .split_once("</p>")
                .unwrap()
                .0
                .contains("Enter a new Application ID or clear the current one.")
        );
    }
    assert!(
        fs::read_to_string(&state.env_file)
            .unwrap()
            .lines()
            .any(|line| line == "DISCORD_CLIENT_ID=12345")
    );
}

#[tokio::test]
async fn settings_keeps_instance_settings_available_without_a_server() {
    let state = state().await;
    let admin = Client::changed_admin(&state);
    let page = admin.get("/settings").await;
    assert_eq!(page.status, 200);
    assert!(page.text.contains(">No Discord server yet</h2>"));
    assert!(page.text.contains("href=\"/settings?section=connection\""));
    assert!(page.text.contains("Connection") && page.text.contains("API keys"));
    assert!(!page.text.contains("href=\"/settings?section=recording\""));
    let recording = admin.get("/settings?section=recording").await;
    assert!(recording.text.contains("No Discord server selected"));
    assert!(!recording.text.contains("action=\"/settings/recording\""));
    for section in ["notes", "transcription", "delivery", "recording"] {
        let response = submit(&admin, section, "guild=g1").await;
        assert_eq!(response.status, 400);
        assert!(response.text.contains("No Discord server selected"));
    }
}

#[tokio::test]
async fn settings_displays_config_load_failure_instead_of_a_loading_state() {
    let state = dashboard().await;
    state
        .store
        .with_connection(|db| {
            db.execute(
                "INSERT INTO guild_config (guild_id, language) VALUES ('g1', x'00')",
                [],
            )?;
            Ok(())
        })
        .unwrap();
    let admin = Client::changed_admin(&state);
    let response = admin.get("/settings?section=notes").await;
    assert_eq!(response.status, 500);
    assert!(
        response
            .text
            .contains("Could not load this server’s settings")
    );
    assert!(response.text.contains("Connection"));
}

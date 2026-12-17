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
    assert!(!page.text.contains("Edit credentials"));
    assert!(!viewer.get("/").await.text.contains("href=\"/settings\""));
    assert_eq!(viewer.get("/settings/models/gemini").await.status, 403);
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
        "guild=g1&sttProvider=sidecar&whisperModel=large-v3-turbo&language=de",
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
    assert_eq!(config.whisper_model.as_deref(), Some("large-v3-turbo"));
    assert_eq!(config.language.as_deref(), Some("de"));
    assert_eq!(config.notes_channel_id.as_deref(), Some("123"));
    assert_eq!(config.use_thread, Some(true));
    assert_eq!(config.auto_join, Some(false));
    let other = get_guild_config(&state.store, "g2").unwrap();
    assert_eq!(other.summarizer_provider.as_deref(), Some("gemini"));
    assert_eq!(other.auto_join, Some(true));

    assert_eq!(submit(&admin, "recording", "guild=g2").await.status, 400);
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
    assert!(
        page.text
            .contains("value=\"123\" selected>Current channel (not listed)")
    );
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
            "transcription",
            "guild=g1&whisperModel=unknown",
            "Invalid whisper model.",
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
            response.text.contains("role=\"alert\"") && response.text.contains(error),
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
    let catalog = admin.get("/settings/models/ollama?refresh=1").await;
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
        let sidecar = submit(&admin, "sidecar", &button).await;
        assert_eq!(sidecar.status, 200);
        assert!(sidecar.text.contains(sidecar_status));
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
        ("sidecar", "transcription", "Sidecar"),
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

    async fn stop_meeting(&self, _: &str, _: &str) -> Result<Value, String> {
        unreachable!()
    }

    fn guilds(&self) -> Vec<Channel> {
        Vec::new()
    }

    fn text_channels(&self, _: &str) -> Vec<Channel> {
        Vec::new()
    }

    fn voice_members(&self, _: &str, _: &str) -> Vec<VoiceMember> {
        Vec::new()
    }

    async fn deploy_commands(&self, _: &str) -> Result<(), String> {
        Ok(())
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

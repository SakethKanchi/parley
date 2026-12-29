use super::*;

const APPLICATION_ID: &str = "1148293047182934016";

struct SetupBot {
    env: Arc<RwLock<Env>>,
    lifecycle: Mutex<&'static str>,
}

impl SetupBot {
    fn transition(&self, state: &'static str) {
        *self.lifecycle.lock().unwrap() = state;
    }
}

#[async_trait::async_trait]
impl BotControl for SetupBot {
    fn status(&self) -> Value {
        let lifecycle = *self.lifecycle.lock().unwrap();
        let env = self.env.read().unwrap();
        json!({
            "state": lifecycle,
            "connected": lifecycle == "ready",
            "hasCreds": !env.settings.discord_token().is_empty() && !env.settings.discord_client_id.is_empty(),
            "user": if lifecycle == "ready" { json!({ "tag": "Parley#1" }) } else { Value::Null },
            "error": if lifecycle == "error" { env.settings.discord_token() } else { "" },
        })
    }

    async fn start(&self) -> Result<Value, String> {
        self.transition("starting");
        Ok(json!({ "ok": true }))
    }

    async fn restart(&self) -> Result<Value, String> {
        self.start().await
    }

    async fn stop(&self) -> Result<Value, String> {
        self.transition("stopped");
        Ok(json!({ "ok": true }))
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

fn manage_bot(state: &mut AppState) -> Arc<SetupBot> {
    let bot = Arc::new(SetupBot {
        env: state.env.clone(),
        lifecycle: Mutex::new("stopped"),
    });
    state.bot = Some(bot.clone());
    bot
}

struct UnavailableSidecar;

#[async_trait::async_trait]
impl SidecarControl for UnavailableSidecar {
    fn managed(&self) -> bool {
        true
    }
    fn status(&self) -> Value {
        json!({ "url": "http://127.0.0.1:8000" })
    }
    async fn set_url(&self, _: &str) -> Result<(), String> {
        Err("Sidecar controller stopped.".into())
    }
    async fn lease(&self) -> Result<Box<dyn Send + Sync>, String> {
        Err("Sidecar controller stopped.".into())
    }
    async fn start(&self) -> Result<Value, String> {
        unreachable!()
    }
    async fn stop(&self) -> Result<Value, String> {
        unreachable!()
    }
    async fn restart(&self) -> Result<Value, String> {
        unreachable!()
    }
}

fn setup_input<'a>(html: &'a str, id: &str) -> &'a str {
    html.split_once(&format!(r#"id="{id}""#))
        .unwrap()
        .1
        .split_once('>')
        .unwrap()
        .0
}

fn credentials(token: &str, client: &str, stt_url: &str) -> String {
    url::form_urlencoded::Serializer::new(String::new())
        .extend_pairs([
            ("token", token),
            ("client_id", client),
            ("stt_url", stt_url),
        ])
        .finish()
}

#[tokio::test]
async fn setup_gate_redirects_only_for_a_managed_unconfigured_disconnected_bot() {
    let mut state = dashboard().await;
    let unmanaged = Client::changed_admin(&state);
    assert_eq!(unmanaged.get("/").await.status, 200);

    let bot = manage_bot(&mut state);
    let admin = Client::changed_admin(&state);
    for route in ["/", "/account", "/search", "/live"] {
        let response = admin.get(route).await;
        assert_eq!(response.status, 303, "{route}");
        assert_eq!(response.headers[header::LOCATION], "/setup");
    }
    let setup = admin.get("/setup").await;
    assert_eq!(setup.status, 200);
    assert!(setup.text.contains("Create a new application, open its Bot tab, and copy the bot token. Parley needs no privileged gateway intents, so leave all three intent toggles off."));
    assert!(!setup.text.contains("Message Content Intent"));
    let signed_out = Client::new(&state);
    assert_eq!(
        signed_out.get("/setup").await.headers[header::LOCATION],
        "/login"
    );
    assert_eq!(signed_out.get("/login").await.status, 200);
    assert_eq!(signed_out.get(stylesheet(&setup.text)).await.status, 200);
    let switch = admin.form("/guild", "guild=g2&next=%2Fsearch").await;
    assert_eq!(switch.headers[header::LOCATION], "/search");
    assert_eq!(switch.cookie(), "parley_guild=g2");

    bot.transition("ready");
    assert_eq!(admin.get("/").await.status, 200);
    bot.transition("stopped");
    assert_eq!(
        admin.form("/logout", "").await.headers[header::LOCATION],
        "/login"
    );
}

#[tokio::test]
async fn forced_password_change_precedes_first_run() {
    let mut state = dashboard().await;
    manage_bot(&mut state);
    let seeded = Client::new(&state).member(&state, 1);
    for path in ["/", "/setup"] {
        assert_eq!(
            seeded.get(path).await.headers[header::LOCATION],
            "/password"
        );
    }
    assert_eq!(seeded.get("/password").await.status, 200);
    let next = test_secret();
    let changed = seeded
        .form("/password", &format!("password={next}&confirm={next}"))
        .await;
    assert_eq!(changed.headers[header::LOCATION], "/");
    assert_eq!(
        seeded.session(&changed).get("/").await.headers[header::LOCATION],
        "/setup"
    );
}

#[tokio::test]
async fn unconfigured_members_get_a_plain_state_and_cannot_submit_credentials() {
    let mut state = dashboard().await;
    manage_bot(&mut state);
    let id = member(&state, "reader", &PASSWORD, false);
    let reader = Client::new(&state).member(&state, id);
    for path in ["/", "/setup", "/account"] {
        let page = reader.get(path).await;
        assert_eq!(page.status, 200);
        assert!(
            page.text
                .contains("The dashboard owner has not connected the Discord bot yet")
        );
        assert!(!page.text.contains("Connect to Discord") && !page.text.contains("Add user"));
    }
    assert_eq!(reader.form("/setup", "").await.status, 403);
    assert_eq!(reader.form("/account/users", "").await.status, 403);
}

#[tokio::test]
async fn connection_errors_are_inline_and_never_render_submitted_token() {
    let mut state = dashboard().await;
    manage_bot(&mut state);
    let admin = Client::changed_admin(&state);
    let step = admin.get("/setup?step=2").await;
    assert_eq!(step.status, 200);
    assert!(step.text.contains("Application ID"));
    let token = test_secret();
    for (id, stt, error, field) in [
        (
            "not-an-id",
            "http://127.0.0.1:18000",
            "Enter a valid Discord Application ID.",
            "setup-client-id",
        ),
        (
            APPLICATION_ID,
            "ftp://localhost",
            "STT URL must use http or https.",
            "setup-stt",
        ),
    ] {
        let page = admin.form("/setup", &credentials(&token, id, stt)).await;
        assert_eq!(page.status, 400);
        assert!(page.text.contains(error));
        assert!(setup_input(&page.text, "setup-client-id").contains(&format!(r#"value="{id}""#)));
        assert!(setup_input(&page.text, "setup-stt").contains(&format!(r#"value="{stt}""#)));
        let input = setup_input(&page.text, field);
        assert!(input.contains(r#"aria-invalid="true""#));
        assert!(input.contains(r#"aria-describedby="setup-error""#));
        assert!(page.text.contains(r#"id="setup-error""#));
        assert_eq!(page.text.matches(r#"aria-invalid="true""#).count(), 1);
        assert!(!page.text.contains(&token));
        assert!(
            state
                .env
                .read()
                .unwrap()
                .settings
                .discord_token()
                .is_empty()
        );
    }
}

#[tokio::test]
async fn sidecar_update_failure_points_to_the_stt_url_without_exposing_internal_error() {
    let mut state = dashboard().await;
    let bot = manage_bot(&mut state);
    state.sidecar = Some(Arc::new(UnavailableSidecar));
    let admin = Client::changed_admin(&state);
    let token = test_secret();
    let url = "http://127.0.0.1:18000";
    for _ in 0..2 {
        let page = admin
            .raw(
                "POST",
                "/setup",
                Some(&credentials(&token, APPLICATION_ID, url)),
                &[FORM, ("hx-request", "true")],
            )
            .await;
        assert_eq!(page.status, 500);
        assert!(page.text.contains("Could not apply the STT URL."));
        assert!(!page.text.contains("Sidecar controller stopped."));
        assert!(!page.text.contains(&token));
        let stt = setup_input(&page.text, "setup-stt");
        assert!(stt.contains(r#"aria-invalid="true" aria-describedby="setup-error""#));
        assert!(stt.contains(&format!(r#"value="{url}""#)));
        assert_eq!(bot.status()["state"], "stopped");
    }
}

#[tokio::test]
async fn setup_shows_invite_commands_and_live_connection_progress_until_ready() {
    let mut state = dashboard().await;
    let bot = manage_bot(&mut state);
    let admin = Client::changed_admin(&state);
    assert!(
        !admin
            .get("/setup?step=3")
            .await
            .text
            .contains("Continue to Meetings")
    );
    let token = test_secret();
    let connected = admin
        .form("/setup", &credentials(&token, APPLICATION_ID, ""))
        .await;
    assert_eq!(connected.status, 303);
    assert_eq!(connected.headers[header::LOCATION], "/setup?step=3");
    assert!(!connected.text.contains(&token));
    assert!(
        fs::read_to_string(&state.env_file)
            .unwrap()
            .contains(&token)
    );
    assert_eq!(admin.get("/").await.status, 200);

    let starting = admin.get("/setup?step=3").await;
    assert!(
        starting
            .text
            .contains("Connecting… registering slash commands")
    );
    assert!(!starting.text.contains("Continue to Meetings"));
    assert!(!starting.text.contains(&token));
    bot.transition("error");
    let failed = admin.get("/setup?step=3").await;
    assert!(failed.text.contains("Could not connect to Discord."));
    assert!(!failed.text.contains(&token));
    bot.transition("ready");
    let ready = admin.get("/setup?step=3").await;
    assert_eq!(ready.status, 200);
    assert!(ready.text.contains(&format!(
        "https://discord.com/oauth2/authorize?client_id={APPLICATION_ID}"
    )));
    assert!(ready.text.contains("scope=bot%20applications.commands"));
    assert!(ready.text.contains("permissions=309274364928"));
    assert!(ready.text.contains("/join") && ready.text.contains("/setup"));
    assert!(ready.text.contains("Continue to Meetings"));
    assert!(!ready.text.contains(&token));
    for path in ["/setup", "/setup?step=2"] {
        assert!(!admin.get(path).await.text.contains(&token));
    }
}

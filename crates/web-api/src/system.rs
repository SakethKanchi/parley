use axum::{
    Extension, Json, Router,
    extract::{Path, RawQuery, State},
    http::StatusCode,
    middleware,
    routing::{get, patch, post, put},
};
use serde_json::{Value, json};
use setup::{
    AvailableProvider, COMMAND_CATALOG, available_providers, available_stt_providers,
    javascript::{js_trim, js_truthy},
    validate_setup,
};
use store::{
    config::{GuildConfig, any_guild_uses_sidecar, get_guild_config, set_guild_config},
    secrets::{
        CONNECTION_SETTINGS, ConnectionStatus, SecretStatus, connection_status, is_secret_provider,
        secret_status, set_command_webhook_secret, set_connection, set_provider_key,
        set_update_check,
    },
};
use summarizers::{
    CATALOG_PROVIDERS, Catalog, CatalogOptions, DEFAULT_MODELS, SUMMARY_PROMPT, clear_model_cache,
    list_models,
};

use crate::{
    AppState, Channel, Error, Reply, Result, auth::require_admin, pipeline_task, request::query,
    updates::Frequency,
};

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/providers/{provider}/key", put(provider_key))
        .route("/system/connection", put(connection))
        .route("/system/bot/{action}", post(bot_action))
        .route("/system/sidecar/{action}", post(sidecar_action))
        .route("/guilds/{guild}/config", patch(update_config))
        .route_layer(middleware::from_fn(require_admin))
        .route("/guilds/{guild}/config", get(config))
        .route("/providers/{provider}/models", get(provider_models))
        .route(
            "/commands",
            get(|| async { Json(json!({"commands":COMMAND_CATALOG})) }),
        )
        .route("/system/status", get(status))
}

pub(crate) fn guild_text_channels(state: &AppState, guild: &str) -> Vec<Channel> {
    state
        .bot
        .as_ref()
        .map_or_else(Vec::new, |bot| bot.text_channels(guild))
}

pub(crate) async fn read_guild_config(state: &AppState, guild: String) -> Result<GuildConfig> {
    state.db(move |db| Ok(get_guild_config(db, &guild)?)).await
}

async fn config(State(state): State<AppState>, Path(guild): Path<String>) -> Reply {
    let channels = guild_text_channels(&state, &guild);
    let config = read_guild_config(&state, guild).await?;
    let env = state.env.read().map_err(|_| Error::internal())?;
    Ok(Json(json!({
        "config": config, "defaultSummaryPrompt": SUMMARY_PROMPT,
        "providers": available_providers(&env.summarizers), "sttProviders": available_stt_providers(&env.stt()),
        "channels": channels, "defaultModels": DEFAULT_MODELS.iter().map(|(p, m)| ((*p).into(), (*m).into())).collect::<serde_json::Map<String, Value>>(),
        "secrets": secret_status(&env.settings),
    })))
}

async fn update_config(
    State(state): State<AppState>,
    Path(guild): Path<String>,
    Extension(body): Extension<Value>,
) -> Reply {
    let update = save_guild_config(&state, guild, body).await?;
    Ok(Json(
        json!({"ok":true,"config":update.config,"sidecar":update.sidecar}),
    ))
}

pub(crate) struct GuildConfigUpdate {
    config: Value,
    sidecar: Value,
}

pub(crate) async fn save_guild_config(
    state: &AppState,
    guild: String,
    mut body: Value,
) -> Result<GuildConfigUpdate> {
    if body.is_null() {
        return Err(Error::internal());
    }
    let env = state.env.clone();
    let (cfg, new_provider) = state
        .db(move |db| {
            if let Some(input) = body.as_object_mut()
                && !input.contains_key("currentSttProvider")
                && input.contains_key("sttModel")
                && let Some(provider) = get_guild_config(db, &guild)?.stt_provider
            {
                input.insert("currentSttProvider".into(), provider.into());
            }
            let patch = {
                let env = env.read().map_err(|_| Error::internal())?;
                validate_setup(&body, &env.summarizers, &env.stt()).map_err(Error::bad)?
            };
            let new_provider = patch
                .get("sttProvider")
                .and_then(Value::as_str)
                .map(str::to_owned);
            // node:sqlite binds JavaScript numbers as REAL even when they are whole numbers.
            let sql_patch = patch
                .iter()
                .map(|(key, value)| {
                    (
                        key.clone(),
                        value.as_f64().map_or_else(|| value.clone(), Value::from),
                    )
                })
                .collect();
            let mut config = set_guild_config(db, &guild, &sql_patch)?;
            config.as_object_mut().unwrap().extend(patch);
            Ok((config, new_provider))
        })
        .await?;
    let mut sidecar_status = Value::Null;
    if let Some(sidecar) = state.sidecar.as_ref() {
        sidecar_status = sidecar.status();
        if let Some(provider) = new_provider.filter(|_| sidecar.managed()) {
            let result = if provider == "sidecar" {
                sidecar.start().await
            } else {
                let used = state
                    .db(|db| Ok(any_guild_uses_sidecar(db)?))
                    .await
                    .unwrap_or(true);
                if used {
                    Ok(Value::Null)
                } else {
                    sidecar.stop().await
                }
            };
            if result.is_ok() {
                sidecar_status = sidecar.status();
            }
        }
    }
    Ok(GuildConfigUpdate {
        config: cfg,
        sidecar: sidecar_status,
    })
}

async fn provider_models(
    State(state): State<AppState>,
    Path(provider): Path<String>,
    RawQuery(raw): RawQuery,
) -> Reply {
    let refresh = query(raw.as_deref(), "refresh") == "1";
    Ok(Json(json!(
        model_catalog(&state, &provider, refresh).await?
    )))
}

pub(crate) async fn model_catalog(
    state: &AppState,
    provider: &str,
    refresh: bool,
) -> Result<Catalog> {
    if !CATALOG_PROVIDERS.contains(&provider) {
        return Err(Error::bad(format!(
            "Unknown provider \"{provider}\". Use one of: {}.",
            CATALOG_PROVIDERS.join(", ")
        )));
    }
    let env = state
        .env
        .read()
        .map_err(|_| Error::internal())?
        .summarizers
        .clone();
    let options = CatalogOptions {
        refresh,
        ..CatalogOptions::default()
    };
    let mut catalog = list_models(provider, &env, options).await;
    if catalog.error.as_deref() == Some("error sending request") {
        catalog.error = Some("fetch failed".into());
    }
    Ok(catalog)
}

async fn provider_key(
    State(state): State<AppState>,
    Path(provider): Path<String>,
    Extension(body): Extension<Value>,
) -> Reply {
    let key = body["key"].as_str().unwrap_or_default().to_owned();
    let update = save_provider_key(state, provider, key).await?;
    Ok(Json(
        json!({"ok":true,"secrets":update.secrets,"providers":update.providers}),
    ))
}

pub(crate) struct ProviderKeyUpdate {
    secrets: SecretStatus,
    providers: Vec<AvailableProvider>,
}

pub(crate) async fn save_provider_key(
    state: AppState,
    provider: String,
    key: String,
) -> Result<ProviderKeyUpdate> {
    if !is_secret_provider(&provider) {
        return Err(Error::bad(format!(
            "Provider \"{provider}\" has no editable API key."
        )));
    }
    pipeline_task(move || {
        let mut env = state.env.write().map_err(|_| Error::internal())?;
        let key = js_trim(&key);
        let secrets = set_provider_key(&mut env.settings, &state.env_file, &provider, key)
            .map_err(settings_error)?;
        let config = match provider.as_str() {
            "gemini" => &mut env.summarizers.gemini,
            "openai" => &mut env.summarizers.openai,
            "opencode" => &mut env.summarizers.opencode,
            "openrouter" => &mut env.summarizers.openrouter,
            _ => unreachable!(),
        };
        config.api_key = (!key.is_empty()).then(|| key.to_owned());
        clear_model_cache(Some(&provider));
        Ok(ProviderKeyUpdate {
            secrets,
            providers: available_providers(&env.summarizers),
        })
    })
    .await
}

pub(crate) async fn save_command_webhook_secret(state: AppState, secret: String) -> Result<()> {
    pipeline_task(move || {
        let mut env = state.env.write().map_err(|_| Error::internal())?;
        set_command_webhook_secret(&mut env.settings, &state.env_file, &secret)
            .map_err(settings_error)
    })
    .await
}

pub(crate) async fn save_update_check(state: AppState, frequency: Frequency) -> Result<()> {
    pipeline_task(move || {
        // Holding the env lock serializes every write to the .env file.
        let _env = state.env.write().map_err(|_| Error::internal())?;
        set_update_check(&state.env_file, frequency.slug()).map_err(settings_error)?;
        state.updates.set_frequency(frequency);
        Ok(())
    })
    .await
}

fn settings_error(error: store::Error) -> Error {
    match error {
        store::Error::Invalid(message) => Error::bad(message),
        _ => Error::bad("Could not save settings."),
    }
}

async fn status(State(state): State<AppState>) -> Reply {
    Ok(Json(json!(system_status(&state)?)))
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SystemStatus {
    pub(crate) connection: ConnectionStatus,
    pub(crate) providers: Vec<AvailableProvider>,
    pub(crate) stt_providers: Vec<stt_client::AvailableSttProvider>,
    pub(crate) secrets: SecretStatus,
    pub(crate) managed: bool,
    pub(crate) stt_url: String,
    pub(crate) bot: Value,
    pub(crate) sidecar: Value,
}

pub(crate) fn bot_status(state: &AppState, has_credentials: bool) -> Value {
    state.bot.as_ref().map_or_else(
        || {
            json!({
                "state":"stopped","connected":false,"hasCreds":has_credentials,
                "user":null,"guildCount":0,
            })
        },
        |bot| bot.status(),
    )
}

pub(crate) fn system_status(state: &AppState) -> Result<SystemStatus> {
    let (connection, providers, stt_providers, secrets, stt_url) = {
        let env = state.env.read().map_err(|_| Error::internal())?;
        (
            connection_status(&env.settings),
            available_providers(&env.summarizers),
            available_stt_providers(&env.stt()),
            secret_status(&env.settings),
            env.settings.stt_url.clone(),
        )
    };
    Ok(SystemStatus {
        bot: bot_status(state, connection.discord_token.set),
        sidecar: state
            .sidecar
            .as_ref()
            .map_or(Value::Null, |sidecar| sidecar.status()),
        managed: state.bot.is_some(),
        connection,
        providers,
        stt_providers,
        secrets,
        stt_url,
    })
}

/// First-run applies only to a managed bot with neither credentials nor a connection.
pub(crate) fn needs_onboarding(state: &AppState) -> bool {
    state.bot.as_ref().is_some_and(|bot| {
        let status = bot.status();
        status["hasCreds"] != true && status["connected"] != true
    })
}

async fn connection(State(state): State<AppState>, Extension(body): Extension<Value>) -> Reply {
    let update = save_connection(state, body).await?;
    Ok(Json(
        json!({"ok":true,"connection":update.connection,"bot":update.bot,"botResult":update.bot_result}),
    ))
}

pub(crate) struct ConnectionUpdate {
    pub(crate) connection: ConnectionStatus,
    pub(crate) bot: Option<Value>,
    pub(crate) bot_result: Value,
}

pub(crate) async fn save_connection(state: AppState, body: Value) -> Result<ConnectionUpdate> {
    let restart = body["discordToken"].is_string() || body["discordClientId"].is_string();
    let bot = state.bot.clone();
    let runtime = tokio::runtime::Handle::current();
    let connection = pipeline_task(move || {
        let patch: Vec<_> = CONNECTION_SETTINGS
            .iter()
            .filter_map(|(key, _)| body[key].as_str().map(|value| (*key, Some(value))))
            .collect();
        if patch.is_empty() {
            return Err(Error::bad("No recognized settings to update."));
        }
        let mut env = state.env.write().map_err(|_| Error::internal())?;
        let connection =
            set_connection(&mut env.settings, &state.env_file, &patch).map_err(settings_error)?;
        if body["sttUrl"].is_string()
            && let Some(sidecar) = state.sidecar.as_ref()
        {
            runtime
                .block_on(sidecar.set_url(&connection.stt_url.value))
                .map_err(Error::failed)?;
        }
        Ok(connection)
    })
    .await?;
    let mut bot_result = Value::Null;
    if let Some(bot) = bot.as_ref().filter(|_| restart) {
        bot_result = bot.restart().await.map_err(Error::failed)?;
    }
    Ok(ConnectionUpdate {
        connection,
        bot: bot.map(|b| b.status()),
        bot_result,
    })
}

async fn bot_action(State(state): State<AppState>, Path(action): Path<String>) -> Reply {
    let update = control_bot(&state, &action).await?;
    Ok(Json(json!({"ok":true,"bot":update.bot})))
}

pub(crate) struct BotUpdate {
    bot: Value,
    pub(crate) result: Value,
}

pub(crate) async fn control_bot(state: &AppState, action: &str) -> Result<BotUpdate> {
    let bot = state
        .bot
        .as_ref()
        .ok_or_else(|| Error::bad("Bot is not managed by this server."))?;
    let result = match action {
        "start" => bot.start().await,
        "restart" => bot.restart().await,
        "stop" => bot.stop().await,
        _ => return Err(unknown_action(action)),
    }
    .map_err(Error::failed)?;
    Ok(BotUpdate {
        bot: bot.status(),
        result,
    })
}

async fn sidecar_action(State(state): State<AppState>, Path(action): Path<String>) -> Reply {
    let status = control_sidecar(&state, &action).await?;
    Ok(Json(json!({"ok":true,"sidecar":status})))
}

pub(crate) async fn control_sidecar(state: &AppState, action: &str) -> Result<Value> {
    let sidecar = state
        .sidecar
        .as_ref()
        .ok_or_else(|| Error::bad("Sidecar is not managed by this server."))?;
    if !sidecar.managed() && action != "status" {
        let status = sidecar.status();
        let message = message(
            &status,
            "Local sidecar is not manageable here (running in Docker or STT_URL is remote).",
        );
        return Err(Error {
            status: StatusCode::BAD_REQUEST,
            body: json!({"error":message,"sidecar":status}),
        });
    }
    let result = match action {
        "start" => sidecar.start().await,
        "restart" => sidecar.restart().await,
        "stop" => sidecar.stop().await,
        "status" => Ok(json!({"ok":true})),
        _ => return Err(unknown_action(action)),
    }
    .map_err(Error::failed)?;
    let status = sidecar.status();
    if !js_truthy(&result["ok"]) {
        return Err(Error {
            status: StatusCode::BAD_GATEWAY,
            body: json!({
                "error": message(&result, "Sidecar action failed."), "sidecar": status,
            }),
        });
    }
    Ok(status)
}

fn unknown_action(action: &str) -> Error {
    Error::bad(format!("Unknown action \"{action}\"."))
}

fn message<'a>(value: &'a Value, fallback: &'a str) -> &'a str {
    value["error"]
        .as_str()
        .filter(|s| !s.is_empty())
        .unwrap_or(fallback)
}

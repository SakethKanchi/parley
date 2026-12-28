//! Instance settings and configuration for the selected Discord server.

mod downloads;

use std::collections::HashMap;

use askama::Template;
use axum::{
    Form, Router,
    extract::{Path, RawQuery, State, rejection::FormRejection},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Redirect, Response},
    routing::get,
};
use serde_json::{Map, Value};
use setup::commands::{MAX_CUSTOM_COMMANDS, validate_custom_command};
use setup::javascript::js_trim;
use setup::provider_label as provider_name;
use store::{
    commands::{CommandContext, CommandKind, CommandSpec, CustomCommand},
    config::GuildConfig,
    secrets::{CONNECTION_SETTINGS, PROVIDER_SECRETS},
};
use summarizers::{CURATED_MODELS, Catalog, DEFAULT_MODELS};

use super::{Shell, is_htmx, render};
use crate::{
    AppState, Channel, Error, Result, pipeline_task,
    request::query,
    system::{self, SystemStatus},
    updates::{self, Frequency},
};

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/settings", get(page))
        .route("/settings/{section}", get(refresh).post(save))
        .route("/settings/models/{provider}", get(models))
        .route(
            "/settings/{section}/downloads",
            get(downloads::status).post(downloads::save),
        )
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Section {
    Connection,
    Notes,
    Transcription,
    Keys,
    Delivery,
    Recording,
    Commands,
    Updates,
}

impl Section {
    fn from_path(path: &str) -> Option<Self> {
        Some(match path {
            "connection" | "bot" => Self::Connection,
            "notes" => Self::Notes,
            "transcription" | "sidecar" => Self::Transcription,
            "keys" => Self::Keys,
            "delivery" => Self::Delivery,
            "recording" => Self::Recording,
            "commands" => Self::Commands,
            "updates" => Self::Updates,
            _ => return None,
        })
    }

    fn slug(self) -> &'static str {
        match self {
            Self::Connection => "connection",
            Self::Notes => "notes",
            Self::Transcription => "transcription",
            Self::Keys => "keys",
            Self::Delivery => "delivery",
            Self::Recording => "recording",
            Self::Commands => "commands",
            Self::Updates => "updates",
        }
    }

    fn saved(self) -> &'static str {
        match self {
            Self::Connection => "Connection settings saved.",
            Self::Notes => "Notes settings saved.",
            Self::Transcription => "Transcription settings saved.",
            Self::Keys => "API key settings saved.",
            Self::Delivery => "Delivery settings saved.",
            Self::Recording => "Recording settings saved.",
            Self::Commands => "Commands saved.",
            Self::Updates => "Update settings saved.",
        }
    }

    fn guild_scoped(self) -> bool {
        !matches!(self, Self::Connection | Self::Keys | Self::Updates)
    }
}

const NO_SERVER: &str = "No Discord server selected.";
const CONFIG_ERROR: &str = "Could not load this server’s settings. Reload the page to try again.";

#[derive(Default)]
struct Feedback {
    section: Option<Section>,
    message: String,
    error: bool,
    staged_provider: Option<&'static str>,
    keys_updated: bool,
    /// The admin's last "Describe a command" text, kept so they can refine it.
    draft_request: String,
    /// A command the AI built from `draft_request`, shown for review and not yet saved.
    draft: Option<CommandSpec>,
    command_edit: Option<CommandEdit>,
}

struct CommandEdit {
    /// Zero is the new-command form. A saved command reopens its own editor.
    id: i64,
    spec: CommandSpec,
}

struct View {
    section: Section,
    update_frequency: Frequency,
    update_status: updates::Status,
    /// When the last check finished, in the viewer's time zone.
    update_checked: Option<String>,
    update_available: Option<updates::Release>,
    commands: Vec<CustomCommand>,
    webhook_secret_set: bool,
    sys: SystemStatus,
    cfg: Option<GuildConfig>,
    local_models: Option<downloads::LocalModels>,
    ollama_pull: Option<crate::ollama_pull::Pull>,
    config_error: bool,
    channels: Vec<Channel>,
    /// Voice channels, each with whether auto-join skips it.
    voice_channels: Vec<(Channel, bool)>,
    feedback: Feedback,
}

impl View {
    async fn load(
        state: &AppState,
        shell: &Shell,
        section: Section,
        mut feedback: Feedback,
    ) -> Result<Self> {
        let mut cfg = None;
        let mut config_error = false;
        let mut channels = Vec::new();
        let mut voice_channels = Vec::new();
        let update_status = state.updates.status();
        let mut commands = Vec::new();
        if section == Section::Commands
            && let Some(guild) = shell.guild()
        {
            let (store, guild) = (state.store.clone(), guild.id.clone());
            commands = pipeline_task(move || Ok(store.list_custom_commands(&guild)?)).await?;
            if let Some(edit) = feedback.command_edit.as_mut()
                && !commands.iter().any(|command| command.id == edit.id)
            {
                edit.id = 0;
            }
        }
        if section.guild_scoped()
            && let Some(guild) = shell.guild()
        {
            match system::read_guild_config(state, guild.id.clone()).await {
                Ok(config) => {
                    if section == Section::Delivery {
                        channels = system::guild_text_channels(state, &guild.id);
                    }
                    if section == Section::Recording {
                        voice_channels = system::auto_join_channels(state, &config);
                    }
                    cfg = Some(config);
                }
                Err(_) => config_error = true,
            }
        }
        let sys = system::system_status(state)?;
        let local_models = if section == Section::Transcription
            && let Some(config) = cfg.as_ref().filter(|config| downloads::local_mode(config))
        {
            Some(downloads::LocalModels::load(state, config, &sys.stt_url).await)
        } else {
            None
        };
        let ollama_pull =
            if section == Section::Notes && cfg.as_ref().is_some_and(downloads::ollama_notes) {
                state.ollama_pull.lock().unwrap().clone()
            } else {
                None
            };
        Ok(Self {
            section,
            update_frequency: state.updates.frequency(),
            update_checked: update_status
                .checked_at
                .as_deref()
                .map(|iso| shell.clock.date_time(iso)),
            update_status,
            update_available: state.updates.available(),
            commands,
            webhook_secret_set: !state
                .env
                .read()
                .map_err(|_| Error::internal())?
                .settings
                .command_webhook_secret()
                .is_empty(),
            sys,
            cfg,
            local_models,
            ollama_pull,
            config_error,
            channels,
            voice_channels,
            feedback,
        })
    }

    fn show(&self, slug: &str) -> bool {
        self.section.slug() == slug
    }

    fn command_edit(&self, id: impl std::borrow::Borrow<i64>) -> Option<&CommandSpec> {
        self.feedback
            .command_edit
            .as_ref()
            .filter(|edit| edit.id == *id.borrow())
            .map(|edit| &edit.spec)
    }

    fn unconfigured_notes_provider(&self, config: &GuildConfig) -> Option<&'static str> {
        let primary = config.summarizer_provider.as_deref().unwrap_or("gemini");
        self.sys
            .providers
            .iter()
            .find(|entry| entry.provider == primary && !entry.ok)
            .map(|entry| entry.provider)
    }

    /// The starting values of the "Add command" form.
    fn blank_command(&self) -> CommandSpec {
        CommandSpec {
            name: String::new(),
            description: String::new(),
            kind: CommandKind::Prompt,
            prompt: None,
            webhook_url: None,
            context: CommandContext::Meeting,
            input_description: None,
            admin_only: false,
            private_reply: false,
        }
    }

    fn message(&self, slug: &str) -> &str {
        self.feedback
            .section
            .filter(|section| section.slug() == slug)
            .map_or("", |_| &self.feedback.message)
    }

    fn stage(&self, slug: &str) -> Option<&'static str> {
        self.feedback
            .section
            .filter(|section| section.slug() == slug)?;
        self.feedback.staged_provider
    }

    fn key_set(&self, provider: &str) -> bool {
        let secrets = &self.sys.secrets;
        match provider {
            "gemini" => secrets.gemini,
            "openai" => secrets.openai,
            "opencode" => secrets.opencode,
            "openrouter" => secrets.openrouter,
            _ => false,
        }
    }

    fn bot_state(&self) -> &'static str {
        match self.sys.bot["state"].as_str() {
            Some("ready") => "Connected",
            Some("starting") => "Connecting…",
            Some("error") => "Connection error",
            _ => "Not connected",
        }
    }

    fn bot_tag(&self) -> &str {
        self.sys.bot["user"]["tag"].as_str().unwrap_or("")
    }

    fn bot_count(&self) -> u64 {
        self.sys.bot["guildCount"].as_u64().unwrap_or_default()
    }

    fn bot_has_error(&self) -> bool {
        self.sys.bot["error"].as_str().is_some()
    }

    fn show_sidecar(&self, config: &GuildConfig) -> bool {
        config.stt_provider.as_deref() != Some("openai")
            || (self.sidecar_managed() && matches!(self.sidecar_state(), "Running" | "Starting…"))
    }

    fn sidecar_managed(&self) -> bool {
        self.sys.sidecar["managed"].as_bool().unwrap_or(false)
    }

    fn sidecar_state(&self) -> &'static str {
        match self.sys.sidecar["state"].as_str() {
            Some("running") => "Running",
            Some("starting") => "Starting…",
            Some("error") => "Stopped with an error",
            _ => "Stopped",
        }
    }

    fn sidecar_batch(&self) -> u64 {
        self.sys.sidecar["batchSize"].as_u64().unwrap_or_default()
    }

    fn sidecar_device(&self) -> &str {
        match self.sys.sidecar["device"].as_str().unwrap_or("") {
            "cuda" => "GPU",
            "cpu" => "CPU",
            _ => "",
        }
    }

    fn sidecar_model(&self) -> &str {
        self.sys.sidecar["model"].as_str().unwrap_or("")
    }

    fn sidecar_external(&self) -> bool {
        self.sys.sidecar["external"].as_bool().unwrap_or(false)
    }

    fn sidecar_idle(&self) -> bool {
        self.sys.sidecar["idleStop"].as_bool().unwrap_or(false)
    }

    fn sidecar_has_error(&self) -> bool {
        self.sys.sidecar["error"].as_str().is_some()
    }

    fn sidecar_origin(&self) -> String {
        url::Url::parse(&self.sys.stt_url)
            .ok()
            .filter(|url| matches!(url.scheme(), "http" | "https"))
            .map_or_else(String::new, |url| url.origin().ascii_serialization())
    }

    fn channel_available(&self, id: &str) -> bool {
        self.channels.iter().any(|channel| channel.id == id)
    }
}

#[derive(Template)]
#[template(path = "settings.html")]
struct Settings {
    shell: Shell,
    view: View,
}

#[derive(Template)]
#[template(path = "settings/_sections.html")]
struct Fragment {
    view: View,
}

#[derive(Template)]
#[template(path = "settings/forbidden.html")]
struct Forbidden {
    shell: Shell,
}

#[derive(Template)]
#[template(path = "settings/_models.html")]
struct ModelOptions {
    catalog: Catalog,
    note: &'static str,
}

fn private(response: Response) -> Response {
    (
        [
            (header::CACHE_CONTROL, "no-store"),
            (header::VARY, "HX-Request"),
        ],
        response,
    )
        .into_response()
}

fn forbidden(shell: Shell) -> Result<Response> {
    Ok(private(
        (StatusCode::FORBIDDEN, render(Forbidden { shell })?).into_response(),
    ))
}

async fn page(
    State(state): State<AppState>,
    shell: Shell,
    RawQuery(raw): RawQuery,
) -> Result<Response> {
    if !shell.user.is_admin {
        return forbidden(shell);
    }
    let feedback = query(raw.as_deref(), "saved")
        .as_str()
        .and_then(saved_feedback)
        .unwrap_or_default();
    let section = query(raw.as_deref(), "section")
        .as_str()
        .and_then(|slug| Section::from_path(slug).filter(|section| section.slug() == slug))
        .or(feedback.section)
        .unwrap_or(Section::Connection);
    let view = View::load(&state, &shell, section, feedback).await?;
    let status = if view.config_error {
        StatusCode::INTERNAL_SERVER_ERROR
    } else {
        StatusCode::OK
    };
    Ok(private(
        (status, render(Settings { shell, view })?).into_response(),
    ))
}

async fn refresh(
    State(state): State<AppState>,
    shell: Shell,
    Path(path): Path<String>,
    headers: HeaderMap,
) -> Result<Response> {
    if !shell.user.is_admin {
        return forbidden(shell);
    }
    let Some(section) = Section::from_path(&path).filter(|section| section.slug() == path) else {
        return Ok(StatusCode::NOT_FOUND.into_response());
    };
    if !is_htmx(&headers) {
        return Ok(Redirect::to(&format!("/settings?section={}", section.slug())).into_response());
    }
    let view = View::load(&state, &shell, section, Feedback::default()).await?;
    Ok(private(render(Fragment { view })?))
}

async fn models(
    State(state): State<AppState>,
    shell: Shell,
    Path(provider): Path<String>,
    RawQuery(raw): RawQuery,
) -> Result<Response> {
    if !shell.user.is_admin {
        return forbidden(shell);
    }
    let catalog =
        system::model_catalog(&state, &provider, query(raw.as_deref(), "refresh") == "1").await?;
    let note = match catalog.error.as_deref() {
        Some("provider returned no models") => "Provider returned no models. Showing known models.",
        Some(_) => "Model list unavailable. Showing known models.",
        None => "",
    };
    Ok(private(render(ModelOptions { catalog, note })?))
}

type Fields = HashMap<String, String>;

async fn save(
    State(state): State<AppState>,
    shell: Shell,
    Path(path): Path<String>,
    headers: HeaderMap,
    form: std::result::Result<Form<Fields>, FormRejection>,
) -> Result<Response> {
    if !shell.user.is_admin {
        return forbidden(shell);
    }
    let Some(section) = Section::from_path(&path) else {
        return Ok(StatusCode::NOT_FOUND.into_response());
    };
    let mut feedback = Feedback {
        section: Some(section),
        ..Feedback::default()
    };
    let result = match form {
        Ok(Form(form)) => apply(&state, &shell, &path, section, form, &mut feedback).await,
        Err(_) => Err(Error::bad("Could not read the form. Please try again.")),
    };
    let fragment = is_htmx(&headers);
    let status = match result {
        // A draft is only shown, never saved, so there is nothing to redirect to.
        Ok((saved, _)) if !fragment && feedback.draft.is_none() => {
            let slug = section.slug();
            return Ok(private(
                Redirect::to(&format!("/settings?section={slug}&saved={saved}")).into_response(),
            ));
        }
        Ok((_, message)) => {
            feedback.message = message.into();
            feedback.staged_provider = None;
            StatusCode::OK
        }
        Err(error) => {
            feedback.error = true;
            feedback.message = error.message().into();
            error.status
        }
    };
    let view = View::load(&state, &shell, section, feedback).await?;
    let response = if fragment {
        render(Fragment { view })?
    } else {
        render(Settings { shell, view })?
    };
    Ok(private((status, response).into_response()))
}

async fn apply(
    state: &AppState,
    shell: &Shell,
    path: &str,
    section: Section,
    mut form: Fields,
    feedback: &mut Feedback,
) -> Result<(&'static str, &'static str)> {
    let action = form.remove("action").unwrap_or_default();
    match path {
        "connection" => {
            if state.bot.is_none() {
                return Err(Error::bad(
                    "Discord credentials are managed outside this dashboard.",
                ));
            }
            let mut patch = CONNECTION_SETTINGS
                .iter()
                .filter_map(|(key, _)| {
                    form.remove(*key)
                        .filter(|value| !js_trim(value).is_empty())
                        .map(|value| (key.to_string(), Value::String(value)))
                })
                .collect::<Map<_, _>>();
            if patch.contains_key("discordClientId")
                && form.get("clearClientId").is_some_and(|value| value == "on")
            {
                return Err(Error::bad(
                    "Enter a new Application ID or clear the current one.",
                ));
            }
            for (toggle, field) in [
                ("clearClientId", "discordClientId"),
                ("resetSttUrl", "sttUrl"),
            ] {
                if form.get(toggle).is_some_and(|value| value == "on") {
                    patch.insert(field.into(), "".into());
                }
            }
            let update = system::save_connection(state.clone(), Value::Object(patch))
                .await
                .map_err(|error| {
                    service_error(
                        error,
                        "Could not apply connection settings. Check the service logs.",
                    )
                })?;
            if update.bot_result["ok"] == false {
                return Err(Error::upstream(
                    "Connection settings saved, but the bot could not reconnect. Check the credentials and try again.",
                ));
            }
        }
        "bot" | "sidecar" => {
            let notice = service_feedback(path, &action)
                .ok_or_else(|| Error::bad("Choose Start, Restart, or Stop."))?;
            if path == "bot" {
                let update = system::control_bot(state, &action).await.map_err(|error| {
                    service_error(error, "Bot action failed. Check the service logs.")
                })?;
                if update.result["ok"] == false {
                    return Err(Error::upstream(
                        "Bot action failed. Check the Discord credentials and try again.",
                    ));
                }
            } else {
                system::control_sidecar(state, &action)
                    .await
                    .map_err(|error| {
                        service_error(
                            error,
                            "Local transcription service action failed. Check the service logs.",
                        )
                    })?;
            }
            return Ok(notice);
        }
        "keys" => {
            let provider = form.remove("provider").unwrap_or_default();
            let key = match action.as_str() {
                "remove" => String::new(),
                "save" => take_key(&mut form)?,
                _ => return Err(Error::bad("Choose an API key action.")),
            };
            system::save_provider_key(state.clone(), provider, key).await?;
            let message = if action == "remove" {
                "API key removed."
            } else {
                "API key saved."
            };
            return Ok((section.slug(), message));
        }
        "commands" => {
            let guild = shell.guild().ok_or_else(|| Error::bad(NO_SERVER))?;
            if form.get("guild") != Some(&guild.id) {
                return Err(Error::bad(
                    "The selected server changed. Reload Settings before saving.",
                ));
            }
            let guild = guild.id.clone();
            let message = match action.as_str() {
                "draft" => {
                    let request = js_trim(form.get("request").map_or("", String::as_str));
                    feedback.draft_request = request.to_owned();
                    if request.is_empty() {
                        return Err(Error::bad("Describe what the command should do."));
                    }
                    if request.chars().count() > 1000 {
                        return Err(Error::bad("Keep the description to 1000 characters."));
                    }
                    feedback.draft = Some(draft_command(state, &guild, request).await?);
                    return Ok((
                        section.slug(),
                        "Command preview ready. Review it before adding it to Discord.",
                    ));
                }
                "secret" | "remove-secret" => {
                    let secret = if action == "secret" {
                        form.remove("key")
                            .filter(|key| !js_trim(key).is_empty())
                            .ok_or_else(|| Error::bad("Enter a signing secret."))?
                    } else {
                        String::new()
                    };
                    system::save_command_webhook_secret(state.clone(), secret).await?;
                    return Ok((
                        section.slug(),
                        if action == "secret" {
                            "Signing secret saved."
                        } else {
                            "Signing secret removed."
                        },
                    ));
                }
                "create" | "update" => {
                    let id = (action == "update")
                        .then(|| command_id(&form))
                        .transpose()?;
                    let mut spec = command_spec(&mut form)?;
                    feedback.command_edit = Some(CommandEdit {
                        id: id.unwrap_or_default(),
                        spec: spec.clone(),
                    });
                    validate_custom_command(&mut spec).map_err(Error::bad)?;
                    let (store, guild) = (state.store.clone(), guild.clone());
                    let saved_id = pipeline_task(move || {
                        match id {
                            Some(id) => store.update_custom_command(&guild, id, &spec).map(|()| id),
                            None if store.list_custom_commands(&guild)?.len()
                                >= MAX_CUSTOM_COMMANDS =>
                            {
                                return Err(Error::bad(format!(
                                    "A server can have at most {MAX_CUSTOM_COMMANDS} custom commands."
                                )));
                            }
                            None => store.create_custom_command(&guild, &spec),
                        }
                        .map_err(command_error)
                    })
                    .await?;
                    // If Discord rejects the deployment, the command is already in the store.
                    feedback.command_edit.as_mut().unwrap().id = saved_id;
                    if id.is_some() {
                        "Command saved."
                    } else {
                        "Command added."
                    }
                }
                "delete" => {
                    let id = command_id(&form)?;
                    let (store, guild) = (state.store.clone(), guild.clone());
                    pipeline_task(move || {
                        store
                            .delete_custom_command(&guild, id)
                            .map_err(command_error)
                    })
                    .await?;
                    "Command deleted."
                }
                _ => return Err(Error::bad("Choose a command action.")),
            };
            if let Some(bot) = &state.bot {
                bot.deploy_commands(&guild).await.map_err(|_| {
                    Error::upstream(
                        "Saved, but Discord did not take the new command list. Reconnect the bot in Connection to retry.",
                    )
                })?;
            }
            feedback.command_edit = None;
            return Ok((section.slug(), message));
        }
        "updates" => {
            if let Some(notice) = service_feedback(path, &action) {
                updates::check(state).await?;
                return Ok(notice);
            }
            let frequency = form
                .get("frequency")
                .and_then(|value| Frequency::parse(value))
                .ok_or_else(|| Error::bad("Choose how often to check for updates."))?;
            system::save_update_check(state.clone(), frequency).await?;
        }
        _ => {
            let guild = shell.guild().ok_or_else(|| Error::bad(NO_SERVER))?;
            if form.get("guild") != Some(&guild.id) {
                return Err(Error::bad(
                    "The selected server changed. Reload Settings before saving.",
                ));
            }
            let config = system::read_guild_config(state, guild.id.clone())
                .await
                .map_err(|_| Error::failed(CONFIG_ERROR))?;
            let provider_field = match section {
                Section::Notes => "provider",
                Section::Transcription => "sttProvider",
                _ => "",
            };
            let candidate = form.get(provider_field).map(String::as_str).unwrap_or("");
            let stage = |provider: &str| -> Result<Option<&'static str>> {
                let Some((id, _)) = PROVIDER_SECRETS.iter().find(|(id, _)| *id == provider) else {
                    return Ok(None);
                };
                let env = state.env.read().map_err(|_| Error::internal())?;
                let needs_key = match section {
                    Section::Notes => setup::available_providers(&env.summarizers)
                        .iter()
                        .any(|entry| entry.provider == *id && !entry.ok),
                    Section::Transcription => {
                        *id == "openai"
                            && !stt_client::stt_provider_ready(
                                id,
                                &env.stt(&state.whisper_models_dir),
                            )
                            .ok
                    }
                    _ => false,
                };
                Ok(needs_key.then_some(*id))
            };
            if action == "provider-key" {
                feedback.staged_provider = stage(candidate)?;
                let Some(provider) = feedback.staged_provider else {
                    return Err(Error::bad(
                        "This provider no longer needs an API key. Reload Settings.",
                    ));
                };
                let key = take_key(&mut form)?;
                system::save_provider_key(state.clone(), provider.into(), key).await?;
                feedback.keys_updated = true;
                form.retain(|field, _| field == provider_field);
            } else if match section {
                Section::Notes => config.summarizer_provider.as_deref() != Some(candidate),
                Section::Transcription => config.stt_provider.as_deref() != Some(candidate),
                _ => false,
            } {
                feedback.staged_provider = stage(candidate)?;
            }
            let patch = guild_patch(section, &action, form, &config)?;
            if !patch.is_empty() {
                system::save_guild_config(state, guild.id.clone(), Value::Object(patch)).await?;
            }
        }
    }
    Ok((section.slug(), section.saved()))
}

const DRAFT_PROMPT: &str = r#"You design one Discord slash command for Parley, a bot that records meetings and writes notes. When a member runs the command, Parley sends your "instructions" to an AI together with the member's optional text input and the data the command reads, then posts the AI's reply in Discord.

Turn the admin's description into ONLY a JSON object, with no prose and no markdown fences:
{"name": "blockers", "description": "List blockers from the latest meeting", "context": "meeting", "inputDescription": null, "adminOnly": false, "privateReply": false, "instructions": "..."}

Rules:
- name: 1 to 32 lowercase letters, digits, hyphens or underscores. Use the name the admin gives, if any. Never use: {taken}.
- description: under 100 characters; what members see in Discord's command picker.
- context: "meeting" for one meeting's notes and transcript (the latest unless the member picks one), "action_items" for the server's open action items, or "none" if the command needs neither.
- inputDescription: a short label for one optional text input the member can type, or null when the command needs no input.
- adminOnly: true only when the description limits the command to admins or moderators.
- privateReply: true when only the member who ran it should see the reply.
- instructions: tell the AI exactly what to produce from the data, in under 1500 characters, and keep its replies short enough for Discord.

Admin's description:
"#;

/// Asks the server's notes provider to turn a plain-language description into a prompt command.
async fn draft_command(state: &AppState, guild: &str, request: &str) -> Result<CommandSpec> {
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Draft {
        name: String,
        description: String,
        context: String,
        input_description: Option<String>,
        #[serde(default)]
        admin_only: bool,
        #[serde(default)]
        private_reply: bool,
        instructions: String,
    }
    let config = system::read_guild_config(state, guild.to_owned())
        .await
        .map_err(|_| Error::failed(CONFIG_ERROR))?;
    let (store, id) = (state.store.clone(), guild.to_owned());
    let existing = pipeline_task(move || Ok(store.list_custom_commands(&id)?)).await?;
    let taken = setup::COMMAND_CATALOG
        .iter()
        .map(|command| command.name)
        .chain(existing.iter().map(|command| command.spec.name.as_str()))
        .collect::<Vec<_>>()
        .join(", ");
    let prompt = format!("{}{request}", DRAFT_PROMPT.replace("{taken}", &taken));
    let cfg = summarizers::Config {
        summarizer_provider: config.summarizer_provider.unwrap_or_default(),
        summarizer_model: config.summarizer_model,
        summarizer_fallback_provider: config.summarizer_fallback_provider,
        summarizer_fallback_model: config.summarizer_fallback_model,
    };
    let env = state
        .env
        .read()
        .map_err(|_| Error::internal())?
        .summarizers
        .clone();
    let answer = summarizers::get_summarizer(&cfg, &env)
        .map_err(|error| Error::upstream(error.message))?
        .ask(&prompt)
        .await
        .map_err(|error| Error::upstream(error.message))?;
    const UNUSABLE: &str =
        "The AI's answer was not a usable command. Try describing it differently.";
    // Models sometimes wrap the object in prose or code fences.
    let json = answer
        .find('{')
        .zip(answer.rfind('}'))
        .and_then(|(start, end)| answer.get(start..=end))
        .ok_or_else(|| Error::upstream(UNUSABLE))?;
    let draft: Draft = serde_json::from_str(json).map_err(|_| Error::upstream(UNUSABLE))?;
    let mut spec = CommandSpec {
        name: draft.name,
        description: draft.description,
        kind: CommandKind::Prompt,
        prompt: Some(draft.instructions),
        webhook_url: None,
        context: CommandContext::parse(&draft.context).unwrap_or(CommandContext::None),
        input_description: draft.input_description,
        admin_only: draft.admin_only,
        private_reply: draft.private_reply,
    };
    validate_custom_command(&mut spec).map_err(|_| Error::upstream(UNUSABLE))?;
    if existing
        .iter()
        .any(|command| command.spec.name == spec.name)
    {
        return Err(Error::upstream(
            "The AI picked a name you already use. Name the command in your description.",
        ));
    }
    Ok(spec)
}

fn command_id(form: &Fields) -> Result<i64> {
    form.get("id")
        .and_then(|id| id.parse().ok())
        .ok_or_else(|| Error::bad("Reload Settings and try again."))
}

fn command_spec(form: &mut Fields) -> Result<CommandSpec> {
    let mut text = |key: &str| form.remove(key).unwrap_or_default();
    let kind =
        CommandKind::parse(&text("kind")).ok_or_else(|| Error::bad("Choose who answers."))?;
    let context = CommandContext::parse(&text("context"))
        .ok_or_else(|| Error::bad("Choose what the command can read."))?;
    Ok(CommandSpec {
        name: text("name"),
        description: text("description"),
        kind,
        prompt: Some(text("prompt")),
        webhook_url: Some(text("webhookUrl")),
        context,
        input_description: Some(text("inputDescription")),
        admin_only: text("adminOnly") == "on",
        private_reply: text("privateReply") == "on",
    })
}

fn command_error(error: store::Error) -> Error {
    match error {
        store::Error::Duplicate(message) | store::Error::Invalid(message) => Error::bad(message),
        store::Error::NotFound(message) => Error::new(StatusCode::NOT_FOUND, message),
        error => error.into(),
    }
}

// Templates pass loop values and borrowed fields alike.
fn context_label(context: impl std::borrow::Borrow<CommandContext>) -> &'static str {
    match context.borrow() {
        CommandContext::None => "Nothing",
        CommandContext::Meeting => "A meeting's notes and transcript",
        CommandContext::ActionItems => "Open action items",
    }
}

fn take_key(form: &mut Fields) -> Result<String> {
    form.remove("key")
        .filter(|key| !js_trim(key).is_empty())
        .ok_or_else(|| Error::bad("Enter a new API key."))
}

fn service_feedback(path: &str, action: &str) -> Option<(&'static str, &'static str)> {
    Some(match (path, action) {
        ("bot", "start") => ("bot-start", "Bot start requested."),
        ("bot", "restart") => ("bot-restart", "Bot restart requested."),
        ("bot", "stop") => ("bot-stop", "Bot stop requested."),
        ("sidecar", "start") => (
            "sidecar-start",
            "Local transcription service start requested.",
        ),
        ("sidecar", "restart") => (
            "sidecar-restart",
            "Local transcription service restart requested.",
        ),
        ("sidecar", "stop") => (
            "sidecar-stop",
            "Local transcription service stop requested.",
        ),
        ("updates", "check") => ("updates-check", "Checked GitHub for a new release."),
        _ => return None,
    })
}

fn saved_feedback(saved: &str) -> Option<Feedback> {
    let (section, message) = if let Some((path, action)) = saved.split_once('-') {
        let (_, message) = service_feedback(path, action)?;
        (Section::from_path(path)?, message)
    } else {
        let section = Section::from_path(saved).filter(|section| section.slug() == saved)?;
        (section, section.saved())
    };
    Some(Feedback {
        section: Some(section),
        message: message.into(),
        ..Feedback::default()
    })
}

// Service errors can contain remote URLs or credentials. Show only known local validation text.
fn service_error(error: Error, fallback: &'static str) -> Error {
    if error.status == StatusCode::BAD_REQUEST && error.body.get("sidecar").is_none() {
        error
    } else {
        Error::new(error.status, fallback)
    }
}

fn guild_patch(
    section: Section,
    action: &str,
    mut form: Fields,
    current: &GuildConfig,
) -> Result<Map<String, Value>> {
    let mut patch = Map::new();
    let mut field = |name: &str| form.remove(name).map(|string| js_trim(&string).to_owned());
    let mut changed = |name: &str, value: Option<String>, previous: Option<&str>| {
        if let Some(value) = value.filter(|value| Some(value.as_str()) != previous) {
            patch.insert(name.into(), value.into());
        }
    };
    match (section, action) {
        (Section::Notes, "restore") => {
            patch.insert("summaryPrompt".into(), Value::Null);
        }
        (Section::Notes, "prompt") => {
            patch.insert(
                "summaryPrompt".into(),
                field("summaryPrompt").unwrap_or_default().into(),
            );
        }
        (Section::Notes, "" | "provider-key") => {
            let provider = field("provider");
            let previous = current.summarizer_provider.as_deref();
            let provider_changed = provider
                .as_deref()
                .is_some_and(|name| Some(name) != previous);
            let primary = provider.as_deref().or(previous);
            let previous_model = current.summarizer_model.as_deref();
            let model = field("model").filter(|value| !value.is_empty());
            let fallback = field("fallbackProvider");
            let previous_fallback = current.summarizer_fallback_provider.as_deref();
            let previous_backup = current.summarizer_fallback_model.as_deref();
            let backup = field("fallbackModel");
            let model = if provider_changed {
                model
                    .filter(|name| Some(name.as_str()) != previous_model)
                    .or_else(|| primary.and_then(default_model).map(str::to_owned))
            } else {
                model
            };
            changed("model", model, previous_model);
            changed(
                "summary_language",
                field("summary_language"),
                current.summary_language.as_deref(),
            );
            if let Some(fallback) = fallback {
                let none = fallback == "none" || fallback.is_empty();
                if !none && Some(fallback.as_str()) == primary {
                    if provider_changed && Some(fallback.as_str()) == previous_fallback {
                        patch.insert("fallbackProvider".into(), Value::Null);
                    } else {
                        return Err(Error::bad(
                            "Choose a fallback provider different from the primary provider.",
                        ));
                    }
                } else if Some(fallback.as_str()) != previous_fallback {
                    patch.insert("fallbackProvider".into(), fallback.into());
                    if !none
                        && let Some(model) = backup.filter(|model| {
                            Some(model.as_str()) != previous_backup && !model.is_empty()
                        })
                    {
                        patch.insert("fallbackModel".into(), model.into());
                    }
                } else if let Some(model) = backup
                    .filter(|model| !model.is_empty() && Some(model.as_str()) != previous_backup)
                {
                    patch.insert("fallbackModel".into(), model.into());
                }
            } else if provider_changed && primary == previous_fallback {
                patch.insert("fallbackProvider".into(), Value::Null);
            }
            if provider_changed {
                patch.insert("provider".into(), provider.unwrap().into());
            }
        }
        (Section::Transcription, "" | "provider-key") => {
            let provider = field("sttProvider");
            let previous = current.stt_provider.as_deref();
            let active = provider.as_deref().or(previous);
            if active == Some("openai") {
                let model = field("sttModel").or_else(|| {
                    (active != previous && current.stt_model.is_none())
                        .then(|| stt_client::STT_PROVIDERS[1].models[0].to_owned())
                });
                changed("sttModel", model, current.stt_model.as_deref());
            }
            changed("language", field("language"), current.language.as_deref());
            changed("sttProvider", provider, previous);
        }
        (Section::Delivery, "") => {
            if let Some(channel) = field("notesChannelId") {
                patch.insert(
                    "notesChannelId".into(),
                    if channel.is_empty() {
                        Value::Null
                    } else {
                        channel.into()
                    },
                );
            }
            patch.insert(
                "useThread".into(),
                (field("useThread").as_deref() == Some("on")).into(),
            );
        }
        (Section::Recording, "") => {
            patch.insert(
                "autoJoin".into(),
                (field("autoJoin").as_deref() == Some("on")).into(),
            );
            let mut skipped = form
                .keys()
                .filter_map(|name| name.strip_prefix("skip-"))
                .collect::<Vec<_>>();
            skipped.sort_unstable();
            patch.insert("autoJoinExcludedChannels".into(), skipped.into());
        }
        _ => return Err(Error::bad("Unknown settings action.")),
    }
    Ok(patch)
}

fn default_model(provider: &str) -> Option<&'static str> {
    DEFAULT_MODELS
        .iter()
        .find_map(|&(name, model)| (name == provider).then_some(model))
}

fn known_models(provider: &str) -> &'static [&'static str] {
    CURATED_MODELS
        .iter()
        .find_map(|&(name, models)| (name == provider).then_some(models))
        .unwrap_or_default()
}

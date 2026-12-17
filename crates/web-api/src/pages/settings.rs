//! Instance settings and configuration for the selected Discord server.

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
use setup::javascript::js_trim;
use store::{
    config::GuildConfig,
    secrets::{CONNECTION_SETTINGS, PROVIDER_SECRETS},
};
use summarizers::{CURATED_MODELS, Catalog, DEFAULT_MODELS};

use super::{Shell, is_htmx, render};
use crate::{
    AppState, Channel, Error, Result,
    request::query,
    system::{self, SystemStatus},
    updates::{self, Frequency},
};

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/settings", get(page))
        .route("/settings/{section}", get(refresh).post(save))
        .route("/settings/models/{provider}", get(models))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Section {
    Connection,
    Notes,
    Transcription,
    Keys,
    Delivery,
    Recording,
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
}

struct View {
    section: Section,
    update_frequency: Frequency,
    update_status: updates::Status,
    /// When the last check finished, in the viewer's time zone.
    update_checked: Option<String>,
    update_available: Option<updates::Release>,
    sys: SystemStatus,
    cfg: Option<GuildConfig>,
    config_error: bool,
    channels: Vec<Channel>,
    feedback: Feedback,
}

impl View {
    async fn load(
        state: &AppState,
        shell: &Shell,
        section: Section,
        feedback: Feedback,
    ) -> Result<Self> {
        let mut cfg = None;
        let mut config_error = false;
        let mut channels = Vec::new();
        let update_status = state.updates.status();
        if section.guild_scoped()
            && let Some(guild) = shell.guild()
        {
            match system::read_guild_config(state, guild.id.clone()).await {
                Ok(config) => {
                    if section == Section::Delivery {
                        channels = system::guild_text_channels(state, &guild.id);
                    }
                    cfg = Some(config);
                }
                Err(_) => config_error = true,
            }
        }
        Ok(Self {
            section,
            update_frequency: state.updates.frequency(),
            update_checked: update_status
                .checked_at
                .as_deref()
                .map(|iso| shell.clock.date_time(iso)),
            update_status,
            update_available: state.updates.available(),
            sys: system::system_status(state)?,
            cfg,
            config_error,
            channels,
            feedback,
        })
    }

    fn show(&self, slug: &str) -> bool {
        self.section.slug() == slug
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
        Ok((saved, _)) if !fragment => {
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
                        service_error(error, "Sidecar action failed. Check the service logs.")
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
                        *id == "openai" && !stt_client::stt_provider_ready(id, &env.stt()).ok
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
        ("sidecar", "start") => ("sidecar-start", "Sidecar start requested."),
        ("sidecar", "restart") => ("sidecar-restart", "Sidecar restart requested."),
        ("sidecar", "stop") => ("sidecar-stop", "Sidecar stop requested."),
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
            if active == Some("sidecar") {
                changed(
                    "whisperModel",
                    field("whisperModel"),
                    current.whisper_model.as_deref(),
                );
            } else if active == Some("openai") {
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

fn provider_name(provider: &str) -> &str {
    match provider {
        "gemini" => "Gemini",
        "openai" => "OpenAI",
        "ollama" => "Ollama",
        "opencode" => "OpenCode",
        "openrouter" => "OpenRouter",
        _ => provider,
    }
}

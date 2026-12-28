use std::time::Duration;

use serde_json::json;
use stt_client::{
    Languages, LocalModel, ModelStatus, list_model_status, local_model, local_models,
};

use super::*;
use crate::{
    SidecarControl,
    ollama_pull::{self, Pull},
};

const LOCAL_REQUIRED: &str =
    "Save the local transcription service as your mode before managing its models.";
const OLLAMA_REQUIRED: &str = "Save Ollama as a notes provider before pulling a model.";

pub(super) struct LocalModels {
    pub(super) guild: String,
    pub(super) warning: Option<String>,
    pub(super) unavailable: Option<String>,
    pub(super) idle: bool,
    pub(super) polling: bool,
    pub(super) groups: [ModelGroup; 3],
}

pub(super) struct ModelGroup {
    pub(super) label: &'static str,
    pub(super) rows: Vec<ModelRow>,
}

pub(super) struct ModelRow {
    pub(super) info: &'static LocalModel,
    pub(super) selected: bool,
    status: Option<ModelStatus>,
}

impl ModelRow {
    pub(super) fn downloaded(&self) -> bool {
        self.status.as_ref().is_some_and(|status| status.downloaded)
    }

    pub(super) fn downloading(&self) -> bool {
        self.status.as_ref().is_some_and(is_downloading)
    }

    pub(super) fn failed(&self) -> bool {
        self.status
            .as_ref()
            .is_some_and(|status| status.download.state == "failed")
    }

    pub(super) fn error(&self) -> &str {
        self.status
            .as_ref()
            .and_then(|status| status.download.error.as_deref())
            .unwrap_or("Try downloading the model again.")
    }

    pub(super) fn progress(&self) -> Option<u8> {
        let ratio = self.status.as_ref()?.download.progress?;
        Some((ratio.clamp(0.0, 1.0) * 100.0).round() as u8)
    }

    pub(super) fn language_codes(&self) -> Option<&[String]> {
        match &self.info.languages {
            Languages::Multilingual => None,
            Languages::Only(codes) => Some(codes),
        }
    }
}

impl LocalModels {
    pub(super) async fn load(state: &AppState, config: &GuildConfig, url: &str) -> Self {
        let service = managed_sidecar(state).map(SidecarControl::status);
        let idle = service
            .as_ref()
            .is_some_and(|status| status["state"] != "running");
        let (mut statuses, unavailable) = if idle {
            (Vec::new(), None)
        } else {
            match list_model_status(url).await {
                Ok((_, statuses)) => (statuses, None),
                Err(error) => (Vec::new(), Some(sidecar_error(state, error))),
            }
        };
        let polling = service.is_some_and(|status| status["state"] == "starting")
            || statuses.iter().any(is_downloading);
        let selected = config
            .whisper_model
            .as_deref()
            .filter(|id| !id.is_empty())
            .unwrap_or("small");
        let language = config.language.as_deref().unwrap_or("auto");
        let warning = local_model(selected)
            .filter(|model| !model.supports(language))
            .map(|model| {
                format!(
                    "{} does not support {}. Choose another model or spoken language.",
                    model.label,
                    language_name(language)
                )
            });
        let groups = [
            ("whisper", "Whisper"),
            ("moonshine", "Moonshine"),
            ("parakeet", "NVIDIA Parakeet"),
        ]
        .map(|(engine, label)| ModelGroup {
            label,
            rows: local_models()
                .iter()
                .filter(|model| model.engine == engine)
                .map(|info| ModelRow {
                    info,
                    selected: info.id == selected,
                    status: statuses
                        .iter()
                        .position(|status| status.id == info.id)
                        .map(|index| statuses.swap_remove(index)),
                })
                .collect(),
        });
        Self {
            guild: config.guild_id.clone(),
            warning,
            unavailable,
            idle,
            polling,
            groups,
        }
    }
}

pub(super) fn language_name(code: &str) -> &str {
    // The settings dropdown covers fewer languages than the local model catalog.
    summarizers::LANGUAGES
        .iter()
        .find(|lang| lang.code == code)
        .map_or_else(
            || match code {
                "ar" => "Arabic",
                "bg" => "Bulgarian",
                "cs" => "Czech",
                "da" => "Danish",
                "el" => "Greek",
                "et" => "Estonian",
                "fi" => "Finnish",
                "hr" => "Croatian",
                "hu" => "Hungarian",
                "lt" => "Lithuanian",
                "lv" => "Latvian",
                "mt" => "Maltese",
                "pl" => "Polish",
                "ro" => "Romanian",
                "sk" => "Slovak",
                "sl" => "Slovenian",
                "sv" => "Swedish",
                "tl" => "Tagalog",
                "uk" => "Ukrainian",
                "vi" => "Vietnamese",
                _ => code,
            },
            |lang| lang.name,
        )
}

pub(super) fn local_mode(config: &GuildConfig) -> bool {
    config.stt_provider.as_deref().unwrap_or("sidecar") == "sidecar"
}

pub(super) fn ollama_notes(config: &GuildConfig) -> bool {
    config.summarizer_provider.as_deref() == Some("ollama")
        || config.summarizer_fallback_provider.as_deref() == Some("ollama")
}

#[derive(Template)]
#[template(path = "settings/_local_models.html")]
struct LocalFragment {
    downloads: LocalModels,
    feedback: Feedback,
}

#[derive(Template)]
#[template(path = "settings/_ollama_pull.html")]
struct PullFragment<'a> {
    guild: &'a str,
    pull: Option<&'a Pull>,
    feedback: Feedback,
}

fn section(path: &str) -> Option<Section> {
    match path {
        "transcription" => Some(Section::Transcription),
        "notes" => Some(Section::Notes),
        _ => None,
    }
}

fn back(section: Section) -> Response {
    let anchor = if section == Section::Transcription {
        "local-models"
    } else {
        "ollama-pull"
    };
    private(Redirect::to(&format!("/settings?section={}#{anchor}", section.slug())).into_response())
}

pub(super) async fn status(
    State(state): State<AppState>,
    shell: Shell,
    Path(path): Path<String>,
    headers: HeaderMap,
) -> Result<Response> {
    if !shell.user.is_admin {
        return forbidden(shell);
    }
    let Some(section) = section(&path) else {
        return Ok(StatusCode::NOT_FOUND.into_response());
    };
    if !is_htmx(&headers) {
        return Ok(back(section));
    }
    let config = config(&state, &shell).await?;
    fragment(
        &state,
        &config,
        section,
        Feedback::default(),
        StatusCode::OK,
        None,
    )
    .await
}

pub(super) async fn save(
    State(state): State<AppState>,
    shell: Shell,
    Path(path): Path<String>,
    headers: HeaderMap,
    form: std::result::Result<Form<Fields>, FormRejection>,
) -> Result<Response> {
    if !shell.user.is_admin {
        return forbidden(shell);
    }
    let Some(section) = section(&path) else {
        return Ok(StatusCode::NOT_FOUND.into_response());
    };
    let mut feedback = Feedback {
        section: Some(section),
        ..Feedback::default()
    };
    let fragment_request = is_htmx(&headers);
    let mut event = None;
    let mut config = config(&state, &shell).await;
    let result = match &mut config {
        Ok(config) => {
            async {
                let Form(mut form) =
                    form.map_err(|_| Error::bad("Could not read the form. Please try again."))?;
                if form.get("guild") != Some(&config.guild_id) {
                    return Err(Error::bad(
                        "The selected server changed. Reload Settings before saving.",
                    ));
                }
                let action = form.remove("action").unwrap_or_default();
                let model = form.remove("model").unwrap_or_default();
                match section {
                    Section::Transcription if !local_mode(config) => {
                        Err(Error::bad(LOCAL_REQUIRED))
                    }
                    Section::Transcription => {
                        if fragment_request && managed_sidecar_idle(&state) {
                            event = Some("sidecar-model-action");
                        }
                        local_action(&state, config, &action, &model).await
                    }
                    Section::Notes if action == "pull" && ollama_notes(config) => {
                        ollama_pull::start(&state, model)?;
                        Ok("Model pull requested.")
                    }
                    Section::Notes => Err(Error::bad(OLLAMA_REQUIRED)),
                    _ => unreachable!(),
                }
            }
            .await
        }
        Err(error) => Err(Error::new(error.status, error.message())),
    };
    let status = match result {
        Ok(_) if !fragment_request => return Ok(back(section)),
        Ok(message) => {
            feedback.message = message.into();
            StatusCode::OK
        }
        Err(error) => {
            feedback.message = error.message().into();
            feedback.error = true;
            error.status
        }
    };
    if fragment_request && let Ok(config) = config {
        return fragment(&state, &config, section, feedback, status, event).await;
    }
    let view = View::load(&state, &shell, section, feedback).await?;
    Ok(private(
        (status, render(Settings { shell, view })?).into_response(),
    ))
}

async fn config(state: &AppState, shell: &Shell) -> Result<GuildConfig> {
    let guild = shell.guild().ok_or_else(|| Error::bad(NO_SERVER))?;
    system::read_guild_config(state, guild.id.clone())
        .await
        .map_err(|_| Error::failed(CONFIG_ERROR))
}

async fn fragment(
    state: &AppState,
    config: &GuildConfig,
    section: Section,
    feedback: Feedback,
    status: StatusCode,
    mut event: Option<&'static str>,
) -> Result<Response> {
    let response = match section {
        Section::Transcription if local_mode(config) => {
            let url = stt_url(state)?;
            render(LocalFragment {
                downloads: LocalModels::load(state, config, &url).await,
                feedback,
            })?
        }
        Section::Notes if ollama_notes(config) => {
            let pull = state.ollama_pull.lock().unwrap().clone();
            if status.is_success() && pull.as_ref().is_some_and(Pull::complete) {
                event = Some("ollama-models-changed");
            }
            render(PullFragment {
                guild: &config.guild_id,
                pull: pull.as_ref(),
                feedback,
            })?
        }
        Section::Transcription => render(Unavailable {
            id: "local-models",
            feedback,
        })?,
        Section::Notes => render(Unavailable {
            id: "ollama-pull",
            feedback,
        })?,
        _ => unreachable!(),
    };
    let mut response = private((status, response).into_response());
    if let Some(event) = event {
        response
            .headers_mut()
            .insert("hx-trigger", header::HeaderValue::from_static(event));
    }
    Ok(response)
}

#[derive(Template)]
#[template(
    source = r#"{% import "settings/_controls.html" as controls %}<div id="{{ id }}">{{ controls::notice(feedback.message, feedback.error) }}</div>"#,
    ext = "html"
)]
struct Unavailable {
    id: &'static str,
    feedback: Feedback,
}

async fn local_action(
    state: &AppState,
    config: &mut GuildConfig,
    action: &str,
    id: &str,
) -> Result<&'static str> {
    let model = local_model(id).ok_or_else(|| Error::bad("Choose a model from the list."))?;
    if !matches!(action, "download" | "remove" | "use") {
        return Err(Error::bad("Choose Download, Remove, or Use this model."));
    }
    let url = stt_url(state)?;
    let lease = if let Some(sidecar) = managed_sidecar(state) {
        Some(sidecar.lease().await.map_err(|_| {
            Error::upstream(
                "Could not start the local transcription service. Check the service logs.",
            )
        })?)
    } else {
        None
    };
    let upstream = |error| Error::upstream(sidecar_error(state, error));
    match action {
        "download" => {
            stt_client::download_model(&url, &model.id)
                .await
                .map_err(upstream)?;
            if let Some(lease) = lease {
                tokio::spawn(async move {
                    // Keep the process alive even if the admin closes the dashboard.
                    let _lease = lease;
                    wait_for_download(&url, &model.id, Duration::from_secs(2)).await;
                });
            }
            Ok("Model download requested.")
        }
        "remove" => {
            stt_client::delete_model(&url, id).await.map_err(upstream)?;
            Ok("Model removed.")
        }
        "use" => {
            let (_, statuses) = list_model_status(&url).await.map_err(upstream)?;
            if !statuses
                .iter()
                .any(|status| status.id == id && status.downloaded)
            {
                return Err(Error::bad("Download the model before selecting it."));
            }
            system::save_guild_config(state, config.guild_id.clone(), json!({"whisperModel": id}))
                .await?;
            config.whisper_model = Some(id.into());
            Ok("Local model selected.")
        }
        _ => unreachable!(),
    }
}

async fn wait_for_download(url: &str, id: &str, delay: Duration) {
    let mut failures = 0;
    loop {
        tokio::time::sleep(delay).await;
        match list_model_status(url).await {
            Ok((_, statuses)) => {
                if !statuses
                    .iter()
                    .any(|status| status.id == id && is_downloading(status))
                {
                    break;
                }
                failures = 0;
            }
            Err(_) => {
                failures += 1;
                if failures == 3 {
                    break;
                }
            }
        }
    }
}

fn is_downloading(status: &ModelStatus) -> bool {
    status.download.state == "downloading"
}

fn stt_url(state: &AppState) -> Result<String> {
    Ok(state
        .env
        .read()
        .map_err(|_| Error::internal())?
        .settings
        .stt_url
        .clone())
}

fn managed_sidecar(state: &AppState) -> Option<&dyn SidecarControl> {
    state.sidecar.as_deref().filter(|sidecar| sidecar.managed())
}

fn managed_sidecar_idle(state: &AppState) -> bool {
    managed_sidecar(state).is_some_and(|sidecar| sidecar.status()["state"] != "running")
}

fn sidecar_error(state: &AppState, error: String) -> String {
    if managed_sidecar(state).is_none() {
        format!("{error} The local transcription service is managed outside this dashboard.")
    } else {
        error
    }
}

#[cfg(test)]
mod tests {
    use axum::Json;
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    use super::*;

    #[tokio::test]
    async fn download_watcher_survives_two_consecutive_status_errors() {
        let calls = Arc::new(AtomicUsize::new(0));
        let app = Router::new().route(
            "/models",
            get({
                let calls = calls.clone();
                move || {
                    let attempt = calls.fetch_add(1, Ordering::Relaxed);
                    async move {
                        if matches!(attempt, 0 | 1 | 3 | 4) {
                            return (StatusCode::SERVICE_UNAVAILABLE, Json(json!({})));
                        }
                        let finished = attempt >= 5;
                        (
                            StatusCode::OK,
                            Json(json!({"active":null,"models":[{
                                "id":"small","downloaded":finished,
                                "download":{"state":if finished {"idle"} else {"downloading"}}
                            }]})),
                        )
                    }
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        tokio::time::timeout(
            Duration::from_secs(3),
            wait_for_download(&format!("http://{address}"), "small", Duration::ZERO),
        )
        .await
        .unwrap();
        assert_eq!(calls.load(Ordering::Relaxed), 6);
    }
}

use std::{collections::HashSet, sync::Arc};

use axum::{
    Extension, Json, Router,
    extract::{Path, RawQuery, State},
    http::header,
    middleware,
    response::{IntoResponse, Response},
    routing::{get, post},
};
use delivery::RenderMeta;
use serde_json::{Value, json};
use setup::javascript::{js_string, js_trim, js_truthy};
use store::{
    Meeting, Store,
    config::{GuildConfig, get_guild_config},
};
use stt_client::SttEnv;

use crate::{
    AppState, BotControl, Error, Reply, Result, audio_dir,
    auth::require_admin,
    pipeline_task,
    request::{integer_id, js_number, path_id, query},
};

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/meetings/{id}", axum::routing::delete(delete_meeting))
        .route("/meetings/{id}/merge", post(merge))
        .route_layer(middleware::from_fn(require_admin))
        .route("/guilds", get(guilds))
        .route("/guilds/{guild}/meetings", get(recent))
        .route("/guilds/{guild}/live", get(live))
        .route("/guilds/{guild}/live/{channel}/stop", post(stop))
        .route("/guilds/{guild}/stats", get(stats))
        .route("/guilds/{guild}/search", get(search))
        .route("/meetings/{id}", get(detail))
        .route("/meetings/{id}/export", get(export))
        .route("/meetings/{id}/retry", post(retry))
        .route("/guilds/{guild}/meetings/{id}/ask", post(ask))
}

#[derive(serde::Serialize)]
pub(crate) struct Guild {
    pub id: String,
    pub name: String,
}

/// Every server with stored data or a live bot connection, named from the bot cache first.
pub(crate) async fn guild_list(state: &AppState) -> Result<Vec<Guild>> {
    let cached = state.bot.as_ref().map_or_else(Vec::new, |bot| bot.guilds());
    state
        .db(move |db| {
            let names = db.get_guild_names()?;
            let mut seen = HashSet::new();
            Ok(db
                .list_guilds()?
                .into_iter()
                .map(|g| g.guild_id)
                .chain(cached.iter().map(|g| g.id.clone()))
                .filter(|id| seen.insert(id.clone()))
                .map(|id| {
                    let name = cached
                        .iter()
                        .find(|g| g.id == id)
                        .map(|g| g.name.as_str())
                        .filter(|n| !n.is_empty())
                        .or_else(|| names.get(&id).map(String::as_str).filter(|n| !n.is_empty()))
                        .unwrap_or(&id)
                        .to_owned();
                    Guild { id, name }
                })
                .collect())
        })
        .await
}

async fn guilds(State(state): State<AppState>) -> Reply {
    Ok(Json(json!(guild_list(&state).await?)))
}

async fn recent(State(state): State<AppState>, Path(guild): Path<String>) -> Reply {
    state
        .db(move |db| Ok(Json(json!(db.list_recent_rich(&guild, Some(100))?))))
        .await
}

async fn live(State(state): State<AppState>, Path(guild): Path<String>) -> Reply {
    let Some(bot) = state.bot.clone() else {
        return Ok(Json(json!({"live":[]})));
    };
    let sessions = bot.live_meetings();
    state
        .db(move |db| {
            let mut live = Vec::new();
            for meeting in sessions
                .into_iter()
                .filter(|meeting| meeting.guild_id == guild)
            {
                let members = if meeting.phase != "processing" {
                    bot.voice_members(&guild, &meeting.channel_id)
                        .into_iter()
                        .filter(|m| !m.bot)
                        .map(|m| json!({"id":m.id,"displayName":m.display_name}))
                        .collect::<Vec<_>>()
                } else {
                    Vec::new()
                };
                let attendees = if members.is_empty() {
                    db.list_attendees(meeting.meeting_id)?
                        .into_iter()
                        .map(|a| json!({"id":a.user_id,"displayName":a.display_name}))
                        .collect::<Vec<_>>()
                } else {
                    members
                };
                let mut payload = json!(meeting);
                payload["attendees"] = json!(attendees);
                live.push(payload);
            }
            Ok(Json(json!({"live":live})))
        })
        .await
}

async fn stop(
    State(state): State<AppState>,
    Path((guild, channel)): Path<(String, String)>,
) -> Reply {
    let bot = state
        .bot
        .as_ref()
        .ok_or_else(|| Error::bad("Live recording is not managed by this server."))?;
    let result = bot
        .stop_meeting(&guild, &channel)
        .await
        .map_err(Error::failed)?;
    if !js_truthy(&result["ok"]) {
        return Err(Error {
            status: axum::http::StatusCode::NOT_FOUND,
            body: result,
        });
    }
    Ok(Json(json!({"ok":true})))
}

async fn stats(State(state): State<AppState>, Path(guild): Path<String>) -> Reply {
    state
        .db(move |db| {
            Ok(Json(json!({
                "stats": db.guild_stats(&guild)?,
                "leaderboard": db.talk_time_leaderboard(&guild)?,
                "timeline": db.meetings_timeline(&guild, Some(30))?,
            })))
        })
        .await
}

async fn search(
    State(state): State<AppState>,
    Path(guild): Path<String>,
    RawQuery(raw): RawQuery,
) -> Reply {
    let q = query(raw.as_deref(), "q");
    let q = if q.is_null() {
        ""
    } else {
        q.as_str().ok_or_else(Error::internal)?
    };
    let q = js_trim(q).to_owned();
    if q.is_empty() {
        return Ok(Json(json!([])));
    }
    state
        .db(move |db| Ok(Json(json!(db.search_utterances(&guild, &q)?))))
        .await
}

fn missing() -> Error {
    Error::missing("meeting not found")
}

fn meeting_id(id: &str) -> Result<i64> {
    path_id(id).ok_or_else(missing)
}

fn get_meeting(db: &Store, id: i64) -> Result<Meeting> {
    db.get_meeting(id)?.ok_or_else(missing)
}

async fn detail(State(state): State<AppState>, Path(id): Path<String>) -> Reply {
    let id = meeting_id(&id)?;
    let data_dir = state.data_dir.clone();
    state
        .db(move |db| {
            let plan = pipeline::retry_plan(db, id, &data_dir).map_err(|_| Error::internal())?;
            let meeting = plan.meeting.ok_or_else(missing)?;
            Ok(Json(json!({
                "meeting": meeting,
                "summary": db.get_summary(id)?,
                "attendees": db.list_attendees(id)?,
                "utterances": db.list_utterances(id)?,
                "retry": {
                    "eligible": plan.ok,
                    "action": plan.action,
                    "reason": plan.reason,
                },
            })))
        })
        .await
}

async fn export(
    State(state): State<AppState>,
    Path(id): Path<String>,
    RawQuery(raw): RawQuery,
) -> Result<Response> {
    let id = meeting_id(&id)?;
    let markdown = query(raw.as_deref(), "format") == "md";
    state
        .db(move |db| {
            let meeting = get_meeting(db, id)?;
            let summary = db.get_summary(id)?;
            let attendees: Vec<_> = db
                .list_attendees(id)?
                .into_iter()
                .map(|a| a.display_name)
                .collect();
            let utterances = db.list_utterances(id)?;
            let started_at = meeting.started_at.as_deref().unwrap_or_default();
            let date: String = started_at.chars().take(10).collect();
            let ext = if markdown { "md" } else { "json" };
            let disposition = [(
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"meeting-{id}-{date}.{ext}\""),
            )];
            if !markdown {
                return Ok((disposition, Json(json!({
                "meeting":meeting,"summary":summary,"attendees":attendees,"utterances":utterances,
            }))).into_response());
            }

            let channel = meeting.channel_name.as_deref().unwrap_or_default();
            let title = summary
                .as_ref()
                .map(|s| &s.notes["title"])
                .filter(|t| js_truthy(t))
                .map(js_string)
                .unwrap_or_else(|| {
                    if channel.is_empty() {
                        "Meeting".into()
                    } else {
                        channel.into()
                    }
                });
            let mut lines = vec![format!("# {title} — {date}"), String::new()];
            if !attendees.is_empty() {
                let names = attendees
                    .iter()
                    .map(|a| a.as_deref().unwrap_or_default())
                    .collect::<Vec<_>>()
                    .join(", ");
                lines.extend([format!("**Attendees:** {names}"), String::new()]);
            }
            if let Some(summary) = summary.filter(|s| js_truthy(&s.notes)) {
                lines.extend([
                    delivery::render_notes(
                        &summary.notes,
                        summary.talktime.as_array().map_or(&[], Vec::as_slice),
                        RenderMeta {
                            channel_name: channel,
                            date: meeting.started_at.as_deref().unwrap_or("null"),
                        },
                    ),
                    String::new(),
                ]);
            }
            lines.extend(["## Full transcript".into(), String::new()]);
            for u in utterances {
                let seconds = u.content.start_ms.unwrap_or_default().div_euclid(1000);
                let mm = format!("{:0>2}", seconds.div_euclid(60));
                let ss = format!("{:0>2}", seconds % 60);
                let name = u.content.display_name.as_deref().unwrap_or("null");
                let text = u.content.text.as_deref().unwrap_or("null");
                lines.push(format!("**[{mm}:{ss}] {name}:** {text}"));
            }
            Ok((
                disposition,
                [(header::CONTENT_TYPE, "text/markdown; charset=utf-8")],
                lines.join("\n"),
            )
                .into_response())
        })
        .await
}

async fn delete_meeting(State(state): State<AppState>, Path(id): Path<String>) -> Reply {
    let id = meeting_id(&id)?;
    state
        .db(move |db| {
            get_meeting(db, id)?;
            db.delete_meeting(id)?;
            Ok(())
        })
        .await?;
    let _ = tokio::fs::remove_dir_all(audio_dir(&state.data_dir, id)).await;
    Ok(Json(json!({"ok":true})))
}

fn delivery_callback(
    bot: Arc<dyn BotControl>,
    meeting: Meeting,
    cfg: GuildConfig,
) -> Box<pipeline::Delivery<'static>> {
    let meeting = Arc::new(meeting);
    let cfg = Arc::new(cfg);
    Box::new(move |notes, talktime, _| {
        let (bot, meeting, cfg) = (bot.clone(), meeting.clone(), cfg.clone());
        Box::pin(async move {
            bot.deliver(&meeting, &cfg, notes, talktime)
                .await
                .map_err(pipeline::Error::new)
        })
    })
}

fn config(store: &Store, meeting: &Meeting) -> store::Result<GuildConfig> {
    match meeting.guild_id.as_deref() {
        Some(guild) => get_guild_config(store, guild),
        None => Ok(GuildConfig::default()),
    }
}

async fn retry(State(state): State<AppState>, Path(id): Path<String>) -> Reply {
    let id = meeting_id(&id)?;
    let runtime = tokio::runtime::Handle::current();
    pipeline_task(move || {
        let db = &state.store;
        let meeting = get_meeting(db, id)?;
        let deliver = match state
            .bot
            .filter(|bot| js_truthy(&bot.status()["connected"]))
        {
            Some(bot) => {
                let cfg = config(db, &meeting)?;
                Some(delivery_callback(bot, meeting, cfg))
            }
            None => None,
        };
        let (env, stt_url) = {
            let env = state.env.read().map_err(|_| Error::internal())?;
            (env.summarizers.clone(), env.settings.stt_url.clone())
        };
        let result = runtime
            .block_on(pipeline::retry_meeting(
                db,
                id,
                pipeline::RetryOptions {
                    data_dir: &state.data_dir,
                    env: &env,
                    stt_env: &SttEnv {
                        stt_url: Some(&stt_url),
                        openai_base_url: Some(&env.openai.base_url),
                        openai_api_key: env.openai.api_key.as_deref(),
                    },
                    deliver: deliver.as_deref(),
                },
            ))
            .map_err(|e| Error::failed(e.message))?;
        let mut payload = json!(result);
        if result.ok {
            payload["meeting"] = json!(db.get_meeting(id)?);
            Ok(Json(payload))
        } else {
            payload["error"] = json!(
                result
                    .reason
                    .filter(|r| !r.is_empty())
                    .as_deref()
                    .unwrap_or("Retry failed.")
            );
            Err(Error {
                status: axum::http::StatusCode::BAD_GATEWAY,
                body: payload,
            })
        }
    })
    .await
}

async fn merge(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Extension(body): Extension<Value>,
) -> Reply {
    let id = meeting_id(&id)?;
    let runtime = tokio::runtime::Handle::current();
    let data_dir = state.data_dir.clone();
    let merged = pipeline_task(move || {
        let db = &state.store;
        let target = get_meeting(db, id)?;
        let sources: Vec<_> = body["sourceIds"]
            .as_array()
            .into_iter()
            .flatten()
            .map(js_number)
            .filter(|n| *n != 0.0 && !n.is_nan() && integer_id(*n) != Some(id))
            .collect();
        if sources.is_empty() {
            return Err(Error::bad("sourceIds required"));
        }
        let mut ids = Vec::with_capacity(sources.len());
        for source in sources {
            let missing = || Error::missing(format!("meeting {source} not found"));
            let id = integer_id(source).ok_or_else(missing)?;
            let meeting = db.get_meeting(id)?.ok_or_else(missing)?;
            if meeting.guild_id != target.guild_id {
                return Err(Error::bad("meetings belong to different guilds"));
            }
            ids.push(id);
        }
        let cfg = config(db, &target)?;
        let env = state
            .env
            .read()
            .map_err(|_| Error::internal())?
            .summarizers
            .clone();
        let merged = db.merge_meetings(id, &ids)?;
        runtime.block_on(async {
            for &source in &merged {
                let _ = tokio::fs::remove_dir_all(audio_dir(&data_dir, source)).await;
            }
            if let Err(error) = pipeline::summarize_saved_transcript(db, id, &cfg, &env).await {
                db.set_meeting_status(id, "summary_failed", None)?;
                return Err(Error {
                    status: axum::http::StatusCode::BAD_GATEWAY,
                    body: json!({"error":error.message,"merged":merged}),
                });
            }
            Ok(merged)
        })
    })
    .await?;
    Ok(Json(json!({"ok":true,"merged":merged})))
}

async fn ask(
    State(state): State<AppState>,
    Path((_guild, id)): Path<(String, String)>,
    Extension(body): Extension<Value>,
) -> Reply {
    let id = meeting_id(&id)?;
    let (cfg, question, transcript, meta) = state
        .db(move |db| {
            let meeting = get_meeting(db, id)?;
            let question = if js_truthy(&body["question"]) {
                body["question"].as_str().ok_or_else(Error::internal)?
            } else {
                ""
            };
            let question = js_trim(question).to_owned();
            if question.is_empty() {
                return Err(Error::bad("question required"));
            }
            let cfg = config(db, &meeting)?;
            let transcript = db
                .list_utterances(id)?
                .iter()
                .map(|u| {
                    format!(
                        "{}: {}",
                        u.content.display_name.as_deref().unwrap_or("null"),
                        u.content.text.as_deref().unwrap_or("null"),
                    )
                })
                .collect::<Vec<_>>()
                .join("\n");
            let meta = summarizers::Meta {
                channel_name: meeting.channel_name.unwrap_or_default(),
                date: meeting.started_at.unwrap_or_default(),
                attendees: db
                    .list_attendees(id)?
                    .into_iter()
                    .map(|a| a.display_name.unwrap_or_default())
                    .collect(),
                ..Default::default()
            };
            let cfg = summarizers::Config {
                summarizer_provider: cfg.summarizer_provider.unwrap_or_default(),
                summarizer_model: cfg.summarizer_model,
                summarizer_fallback_provider: cfg.summarizer_fallback_provider,
                summarizer_fallback_model: cfg.summarizer_fallback_model,
            };
            Ok((cfg, question, transcript, meta))
        })
        .await?;
    let env = state
        .env
        .read()
        .map_err(|_| Error::internal())?
        .summarizers
        .clone();
    let answer = summarizers::ask_meeting(&cfg, &env, &question, &transcript, &meta)
        .await
        .map_err(|err| Error::upstream(err.message))?;
    Ok(Json(json!({"answer":answer})))
}

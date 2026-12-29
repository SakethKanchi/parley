use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex, MutexGuard},
};

use axum::{
    Extension, Json, Router,
    extract::{Path, RawQuery, State},
    http::{StatusCode, header},
    middleware,
    response::{IntoResponse, Response},
    routing::{get, post},
};
use delivery::RenderMeta;
use serde_json::{Value, json};
use setup::javascript::{js_string, js_trim, js_truthy};
use store::{
    Attendee, GuildStats, Meeting, RichMeeting, SearchHit, Store, Summary, TalkTime, Todo,
    TodoFilter, Utterance,
    config::{GuildConfig, get_guild_config},
};
use stt_client::SttEnv;

use crate::{
    AppState, BotControl, Error, Reply, Result, audio_dir,
    auth::require_admin,
    control::LiveMeeting,
    pipeline_task,
    request::{integer_id, js_number, path_id, query},
};

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/meetings/{id}", axum::routing::delete(delete_meeting))
        .route("/meetings/{id}/merge", post(merge))
        .route("/meetings/{id}/retry", post(retry))
        .route("/guilds/{guild}/live/{channel}/stop", post(stop))
        .route_layer(middleware::from_fn(require_admin))
        .route("/guilds", get(guilds))
        .route("/guilds/{guild}/meetings", get(recent))
        .route("/guilds/{guild}/live", get(live))
        .route("/guilds/{guild}/stats", get(stats))
        .route("/guilds/{guild}/search", get(search))
        .route("/meetings/{id}", get(detail))
        .route("/meetings/{id}/export", get(export))
        .route("/guilds/{guild}/meetings/{id}/ask", post(ask))
}

#[derive(serde::Serialize)]
pub struct Guild {
    pub id: String,
    pub name: String,
}

/// Every server with stored data or a live bot connection, named from the bot cache first.
pub async fn guild_list(state: &AppState) -> Result<Vec<Guild>> {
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

pub async fn recent_meetings(
    state: &AppState,
    guild: String,
    limit: Option<i64>,
) -> Result<Vec<RichMeeting>> {
    // SQLite's negative LIMIT keeps the full history for the dashboard.
    state
        .db(move |db| Ok(db.list_recent_rich(&guild, Some(limit.unwrap_or(-1)))?))
        .await
}

async fn recent(State(state): State<AppState>, Path(guild): Path<String>) -> Reply {
    Ok(Json(json!(
        recent_meetings(&state, guild, Some(100)).await?
    )))
}

#[derive(PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LiveAttendee {
    pub id: Option<String>,
    pub display_name: Option<String>,
}

#[derive(serde::Serialize)]
pub struct LiveSession {
    #[serde(flatten)]
    pub meeting: LiveMeeting,
    pub attendees: Vec<LiveAttendee>,
}

impl PartialEq for LiveSession {
    fn eq(&self, other: &Self) -> bool {
        let (a, b) = (&self.meeting, &other.meeting);
        a.meeting_id == b.meeting_id
            && a.guild_id == b.guild_id
            && a.channel_id == b.channel_id
            && a.channel_name == b.channel_name
            && a.phase == b.phase
            && a.started_at == b.started_at
            && a.stopped_at == b.stopped_at
            && self.attendees == other.attendees
    }
}

impl LiveSession {
    pub(crate) fn attendee_names(&self) -> impl Iterator<Item = &str> {
        self.attendees
            .iter()
            .filter_map(|attendee| attendee.display_name.as_deref())
            .filter(|name| !name.trim().is_empty())
    }

    pub(crate) fn is_recording(&self) -> bool {
        self.meeting.phase == "recording"
    }
}

pub fn is_recording(state: &AppState, guild: &str) -> bool {
    state.bot.as_ref().is_some_and(|bot| {
        bot.live_meetings()
            .iter()
            .any(|meeting| meeting.guild_id == guild && meeting.phase == "recording")
    })
}

pub async fn live_sessions(state: &AppState, guild: &str) -> Result<Vec<LiveSession>> {
    let Some(bot) = state.bot.as_ref() else {
        return Ok(Vec::new());
    };
    let mut sessions = bot.live_meetings();
    sessions.retain(|meeting| meeting.guild_id == guild);
    if sessions.is_empty() {
        return Ok(Vec::new());
    }
    let bot = bot.clone();
    state
        .db(move |db| {
            sessions
                .into_iter()
                .map(|meeting| {
                    let mut attendees = if meeting.phase != "processing" {
                        bot.voice_members(&meeting.guild_id, &meeting.channel_id)
                            .into_iter()
                            .filter(|m| !m.bot)
                            .map(|m| LiveAttendee {
                                id: Some(m.id),
                                display_name: Some(m.display_name),
                            })
                            .collect::<Vec<_>>()
                    } else {
                        Vec::new()
                    };
                    if attendees.is_empty() {
                        attendees = db
                            .list_attendees(meeting.meeting_id)?
                            .into_iter()
                            .map(|a| LiveAttendee {
                                id: a.user_id,
                                display_name: a.display_name,
                            })
                            .collect();
                    }
                    Ok(LiveSession { meeting, attendees })
                })
                .collect()
        })
        .await
}

async fn live(State(state): State<AppState>, Path(guild): Path<String>) -> Reply {
    Ok(Json(json!({"live": live_sessions(&state, &guild).await?})))
}

async fn stop(
    State(state): State<AppState>,
    Path((guild, channel)): Path<(String, String)>,
) -> Reply {
    stop_recording(&state, &guild, &channel, None).await?;
    Ok(Json(json!({"ok":true})))
}

pub async fn stop_recording(
    state: &AppState,
    guild: &str,
    channel: &str,
    meeting: Option<i64>,
) -> Result<()> {
    let bot = state
        .bot
        .as_ref()
        .ok_or_else(|| Error::bad("Live recording is not managed by this server."))?;
    let result = bot
        .stop_meeting(guild, channel, meeting)
        .await
        .map_err(Error::failed)?;
    if !js_truthy(&result["ok"]) {
        return Err(Error {
            status: axum::http::StatusCode::NOT_FOUND,
            body: result,
        });
    }
    Ok(())
}

pub struct GuildAnalytics {
    pub stats: GuildStats,
    pub leaderboard: Vec<TalkTime>,
}

pub fn guild_analytics(db: &Store, guild: &str) -> store::Result<GuildAnalytics> {
    Ok(GuildAnalytics {
        stats: db.guild_stats(guild)?,
        leaderboard: db.talk_time_leaderboard(guild)?,
    })
}

async fn stats(State(state): State<AppState>, Path(guild): Path<String>) -> Reply {
    state
        .db(move |db| {
            let GuildAnalytics { stats, leaderboard } = guild_analytics(db, &guild)?;
            Ok(Json(json!({
                "stats": stats,
                "leaderboard": leaderboard,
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
    Ok(Json(json!(
        search_transcripts(&state, guild, js_trim(q).to_owned(), false).await?
    )))
}

pub async fn search_transcripts(
    state: &AppState,
    guild: String,
    query: String,
    highlight: bool,
) -> Result<Vec<SearchHit>> {
    if query.is_empty() {
        return Ok(Vec::new());
    }
    state
        .db(move |db| {
            Ok(if highlight {
                db.search_utterances_with_highlights(&guild, &query)?
            } else {
                db.search_utterances(&guild, &query)?
            })
        })
        .await
}

fn missing() -> Error {
    Error::missing("meeting not found")
}

pub(crate) fn meeting_id(id: &str) -> Result<i64> {
    path_id(id).ok_or_else(missing)
}

fn get_meeting(db: &Store, id: i64) -> Result<Meeting> {
    db.get_meeting(id)?.ok_or_else(missing)
}

#[derive(serde::Serialize)]
pub struct MeetingDetail {
    pub meeting: Meeting,
    pub summary: Option<Summary>,
    pub attendees: Vec<Attendee>,
    pub utterances: Vec<Utterance>,
    pub retry: MeetingRetry,
}

#[derive(serde::Serialize)]
pub struct MeetingRetry {
    pub eligible: bool,
    pub action: pipeline::RetryAction,
    pub reason: Option<&'static str>,
}

async fn detail(State(state): State<AppState>, Path(id): Path<String>) -> Reply {
    Ok(Json(json!(meeting_detail(&state, meeting_id(&id)?).await?)))
}

pub async fn meeting_detail(state: &AppState, id: i64) -> Result<MeetingDetail> {
    let data_dir = state.data_dir.clone();
    state
        .db(move |db| {
            let plan = pipeline::retry_plan(db, id, &data_dir).map_err(|_| Error::internal())?;
            Ok(MeetingDetail {
                meeting: plan.meeting.ok_or_else(missing)?,
                summary: db.get_summary(id)?,
                attendees: db.list_attendees(id)?,
                utterances: db.list_utterances(id)?,
                retry: MeetingRetry {
                    eligible: plan.ok,
                    action: plan.action,
                    reason: plan.reason,
                },
            })
        })
        .await
}

pub fn meeting_action_items(db: &Store, guild: &str, id: i64) -> Result<Vec<Todo>> {
    let mut todos = db.list_todos(guild, TodoFilter::default())?;
    todos.retain(|todo| todo.meeting_id == Some(id));
    todos.reverse();
    Ok(todos)
}

async fn export(
    State(state): State<AppState>,
    Path(id): Path<String>,
    RawQuery(raw): RawQuery,
) -> Result<Response> {
    let markdown = query(raw.as_deref(), "format") == "md";
    download(&state, meeting_id(&id)?, markdown).await
}

struct MeetingExport {
    meeting: Meeting,
    summary: Option<Summary>,
    attendees: Vec<Option<String>>,
    utterances: Vec<Utterance>,
}

impl MeetingExport {
    fn load(db: &Store, id: i64) -> Result<Self> {
        Ok(Self {
            meeting: get_meeting(db, id)?,
            summary: db.get_summary(id)?,
            attendees: db
                .list_attendees(id)?
                .into_iter()
                .map(|a| a.display_name)
                .collect(),
            utterances: db.list_utterances(id)?,
        })
    }
}

pub async fn download(state: &AppState, id: i64, markdown: bool) -> Result<Response> {
    state
        .db(move |db| {
            let MeetingExport {
                meeting,
                summary,
                attendees,
                utterances,
            } = MeetingExport::load(db, id)?;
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

pub async fn download_markdown(state: &AppState, id: i64) -> Result<axum::body::Bytes> {
    let markdown = download(state, id, true).await?;
    axum::body::to_bytes(markdown.into_body(), usize::MAX)
        .await
        .map_err(|_| Error::internal())
}

async fn delete_meeting(State(state): State<AppState>, Path(id): Path<String>) -> Reply {
    remove_meeting(&state, meeting_id(&id)?).await?;
    Ok(Json(json!({"ok":true})))
}

pub async fn remove_dashboard_meeting(state: &AppState, id: i64) -> Result<()> {
    remove_meeting(state, id).await
}

pub async fn remove_meeting(state: &AppState, id: i64) -> Result<()> {
    let shared = state.clone();
    state
        .db(move |db| {
            let merging = active_api_merges(&shared);
            check_api_merge(&merging, id)?;
            get_meeting(db, id)?;
            db.delete_meeting(id)?;
            retry_failures(&shared).remove(&id);
            Ok(())
        })
        .await?;
    let _ = tokio::fs::remove_dir_all(audio_dir(&state.data_dir, id)).await;
    Ok(())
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
    let (result, meeting) = retry_recording(state, meeting_id(&id)?).await?;
    let mut payload = json!(result);
    payload["meeting"] = json!(meeting);
    Ok(Json(payload))
}

struct Retrying(Arc<Mutex<HashSet<i64>>>, i64);

impl Retrying {
    fn claim(state: &AppState, id: i64) -> Result<Self> {
        let mut running = state.retrying.lock().unwrap_or_else(|e| e.into_inner());
        if !running.insert(id) {
            return Err(Error::new(
                StatusCode::CONFLICT,
                "This meeting is still being recorded or processed.",
            ));
        }
        Ok(Self(state.retrying.clone(), id))
    }
}

impl Drop for Retrying {
    fn drop(&mut self) {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.1);
    }
}

/// Meeting ids a dashboard retry is reprocessing now.
pub(crate) fn retrying(state: &AppState) -> HashSet<i64> {
    state
        .retrying
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

pub fn is_reprocessing(state: &AppState, id: i64) -> bool {
    state
        .retrying
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains(&id)
}

fn retry_failures(state: &AppState) -> MutexGuard<'_, HashMap<i64, &'static str>> {
    state
        .retry_failures
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

pub fn retry_failure(state: &AppState, id: i64) -> Option<&'static str> {
    retry_failures(state).get(&id).copied()
}

pub async fn start_retry(state: AppState, id: i64) -> Result<()> {
    let shared = state.clone();
    state
        .db(move |db| {
            let claim = Retrying::claim(&shared, id)?;
            let merging = active_api_merges(&shared);
            check_api_merge(&merging, id)?;
            let plan =
                pipeline::retry_plan(db, id, &shared.data_dir).map_err(|_| Error::internal())?;
            let meeting = plan.meeting.as_ref().ok_or_else(missing)?;
            if meeting.is_active() {
                return Err(store::Error::MeetingBusy.into());
            }
            if !plan.ok {
                return Err(Error::upstream(plan.reason.unwrap_or("Retry failed.")));
            }
            let context = RetryContext::load(&shared, db, id)?;
            let cfg = summarizer_config(config(db, meeting)?);
            summarizers::get_summarizer(&cfg, &context.env)
                .map_err(|error| Error::upstream(error.message))?;
            if !db.claim_meeting_retry(meeting)? {
                return Err(store::Error::MeetingBusy.into());
            }
            drop(merging);
            retry_failures(&shared).remove(&id);
            // Start the worker from the blocking preflight so a disconnected request cannot strand the claim.
            tokio::spawn(finish_dashboard_retry(shared, id, claim, plan, context));
            Ok(())
        })
        .await
}

async fn finish_dashboard_retry(
    state: AppState,
    id: i64,
    _claim: Retrying,
    plan: pipeline::RetryPlan,
    context: RetryContext,
) {
    let action = plan.action;
    let runtime = tokio::runtime::Handle::current();
    let shared = state.clone();
    let result = pipeline_task(move || {
        runtime
            .block_on(context.run(&shared, id, Some(plan)))
            .map_err(|error| Error::failed(error.message))
    })
    .await;
    match result {
        Ok(result) if result.ok => return,
        Ok(result) if result.reason.as_deref() == Some(pipeline::RETRY_FOUND_NO_SPEECH) => {
            retry_failures(&state).insert(id, pipeline::RETRY_FOUND_NO_SPEECH);
            return;
        }
        Ok(result) => {
            // Provider error bodies may contain credentials. Log the failed stage, not the body.
            eprintln!(
                "[web] Retry for meeting {id} failed with status {:?}",
                result.status
            );
        }
        Err(error) => eprintln!("[web] Retry for meeting {id} failed: {:?}", error.message()),
    }
    let message = match action {
        pipeline::RetryAction::Retranscribe => {
            "Could not retry transcription. Check the saved audio and transcription settings."
        }
        _ => "Could not retry summary. Check the notes provider settings.",
    };
    retry_failures(&state).insert(id, message);
}

struct RetryContext {
    env: summarizers::Env,
    stt_url: String,
    deliver: Option<Box<pipeline::Delivery<'static>>>,
}

impl RetryContext {
    fn load(state: &AppState, db: &Store, id: i64) -> Result<Self> {
        let meeting = get_meeting(db, id)?;
        let deliver = match state
            .bot
            .as_ref()
            .filter(|bot| js_truthy(&bot.status()["connected"]))
        {
            Some(bot) => {
                let cfg = config(db, &meeting)?;
                Some(delivery_callback(bot.clone(), meeting, cfg))
            }
            None => None,
        };
        let env = state.env.read().map_err(|_| Error::internal())?;
        Ok(Self {
            env: env.summarizers.clone(),
            stt_url: env.settings.stt_url.clone(),
            deliver,
        })
    }

    async fn run(
        &self,
        state: &AppState,
        id: i64,
        plan: Option<pipeline::RetryPlan>,
    ) -> pipeline::Result<pipeline::RetryResult> {
        let opts = pipeline::RetryOptions {
            data_dir: &state.data_dir,
            env: &self.env,
            stt_env: &SttEnv {
                stt_url: Some(&self.stt_url),
                openai_base_url: Some(&self.env.openai.base_url),
                openai_api_key: self.env.openai.api_key.as_deref(),
                whisper_models_dir: Some(&state.whisper_models_dir),
            },
            deliver: self.deliver.as_deref(),
        };
        match plan {
            Some(plan) => pipeline::retry_claimed_meeting(&state.store, plan, opts).await,
            None => pipeline::retry_meeting(&state.store, id, opts).await,
        }
    }
}

async fn retry_recording(
    state: AppState,
    id: i64,
) -> Result<(pipeline::RetryResult, Option<Meeting>)> {
    let runtime = tokio::runtime::Handle::current();
    pipeline_task(move || {
        let context = RetryContext::load(&state, &state.store, id)?;
        let result = runtime
            .block_on(context.run(&state, id, None))
            .map_err(|e| Error::failed(e.message))?;
        if result.ok {
            retry_failures(&state).remove(&id);
            Ok((result, state.store.get_meeting(id)?))
        } else {
            let mut payload = json!(result);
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
    let sources = body["sourceIds"]
        .as_array()
        .into_iter()
        .flatten()
        .map(js_number)
        .filter(|n| *n != 0.0 && !n.is_nan())
        .map(|n| integer_id(n).ok_or_else(|| Error::missing(format!("meeting {n} not found"))))
        .collect();
    let merged = merge_recordings(state, id, sources).await?;
    Ok(Json(json!({"ok":true,"merged":merged})))
}

fn active_api_merges(state: &AppState) -> MutexGuard<'_, HashMap<i64, usize>> {
    state.api_merges.lock().unwrap_or_else(|e| e.into_inner())
}

fn check_api_merge(active: &HashMap<i64, usize>, id: i64) -> Result<()> {
    if active.contains_key(&id) {
        return Err(store::Error::MeetingBusy.into());
    }
    Ok(())
}

// Legacy API merges leave the status alone during regeneration. Deletes and dashboard writes
// still need to know a regeneration is active.
struct ApiMerge<'a>(&'a AppState, i64);

impl ApiMerge<'_> {
    fn begin(state: &AppState, id: i64) -> ApiMerge<'_> {
        *active_api_merges(state).entry(id).or_default() += 1;
        ApiMerge(state, id)
    }
}

impl Drop for ApiMerge<'_> {
    fn drop(&mut self) {
        let mut active = active_api_merges(self.0);
        let remaining = active.get_mut(&self.1).expect("merge was registered");
        *remaining -= 1;
        if *remaining == 0 {
            active.remove(&self.1);
        }
    }
}

async fn merge_recordings(state: AppState, id: i64, sources: Vec<Result<i64>>) -> Result<Vec<i64>> {
    let runtime = tokio::runtime::Handle::current();
    pipeline_task(move || {
        let _running = ApiMerge::begin(&state, id);
        let merged = merge_transcripts(&state, id, sources, false)?;
        let result = runtime.block_on(merged.regenerate(&state.store, &state.data_dir, id));
        if result.is_ok() {
            retry_failures(&state).remove(&id);
        }
        result
    })
    .await
}

pub async fn start_merge(state: AppState, id: i64, sources: Vec<Result<i64>>) -> Result<()> {
    let shared = state.clone();
    state
        .db(move |_| {
            let claim = Retrying::claim(&shared, id)?;
            let merged = merge_transcripts(&shared, id, sources, true)?;
            let mut failures = retry_failures(&shared);
            failures.remove(&id);
            for source in &merged.sources {
                failures.remove(source);
            }
            drop(failures);
            let runtime = tokio::runtime::Handle::current();
            // The transcript move has committed; provider work no longer needs the request.
            tokio::spawn(async move {
                let result = pipeline_task(move || {
                    let _claim = claim;
                    runtime.block_on(merged.regenerate(&shared.store, &shared.data_dir, id))
                })
                .await;
                if result.is_err() {
                    eprintln!("[web] Could not regenerate notes for merged meeting {id}");
                }
            });
            Ok(())
        })
        .await
}

/// Whether a retry could still transcribe the meeting's saved audio.
fn has_untranscribed_audio(state: &AppState, meeting: &Meeting) -> Result<bool> {
    if meeting.is_active() {
        return Err(store::Error::MeetingBusy.into());
    }
    Ok(meeting.transcription_complete != Some(1)
        && pipeline::has_saved_audio(&state.data_dir, meeting.id).map_err(|_| Error::internal())?)
}

struct MergedTranscripts {
    sources: Vec<i64>,
    cfg: GuildConfig,
    env: summarizers::Env,
    dashboard: bool,
}

fn merge_transcripts(
    state: &AppState,
    id: i64,
    mut sources: Vec<Result<i64>>,
    dashboard: bool,
) -> Result<MergedTranscripts> {
    let db = &state.store;
    let target = get_meeting(db, id)?;
    sources.retain(|source| source.as_ref().ok() != Some(&id));
    if sources.is_empty() {
        return Err(Error::bad("sourceIds required"));
    }
    let mut ids = Vec::with_capacity(sources.len());
    let mut meetings = Vec::with_capacity(sources.len());
    for source in sources {
        let source = source?;
        let missing = || Error::missing(format!("meeting {} not found", source as f64));
        let meeting = db.get_meeting(source)?.ok_or_else(missing)?;
        if meeting.guild_id != target.guild_id {
            return Err(Error::bad("meetings belong to different guilds"));
        }
        ids.push(source);
        meetings.push(meeting);
    }
    if has_untranscribed_audio(state, &target)? {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "Retry transcription before merging into this meeting. Retrying afterward could erase the merged transcript.",
        ));
    }
    for source in &meetings {
        if has_untranscribed_audio(state, source)? {
            let channel = source.channel_name.as_deref().unwrap_or("unknown channel");
            let date: String = source
                .started_at
                .iter()
                .flat_map(|at| at.chars())
                .take(10)
                .collect();
            return Err(Error::new(
                StatusCode::CONFLICT,
                format!(
                    "Retry transcription of meeting {} (#{channel}, {date}) before merging it. Merging now would delete saved audio that is not transcribed yet.",
                    source.id
                ),
            ));
        }
    }
    let cfg = config(db, &target)?;
    let env = state
        .env
        .read()
        .map_err(|_| Error::internal())?
        .summarizers
        .clone();
    // Held until the transcripts have moved, so no merge can take a meeting that another one
    // is still writing notes for.
    let merging = active_api_merges(state);
    for &source in &ids {
        check_api_merge(&merging, source)?;
    }
    let sources = if dashboard {
        check_api_merge(&merging, id)?;
        db.merge_meetings_and_claim(&target, &ids)
    } else {
        db.merge_meetings(id, &ids)
    }
    .map_err(|error| match error {
        store::Error::NotFound(_) => missing(),
        error => error.into(),
    })?;
    Ok(MergedTranscripts {
        sources,
        cfg,
        env,
        dashboard,
    })
}

impl MergedTranscripts {
    async fn regenerate(self, db: &Store, data_dir: &std::path::Path, id: i64) -> Result<Vec<i64>> {
        for &source in &self.sources {
            let _ = tokio::fs::remove_dir_all(audio_dir(data_dir, source)).await;
        }
        if let Err(error) = pipeline::summarize_saved_transcript(db, id, &self.cfg, &self.env).await
        {
            db.set_meeting_status(id, "summary_failed", None)?;
            return Err(Error {
                status: StatusCode::BAD_GATEWAY,
                body: json!({"error":error.message,"merged":self.sources}),
            });
        }
        if self.dashboard {
            db.set_meeting_status(id, "done", None)?;
        }
        Ok(self.sources)
    }
}

fn summarizer_config(cfg: GuildConfig) -> summarizers::Config {
    summarizers::Config {
        summarizer_provider: cfg
            .summarizer_provider
            .unwrap_or_else(|| "undefined".into()),
        summarizer_model: cfg.summarizer_model,
        summarizer_fallback_provider: cfg.summarizer_fallback_provider,
        summarizer_fallback_model: cfg.summarizer_fallback_model,
    }
}

async fn ask(
    State(state): State<AppState>,
    Path((_guild, id)): Path<(String, String)>,
    Extension(body): Extension<Value>,
) -> Reply {
    let id = meeting_id(&id)?;
    let question = if js_truthy(&body["question"]) {
        body["question"]
            .as_str()
            .map(str::to_owned)
            .ok_or_else(Error::internal)
    } else {
        Ok(String::new())
    };
    Ok(Json(
        json!({"answer": ask_recording(&state, id, question).await?}),
    ))
}

pub async fn ask_recording(state: &AppState, id: i64, question: Result<String>) -> Result<String> {
    let (cfg, question, transcript, meta) = state
        .db(move |db| {
            let meeting = get_meeting(db, id)?;
            let question = question?;
            let question = js_trim(&question).to_owned();
            if question.is_empty() {
                return Err(Error::bad("question required"));
            }
            let utterances = db.list_utterances(id)?;
            if utterances.is_empty() {
                return Err(Error::bad("No transcript is available for this meeting."));
            }
            let cfg = config(db, &meeting)?;
            let transcript = utterances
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
    summarizers::ask_meeting(&cfg, &env, &question, &transcript, &meta)
        .await
        .map_err(|err| Error::upstream(err.message))
}

//! The Meetings list at `/`.

use std::{
    cmp::Reverse,
    collections::{HashMap, HashSet},
};

use askama::Template;
use axum::{
    Router,
    extract::{Query, State, rejection::QueryRejection},
    http::{HeaderMap, HeaderValue, StatusCode, Uri},
    response::{IntoResponse, Response},
    routing::get,
};
use chrono::{DateTime, Utc};
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use serde_json::Value;
use store::{Meeting, RichMeeting};

use super::{
    Clock, Shell, duration,
    format::{meeting_title, named_meeting_title, parse_utc, talk_share},
    is_htmx,
    live::ordered_sessions,
    meeting::inline_error,
    offset, render,
};
use crate::{
    AppState, Error, Result,
    meetings::{LiveSession, recent_meetings},
};

const STALE_PROCESSING_MS: i64 = 60 * 60 * 1_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MeetingStatus {
    pub label: &'static str,
    pub active: bool,
    pub recording: bool,
    pub warning: bool,
}

impl MeetingStatus {
    pub fn pending(self) -> bool {
        self.active || self.label == "Processing"
    }
}

pub fn meeting_status(
    meeting: &Meeting,
    now: DateTime<Utc>,
    live_recording: Option<bool>,
    reprocessing: bool,
) -> MeetingStatus {
    let active = live_recording.is_some() || reprocessing;
    let recording = live_recording == Some(true);
    let (label, warning) = match meeting.status.as_str() {
        _ if recording => ("Recording", false),
        _ if active => ("Processing", false),
        "transcription_failed" => ("Transcription failed", true),
        "summary_failed" => ("Summary failed", true),
        // shortcut: detached work is inferred from a stale timestamp until the pipeline tracks it.
        "processing"
            if meeting
                .ended_at
                .as_deref()
                .or(meeting.started_at.as_deref())
                .and_then(parse_utc)
                .is_some_and(|time| (now - time).num_milliseconds() >= STALE_PROCESSING_MS) =>
        {
            ("Stuck processing", true)
        }
        "processing" => ("Processing", false),
        "recording" => ("Recording interrupted", true),
        "done" if meeting.transcription_complete == Some(0) => ("Transcription incomplete", true),
        "empty" => ("No speech recorded", false),
        _ => ("", false),
    };
    MeetingStatus {
        label,
        active,
        recording,
        warning,
    }
}

pub fn current_meeting_status(
    state: &AppState,
    meeting: &Meeting,
    now: DateTime<Utc>,
) -> MeetingStatus {
    let live = state.bot.as_ref().and_then(|bot| {
        bot.live_meetings()
            .into_iter()
            .find(|live| {
                live.meeting_id == meeting.id
                    && Some(live.guild_id.as_str()) == meeting.guild_id.as_deref()
            })
            .map(|live| live.phase == "recording")
    });
    meeting_status(
        meeting,
        now,
        live,
        crate::meetings::is_reprocessing(state, meeting.id),
    )
}

pub(super) fn routes() -> Router<AppState> {
    Router::new().route("/", get(meetings))
}

#[derive(serde::Deserialize)]
struct Filter {
    channel: Option<String>,
}

#[derive(Template)]
#[template(path = "meetings.html")]
struct MeetingsPage<'a> {
    shell: Shell,
    data: Option<MeetingsData>,
    next: &'a str,
    stop_error: Option<&'a str>,
}

#[derive(Default)]
struct MeetingsData {
    filters: Vec<ChannelFilter>,
    filtered: bool,
    recordings: Vec<Recording>,
    groups: Vec<DayGroup>,
}

struct ChannelFilter {
    current: bool,
    href: String,
    name: String,
}

struct DayGroup {
    label: &'static str,
    rows: Vec<MeetingRow>,
}

struct Recording {
    session: LiveSession,
    elapsed: String,
}

struct MeetingRow {
    id: i64,
    channel_name: Option<String>,
    title: String,
    summary: Option<String>,
    status: &'static str,
    warning: bool,
    failed: bool,
    retry: bool,
    duration: Option<String>,
    time: String,
    attendee_names: Vec<Option<String>>,
    talk_share: Vec<(String, f64)>,
    open_actions: i64,
    total_actions: i64,
}

impl MeetingRow {
    fn attendees(&self) -> impl Iterator<Item = &str> {
        self.attendee_names
            .iter()
            .filter_map(Option::as_deref)
            .filter(|name| !name.trim().is_empty())
    }
}

async fn meetings(
    shell: Shell,
    State(state): State<AppState>,
    uri: Uri,
    headers: HeaderMap,
    filter: std::result::Result<Query<Filter>, QueryRejection>,
) -> Result<Response> {
    let data = match (filter, shell.guild()) {
        (Err(error), _) => Err(Error::new(
            error.status(),
            "Could not read the channel filter.",
        )),
        (Ok(Query(filter)), Some(guild)) => {
            load(
                &state,
                &shell,
                &guild.id,
                filter
                    .channel
                    .as_deref()
                    .filter(|channel| !channel.is_empty()),
            )
            .await
        }
        (_, None) => Ok(MeetingsData::default()),
    };
    let (status, data) = match data {
        Ok(data) => (StatusCode::OK, Some(data)),
        Err(error) if is_htmx(&headers) => {
            let mut response = inline_error(Error::new(
                error.status,
                "Could not load meetings. Reload to try again.",
            ))?;
            for (header, value) in [
                ("hx-retarget", "#meeting-list-feedback"),
                ("hx-reswap", "innerHTML"),
                ("hx-reselect", "[role=alert]"),
            ] {
                response
                    .headers_mut()
                    .insert(header, HeaderValue::from_static(value));
            }
            return Ok(response);
        }
        Err(error) => (error.status, None),
    };
    let response = render(MeetingsPage {
        shell,
        data,
        next: uri.path_and_query().map_or("/", |uri| uri.as_str()),
        stop_error: None,
    })?;
    Ok((status, response).into_response())
}

pub(super) async fn render_stop_error(
    state: &AppState,
    mut shell: Shell,
    next: &str,
    channel: Option<&str>,
    error: &Error,
) -> Result<Response> {
    "/".clone_into(&mut shell.path);
    let data = match shell.guild() {
        Some(guild) => load(state, &shell, &guild.id, channel).await.ok(),
        None => None,
    };
    let response = render(MeetingsPage {
        shell,
        data,
        next,
        stop_error: Some(error.message()),
    })?;
    Ok((error.status, response).into_response())
}

async fn load(
    state: &AppState,
    shell: &Shell,
    guild: &str,
    filter: Option<&str>,
) -> Result<MeetingsData> {
    let sessions = ordered_sessions(state, guild).await?;
    let mut rows = recent_meetings(state, guild.to_owned(), None).await?;
    let filters = channel_filters(&rows, &sessions, filter);

    let reprocessing = crate::meetings::retrying(state);
    let mut active = HashMap::new();
    let mut recordings = Vec::new();
    for session in sessions {
        let is_recording = session.is_recording();
        active.insert(session.meeting.meeting_id, is_recording);
        if is_recording && filter.is_none_or(|channel| session.meeting.channel_id == channel) {
            let elapsed = offset(shell.clock.elapsed_ms(&session.meeting.started_at));
            recordings.push(Recording { session, elapsed });
        }
    }

    rows.retain(|row| {
        active.get(&row.meeting.id) != Some(&true)
            && filter.is_none_or(|channel| row.meeting.channel_id.as_deref() == Some(channel))
    });
    let retry = if shell.user.is_admin {
        retryable_meetings(state, &rows).await?
    } else {
        HashSet::new()
    };

    // The JSON API orders by ID, which can differ from start time for imported meetings.
    rows.sort_by_cached_key(|row| {
        Reverse((
            row.meeting.started_at.as_deref().and_then(parse_utc),
            row.meeting.id,
        ))
    });
    let mut groups = Vec::<DayGroup>::new();
    for row in rows {
        let label = shell
            .clock
            .day_group(row.meeting.started_at.as_deref().unwrap_or_default());
        let id = row.meeting.id;
        let row = meeting_row(
            row,
            &shell.clock,
            active.get(&id).copied(),
            reprocessing.contains(&id),
            retry.contains(&id),
        );
        if let Some(group) = groups.last_mut().filter(|group| group.label == label) {
            group.rows.push(row);
        } else {
            groups.push(DayGroup {
                label,
                rows: vec![row],
            });
        }
    }
    Ok(MeetingsData {
        filters,
        filtered: filter.is_some(),
        recordings,
        groups,
    })
}

fn channel_filters(
    rows: &[RichMeeting],
    sessions: &[LiveSession],
    filter: Option<&str>,
) -> Vec<ChannelFilter> {
    let mut names = HashMap::new();
    for session in sessions {
        names.insert(
            session.meeting.channel_id.as_str(),
            session.meeting.channel_name.as_str(),
        );
    }
    for row in rows {
        if let Some(id) = row.meeting.channel_id.as_deref() {
            names
                .entry(id)
                .or_insert(row.meeting.channel_name.as_deref().unwrap_or(id));
        }
    }
    let mut names: Vec<_> = names.into_iter().collect();
    names.sort_unstable_by_key(|&(id, name)| (name, id));
    names
        .into_iter()
        .map(|(id, name)| ChannelFilter {
            current: filter == Some(id),
            href: format!("/?channel={}", utf8_percent_encode(id, NON_ALPHANUMERIC)),
            name: name.into(),
        })
        .collect()
}

async fn retryable_meetings(state: &AppState, rows: &[RichMeeting]) -> Result<HashSet<i64>> {
    let candidates: Vec<_> = rows
        .iter()
        .filter(|row| {
            pipeline::RETRYABLE_STATUSES.contains(&row.meeting.status.as_str())
                || (row.meeting.status == "done" && row.meeting.transcription_complete == Some(0))
        })
        .map(|row| row.meeting.id)
        .collect();
    if candidates.is_empty() {
        return Ok(HashSet::new());
    }
    let data_dir = state.data_dir.clone();
    state
        .db(move |db| {
            let mut retry = HashSet::new();
            for id in candidates {
                if pipeline::retry_plan(db, id, &data_dir)
                    .map_err(|_| Error::internal())?
                    .ok
                {
                    retry.insert(id);
                }
            }
            Ok(retry)
        })
        .await
}

fn meeting_row(
    meeting: RichMeeting,
    clock: &Clock,
    live_recording: Option<bool>,
    reprocessing: bool,
    retry: bool,
) -> MeetingRow {
    let record = meeting.meeting;
    let started = record.started_at.as_deref().unwrap_or_default();
    let ended = record.ended_at.as_deref();
    let failed = pipeline::RETRYABLE_STATUSES.contains(&record.status.as_str());
    let status = meeting_status(&record, clock.now, live_recording, reprocessing);
    let start = parse_utc(started);
    let title = match meeting.title {
        Value::String(title) if !failed && named_meeting_title(Some(&title)).is_some() => title,
        _ => meeting_title(None, started, clock).into_owned(),
    };
    let summary = match meeting.tldr {
        Value::String(text) if !failed && !text.trim().is_empty() => Some(text),
        _ => None,
    };
    let length = start
        .zip(ended.and_then(parse_utc))
        .map(|(start, end)| duration((end - start).num_milliseconds()));
    let time = clock.short(started);
    MeetingRow {
        id: record.id,
        channel_name: record.channel_name,
        title,
        summary,
        status: status.label,
        warning: status.warning,
        failed,
        retry: retry && !status.active,
        duration: length,
        time,
        talk_share: talk_share(&meeting.talktime),
        attendee_names: meeting.attendee_names,
        open_actions: meeting.open_action_count,
        total_actions: meeting.action_count,
    }
}

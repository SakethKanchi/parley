use anyhow::Result;
use delivery::{DEFAULT_CHUNK_LIMIT, RenderMeta, chunk, render_notes};
use serde::ser::SerializeMap;
use serde::{Serialize, Serializer};
use serde_json::Value;
use serenity::all::ChannelId;
use store::{
    Attendee, Meeting, RecentMeeting, SearchHit, Store, Summary, Utterance, config::CONFIG_COLS,
};

use crate::meetings::MeetingSession;

pub(super) const JOIN_VOICE_FIRST: &str = "❌ Join a voice channel first.";
pub(super) const ALREADY_RECORDING: &str = "✅ Already recording this channel.";
pub(super) const OTHER_CHANNEL: &str = "❌ Already recording another channel in this server.";
pub(super) const RECORDING_STARTED: &str = "✅ Recording started.";
pub(super) const NOT_RECORDING_HERE: &str = "❌ I'm not recording here.";
pub(super) const STOPPED: &str = "✅ Stopped. Processing — notes will post shortly.";
pub(super) const NO_SUMMARY: &str = "❌ No summary found.";
pub(super) const NO_MEETING: &str = "❌ No meeting found.";

fn nullable(value: &Option<String>) -> &str {
    value.as_deref().unwrap_or("null")
}

fn history_lines(rows: &[RecentMeeting]) -> String {
    rows.iter()
        .map(|row| {
            let meeting = &row.meeting;
            format!(
                "#{} • {} • {} • {}",
                meeting.id,
                nullable(&meeting.channel_name),
                nullable(&meeting.started_at),
                meeting.status
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub(super) fn history(rows: &[RecentMeeting]) -> String {
    if rows.is_empty() {
        "No meetings yet.".into()
    } else {
        history_lines(rows)
    }
}

pub(super) fn status(active: &[MeetingSession], recent: &[RecentMeeting]) -> String {
    let mut text = if active.is_empty() {
        "🟢 Not currently recording.".into()
    } else {
        active
            .iter()
            .map(|session| {
                format!(
                    "🔴 Recording in <#{}> (meeting #{})",
                    session.channel_id, session.meeting_id
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
    };
    if !recent.is_empty() {
        text.push_str("\n\n**Recent meetings:**\n");
        text.push_str(&history_lines(recent));
    }
    text
}

pub(super) fn search(keyword: &str, hits: &[SearchHit]) -> String {
    if hits.is_empty() {
        return format!("No matches for \"{keyword}\".");
    }
    let text = hits
        .iter()
        .take(10)
        .map(|hit| {
            let u = &hit.utterance;
            let meeting = u
                .meeting_id
                .map_or_else(|| "null".into(), |id| id.to_string());
            format!(
                "#{meeting} {}: {}",
                nullable(&u.content.display_name),
                nullable(&u.content.text)
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    chunk(&text, DEFAULT_CHUNK_LIMIT).remove(0)
}

pub(super) fn summary(meeting: &Meeting, summary: &Summary) -> Vec<String> {
    let text = render_notes(
        &summary.notes,
        summary.talktime.as_array().map_or(&[], Vec::as_slice),
        RenderMeta {
            channel_name: meeting.channel_name.as_deref().unwrap_or_default(),
            date: meeting.started_at.as_deref().unwrap_or_default(),
        },
    );
    chunk(&text, DEFAULT_CHUNK_LIMIT)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Raw<'a> {
    meeting: &'a Meeting,
    attendees: Vec<RawAttendee<'a>>,
    utterance_count: usize,
    utterances: Vec<RawUtterance<'a>>,
    summary: Option<RawSummary<'a>>,
}

#[derive(Serialize)]
struct RawAttendee<'a> {
    user_id: Option<&'a str>,
    display_name: Option<&'a str>,
}

impl<'a> From<&'a Attendee> for RawAttendee<'a> {
    fn from(attendee: &'a Attendee) -> Self {
        Self {
            user_id: attendee.user_id.as_deref(),
            display_name: attendee.display_name.as_deref(),
        }
    }
}

#[derive(Serialize)]
struct RawUtterance<'a> {
    speaker: Option<&'a str>,
    start_ms: Option<i64>,
    end_ms: Option<i64>,
    text: Option<&'a str>,
}

impl<'a> From<&'a Utterance> for RawUtterance<'a> {
    fn from(utterance: &'a Utterance) -> Self {
        let u = &utterance.content;
        Self {
            speaker: u.display_name.as_deref(),
            start_ms: u.start_ms,
            end_ms: u.end_ms,
            text: u.text.as_deref(),
        }
    }
}

#[derive(Serialize)]
struct RawSummary<'a> {
    model: Option<&'a str>,
    created: Option<&'a str>,
}

pub(super) fn raw(store: &Store, meeting: &Meeting) -> Result<Vec<String>> {
    let attendees = store.list_attendees(meeting.id)?;
    let utterances = store.list_utterances(meeting.id)?;
    let summary = store.get_summary(meeting.id)?;
    let payload = Raw {
        meeting,
        attendees: attendees.iter().map(Into::into).collect(),
        utterance_count: utterances.len(),
        utterances: utterances.iter().take(20).map(Into::into).collect(),
        summary: summary.as_ref().map(|summary| RawSummary {
            model: summary.model_used.as_deref(),
            created: summary.created_at.as_deref(),
        }),
    };
    let json = serde_json::to_string_pretty(&payload)?;
    Ok(chunk(&json, 1900)
        .into_iter()
        .map(|part| format!("```json\n{part}\n```"))
        .collect())
}

struct SetupConfig<'a>(&'a Value);

impl Serialize for SetupConfig<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut config = serializer.serialize_map(None)?;
        config.serialize_entry("guildId", &self.0["guildId"])?;
        // `/setup` cannot change the skipped channels, and a long list would not fit in a message.
        for (key, _) in CONFIG_COLS
            .iter()
            .filter(|(key, _)| *key != "autoJoinExcludedChannels")
        {
            config.serialize_entry(key, &self.0[*key])?;
        }
        config.end()
    }
}

pub(super) fn setup_updated(config: &Value) -> Result<String> {
    let json = serde_json::to_string_pretty(&SetupConfig(config))?;
    Ok(format!("✅ Config updated:\n```json\n{json}\n```"))
}

pub(super) fn setup_invalid(error: &str) -> String {
    format!("❌ {error}")
}

pub(super) fn interaction_error(error: &str) -> String {
    format!("❌ Error: {error}")
}

pub(super) fn posted(id: i64, thread: Option<ChannelId>) -> String {
    let target = thread.map_or_else(|| "this channel".into(), |id| format!("thread <#{id}>"));
    format!("✅ Posted summary for meeting #{id} in {target}.")
}

pub(super) fn post_thread_name(meeting: &Meeting) -> Result<String> {
    let date = meeting
        .started_at
        .as_deref()
        .ok_or_else(|| anyhow::anyhow!("Cannot read properties of null (reading 'slice')"))?;
    let date = String::from_utf16_lossy(&date.encode_utf16().take(10).collect::<Vec<_>>());
    Ok(format!(
        "Notes — {} {date}",
        nullable(&meeting.channel_name)
    ))
}

pub(crate) fn voice_permission(name: &str) -> String {
    format!(
        "Bot lacks **{name}** permission in this voice channel. Check server roles / channel overrides."
    )
}

pub(crate) fn voice_connection_error(error: &voice_capture::JoinError) -> String {
    let reason = match error {
        voice_capture::JoinError::Timeout => "The operation was aborted".into(),
        error => error.to_string(),
    };
    format!(
        "Voice connection failed: {reason}. Final state was destroyed. Common causes: missing Connect/Speak permission, bot role below channel restrictions, or Discord voice region issues. Try moving the bot role higher in Server Settings → Roles."
    )
}

pub(crate) fn delivery_failed(id: i64, error: &str) -> String {
    format!(
        "⚠️ Meeting {id} notes are ready in the dashboard, but I couldn't post them here: {error}"
    )
}

pub(crate) fn meeting_failed(id: i64, reason: &str) -> String {
    format!(
        "⚠️ Meeting {id} failed: {reason}\nAn admin can retry it from the dashboard: open meeting #{id} and press Retry."
    )
}

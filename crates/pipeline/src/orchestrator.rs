use std::time::Instant;

use chrono::{SecondsFormat, Utc};
use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use store::{ActionItem, Meeting, Store, UtteranceContent, config::GuildConfig};
use stt_client::{SttError, Transcriber};
use summarizers::{
    Config, Env, Meta, Notes, Summarizer, describe_summarizer_error, get_summarizer,
    resolve_summary_language,
};

use crate::{
    Error, RETRY_FOUND_NO_SPEECH, Result, TalkTime, Track, build_transcript, compute_talk_time,
    transcribe_tracks,
};

pub type Delivery<'a> = dyn for<'call> Fn(&'call Notes, &'call [TalkTime], &'call Meta) -> BoxFuture<'call, Result<()>>
    + Send
    + Sync
    + 'a;

pub struct ProcessOptions<'a> {
    pub tracks: &'a [Track],
    pub cfg: &'a GuildConfig,
    pub env: &'a Env,
    /// A setup error follows the same status and message path as a failed STT stage.
    pub transcriber: std::result::Result<&'a dyn Transcriber, &'a SttError>,
    pub summarizer: Option<&'a dyn Summarizer>,
    pub deliver: Option<&'a Delivery<'a>>,
}

#[derive(Debug, Default)]
pub struct ProcessResult {
    pub notes: Option<Notes>,
    pub talktime: Vec<TalkTime>,
    pub empty: bool,
    pub complete: bool,
    pub delivered: bool,
    pub delivery_error: Option<String>,
}

#[derive(Debug)]
pub struct SavedSummary {
    pub notes: Notes,
    pub talktime: Vec<TalkTime>,
    pub meta: Meta,
}

pub async fn process_meeting(
    store: &Store,
    id: i64,
    opts: ProcessOptions<'_>,
) -> Result<ProcessResult> {
    let meeting = require_meeting(store, id)?;
    let configured;
    let summarizer = match opts.summarizer {
        Some(summarizer) => summarizer,
        None => {
            configured = create_summarizer(opts.cfg, opts.env)?;
            configured.as_ref()
        }
    };
    store.set_meeting_status(id, "processing", None)?;
    process_claimed_meeting(store, &meeting, opts, summarizer).await
}

pub(super) async fn process_claimed_meeting(
    store: &Store,
    meeting: &Meeting,
    opts: ProcessOptions<'_>,
    summarizer: &dyn Summarizer,
) -> Result<ProcessResult> {
    let id = meeting.id;
    let restore = |error| restore_retry_status(store, meeting, error);
    let set_status = |status| {
        store
            .set_meeting_status(id, status, None)
            .map_err(|error| restore(error.into()))
    };
    let transcribe_start = Instant::now();
    let transcriber = match opts.transcriber {
        Ok(transcriber) => transcriber,
        Err(error) => {
            return Err(fail_transcription(store, id, error.to_string()).map_err(restore)?);
        }
    };
    let result = transcribe_tracks(opts.tracks, opts.cfg, transcriber).await;
    let transcribe_ms = transcribe_start.elapsed().as_millis();
    if result.utterances.is_empty() && !result.failures.is_empty() {
        let message = format!(
            "All {} track(s) failed transcription",
            result.failures.len()
        );
        return Err(fail_transcription(store, id, message).map_err(restore)?);
    }
    if result.utterances.is_empty()
        && !store
            .list_utterances(id)
            .map_err(|error| restore(error.into()))?
            .is_empty()
    {
        set_status(if meeting.is_active() {
            "transcription_failed"
        } else {
            &meeting.status
        })?;
        return Err(Error {
            message: RETRY_FOUND_NO_SPEECH.into(),
            user_message: Some(RETRY_FOUND_NO_SPEECH.into()),
        });
    }
    let complete = result.failures.is_empty();
    if let Err(error) = store.replace_utterances(id, &result.utterances, complete) {
        set_status("transcription_failed")?;
        return Err(Error {
            message: error.to_string(),
            user_message: Some(format!(
                "Transcription could not be saved safely. ({error})"
            )),
        });
    }
    if result.utterances.is_empty() {
        set_status("empty")?;
        return Ok(ProcessResult {
            complete,
            empty: true,
            ..ProcessResult::default()
        });
    }

    let input = SummaryInput::new(store, meeting, &result.utterances, opts.cfg).map_err(restore)?;
    let summarize_start = Instant::now();
    let summary = match input.summarize(summarizer, opts.cfg).await {
        Ok(summary) => summary,
        Err(error) => {
            set_status("summary_failed")?;
            return Err(error);
        }
    };
    let timings = json!({
        "transcribeMs": transcribe_ms,
        "summarizeMs": summarize_start.elapsed().as_millis(),
        "tracks": opts.tracks.len(),
    });
    summary
        .save(store, meeting, summarizer, opts.cfg, Some(&timings))
        .map_err(restore)?;
    mark_done(store, id).map_err(restore)?;

    let mut delivered = false;
    let mut delivery_error = None;
    if let Some(deliver) = opts.deliver {
        match deliver(&summary.notes, &summary.talktime, &summary.meta).await {
            Ok(()) => delivered = true,
            Err(error) => delivery_error = Some(error.message),
        }
    }
    Ok(ProcessResult {
        notes: Some(summary.notes),
        talktime: summary.talktime,
        empty: false,
        complete,
        delivered,
        delivery_error,
    })
}

pub(super) fn restore_retry_status(store: &Store, meeting: &Meeting, error: Error) -> Error {
    if !meeting.is_active()
        && let Err(restore_error) = store.set_meeting_status(meeting.id, &meeting.status, None)
    {
        tracing::error!(meeting_id = meeting.id, %restore_error, "Could not restore retry status");
    }
    error
}

/// Replace the saved summary from the stored transcript, leaving status unchanged.
pub async fn summarize_saved_transcript(
    store: &Store,
    id: i64,
    cfg: &GuildConfig,
    env: &Env,
) -> Result<SavedSummary> {
    let meeting = require_meeting(store, id)?;
    let summarizer = create_summarizer(cfg, env)?;
    summarize_with(store, &meeting, cfg, summarizer.as_ref()).await
}

pub(super) async fn summarize_with(
    store: &Store,
    meeting: &Meeting,
    cfg: &GuildConfig,
    summarizer: &dyn Summarizer,
) -> Result<SavedSummary> {
    let utterances: Vec<_> = store
        .list_utterances(meeting.id)?
        .into_iter()
        .map(|u| u.content)
        .collect();
    let input = SummaryInput::new(store, meeting, &utterances, cfg)?;
    let summary = input.summarize(summarizer, cfg).await?;
    summary.save(store, meeting, summarizer, cfg, None)?;
    Ok(summary)
}

fn require_meeting(store: &Store, id: i64) -> Result<Meeting> {
    store
        .get_meeting(id)?
        .ok_or_else(|| Error::new("Meeting not found."))
}

fn fail_transcription(store: &Store, id: i64, message: String) -> Result<Error> {
    store.set_transcription_complete(id, Some(false))?;
    store.set_meeting_status(id, "transcription_failed", None)?;
    Ok(Error {
        user_message: Some(format!(
            "Transcription failed — the STT sidecar may be down or unreachable. ({message})"
        )),
        message,
    })
}

pub(super) fn mark_done(store: &Store, id: i64) -> Result<()> {
    let now = Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true);
    store.set_meeting_status(id, "done", Some(&now))?;
    Ok(())
}

fn provider(cfg: &GuildConfig) -> &str {
    cfg.summarizer_provider.as_deref().unwrap_or("undefined")
}

pub(super) fn create_summarizer(cfg: &GuildConfig, env: &Env) -> Result<Box<dyn Summarizer>> {
    let config = Config {
        summarizer_provider: provider(cfg).into(),
        summarizer_model: cfg.summarizer_model.clone(),
        summarizer_fallback_provider: cfg.summarizer_fallback_provider.clone(),
        summarizer_fallback_model: cfg.summarizer_fallback_model.clone(),
    };
    get_summarizer(&config, env).map_err(|error| Error::new(error.message))
}

struct SummaryInput {
    transcript: String,
    talktime: Vec<TalkTime>,
    meta: Meta,
}

impl SummaryInput {
    fn new(
        store: &Store,
        meeting: &Meeting,
        utterances: &[UtteranceContent],
        cfg: &GuildConfig,
    ) -> Result<Self> {
        Ok(Self {
            transcript: build_transcript(utterances),
            talktime: compute_talk_time(utterances),
            meta: Meta {
                channel_name: meeting.channel_name.as_deref().unwrap_or("null").into(),
                date: meeting.started_at.as_deref().unwrap_or("null").into(),
                attendees: store
                    .list_attendees(meeting.id)?
                    .into_iter()
                    .map(|attendee| attendee.display_name.unwrap_or_default())
                    .collect(),
                summary_language: Some(
                    resolve_summary_language(
                        cfg.summary_language.as_deref(),
                        cfg.language.as_deref(),
                    )
                    .into(),
                ),
                summary_prompt: cfg.summary_prompt.clone(),
            },
        })
    }

    async fn summarize(
        self,
        summarizer: &dyn Summarizer,
        cfg: &GuildConfig,
    ) -> Result<SavedSummary> {
        let notes = summarizer
            .summarize(&self.transcript, &self.meta)
            .await
            .map_err(|error| {
                let user_message = error
                    .user_message
                    .clone()
                    .unwrap_or_else(|| describe_summarizer_error(&error, provider(cfg)));
                Error {
                    message: error.message,
                    user_message: Some(user_message),
                }
            })?;
        Ok(SavedSummary {
            notes,
            talktime: self.talktime,
            meta: self.meta,
        })
    }
}

impl SavedSummary {
    fn save(
        &self,
        store: &Store,
        meeting: &Meeting,
        summarizer: &dyn Summarizer,
        cfg: &GuildConfig,
        timings: Option<&Value>,
    ) -> Result<()> {
        let model = summarizer.last_used().unwrap_or_else(|| {
            format!(
                "{}:{}",
                provider(cfg),
                cfg.summarizer_model.as_deref().unwrap_or_default()
            )
        });
        let mut items = Vec::new();
        // SQLite's NOT NULL constraints ignore todos for rows missing a guild or start date.
        if meeting.guild_id.is_some() && meeting.started_at.is_some() {
            items.extend(
                self.notes
                    .action_items
                    .iter()
                    .filter_map(|item| serde_json::from_value::<ActionItem>(item.clone()).ok()),
            );
        }
        store.save_summary_with_auto_todos(
            meeting,
            &json!(self.notes),
            &json!(self.talktime),
            Some(&model),
            timings,
            &items,
        )?;
        Ok(())
    }
}

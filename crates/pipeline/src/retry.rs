use std::{
    collections::HashMap,
    ffi::OsStr,
    fs, io,
    path::{Path, PathBuf},
};

use pcm_track::parse_pcm_name;
use serde::Serialize;
use store::{Meeting, Store, config::get_guild_config};
use stt_client::SttEnv;
use summarizers::{Env, describe_summarizer_error};

use crate::{
    Delivery, Error, ProcessOptions, Result, Track,
    orchestrator::{
        create_summarizer, mark_done, process_claimed_meeting, restore_retry_status, summarize_with,
    },
    transcribe::stt_config,
};

pub const RETRYABLE_STATUSES: &[&str] = &["transcription_failed", "summary_failed"];

/// The reason for a retry that would have replaced a saved transcript with nothing.
pub const RETRY_FOUND_NO_SPEECH: &str =
    "The retry found no speech in the saved audio. Parley kept the existing transcript and audio.";

const MISSING_MEETING: &str = "Meeting not found.";
const MEETING_BUSY: &str = "This meeting is still being recorded or processed.";
const NOT_RETRYABLE: &str = "This meeting cannot be retried in its current state.";
const NO_TRANSCRIPT_OR_AUDIO: &str =
    "No transcript and no saved audio remain for this meeting, so it cannot be retried.";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum RetryAction {
    None,
    Resummarize,
    Retranscribe,
}

#[derive(Debug)]
pub struct RetryPlan {
    pub ok: bool,
    pub action: RetryAction,
    pub meeting: Option<Meeting>,
    pub reason: Option<&'static str>,
}

#[derive(Debug, Serialize)]
pub struct RetryResult {
    pub ok: bool,
    pub action: RetryAction,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub empty: Option<bool>,
}

pub struct RetryOptions<'a> {
    pub data_dir: &'a Path,
    pub env: &'a Env,
    pub stt_env: &'a SttEnv<'a>,
    pub deliver: Option<&'a Delivery<'a>>,
}

pub fn retry_plan(store: &Store, id: i64, data_dir: &Path) -> Result<RetryPlan> {
    let Some(meeting) = store.get_meeting(id)? else {
        return Ok(RetryPlan {
            ok: false,
            action: RetryAction::None,
            meeting: None,
            reason: Some(MISSING_MEETING),
        });
    };
    let has_pcm = pcm_paths(&audio_dir(data_dir, id)).is_ok_and(|paths| !paths.is_empty());
    let partial_done = meeting.status == "done" && meeting.transcription_complete == Some(0);
    if !(RETRYABLE_STATUSES.contains(&meeting.status.as_str()) || (partial_done && has_pcm)) {
        let reason = if meeting.is_active() {
            MEETING_BUSY
        } else {
            NOT_RETRYABLE
        };
        return Ok(RetryPlan {
            ok: false,
            action: RetryAction::None,
            meeting: Some(meeting),
            reason: Some(reason),
        });
    }
    let has_utterances = !store.list_utterances(id)?.is_empty();
    let action = if has_pcm && meeting.transcription_complete != Some(1) {
        RetryAction::Retranscribe
    } else if has_utterances {
        RetryAction::Resummarize
    } else if has_pcm {
        RetryAction::Retranscribe
    } else {
        RetryAction::None
    };
    let ok = action != RetryAction::None;
    Ok(RetryPlan {
        ok,
        action,
        meeting: Some(meeting),
        reason: (!ok).then_some(NO_TRANSCRIPT_OR_AUDIO),
    })
}

pub async fn retry_meeting(store: &Store, id: i64, opts: RetryOptions<'_>) -> Result<RetryResult> {
    let plan = retry_plan(store, id, opts.data_dir)?;
    retry_from_plan(store, id, &plan, opts, false).await
}

/// Retry using the eligible snapshot already claimed with `Store::claim_meeting_retry`.
pub async fn retry_claimed_meeting(
    store: &Store,
    plan: RetryPlan,
    opts: RetryOptions<'_>,
) -> Result<RetryResult> {
    let meeting = plan
        .meeting
        .as_ref()
        .filter(|_| plan.ok)
        .ok_or_else(|| Error::new(NOT_RETRYABLE))?;
    retry_from_plan(store, meeting.id, &plan, opts, true).await
}

async fn retry_from_plan(
    store: &Store,
    id: i64,
    plan: &RetryPlan,
    opts: RetryOptions<'_>,
    preclaimed: bool,
) -> Result<RetryResult> {
    let mut result = RetryResult {
        ok: plan.ok,
        action: plan.action,
        status: None,
        reason: plan.reason.map(str::to_owned),
        empty: None,
    };
    let Some(meeting) = plan.meeting.as_ref() else {
        return Ok(result);
    };
    if !plan.ok {
        result.status = Some(meeting.status.clone());
        return Ok(result);
    }
    let restore = |error| restore_retry_status(store, meeting, error);
    let prepare_error = |error| if preclaimed { restore(error) } else { error };
    let cfg = match meeting.guild_id.as_deref() {
        Some(guild_id) => {
            get_guild_config(store, guild_id).map_err(|error| prepare_error(error.into()))?
        }
        None => Default::default(),
    };
    let dir = audio_dir(opts.data_dir, id);
    let retranscribe = if plan.action == RetryAction::Retranscribe {
        let tracks = saved_tracks(store, id, &dir).map_err(prepare_error)?;
        let transcriber = stt_client::get_stt(&stt_config(&cfg), opts.stt_env);
        Some((tracks, transcriber))
    } else {
        None
    };
    let summarizer = match create_summarizer(&cfg, opts.env) {
        Ok(summarizer) => summarizer,
        Err(error) => {
            let error = prepare_error(error);
            result.ok = false;
            result.status = Some(meeting.status.clone());
            result.reason = Some(error.message);
            return Ok(result);
        }
    };
    if !preclaimed && !store.claim_meeting_retry(meeting)? {
        let current = store.get_meeting(id)?;
        result.ok = false;
        result.action = RetryAction::None;
        result.reason = Some(
            match &current {
                Some(meeting) if meeting.is_active() => MEETING_BUSY,
                Some(_) => "This meeting changed. Reload it before retrying.",
                None => MISSING_MEETING,
            }
            .into(),
        );
        result.status = current.map(|meeting| meeting.status);
        return Ok(result);
    }

    match retranscribe {
        None => match summarize_with(store, meeting, &cfg, summarizer.as_ref()).await {
            Ok(summary) => {
                mark_done(store, id).map_err(restore)?;
                if meeting.transcription_complete == Some(1) {
                    let _ = tokio::fs::remove_dir_all(&dir).await;
                }
                if let Some(deliver) = opts.deliver
                    && let Err(error) =
                        deliver(&summary.notes, &summary.talktime, &summary.meta).await
                {
                    log_delivery_error(id, &error.message);
                }
                result.status = Some("done".into());
            }
            Err(error) => {
                let Some(reason) = error.user_message else {
                    return Err(restore(error));
                };
                store
                    .set_meeting_status(id, "summary_failed", None)
                    .map_err(|error| restore(error.into()))?;
                result.ok = false;
                result.status = Some("summary_failed".into());
                result.reason = Some(reason);
            }
        },
        Some((tracks, transcriber)) => {
            match process_claimed_meeting(
                store,
                meeting,
                ProcessOptions {
                    tracks: &tracks,
                    cfg: &cfg,
                    env: opts.env,
                    transcriber: transcriber.as_deref(),
                    summarizer: None,
                    deliver: opts.deliver,
                },
                summarizer.as_ref(),
            )
            .await
            {
                Ok(processed) => {
                    if processed.complete {
                        let _ = tokio::fs::remove_dir_all(&dir).await;
                    }
                    result.empty = Some(processed.empty);
                    if let Some(error) = processed.delivery_error {
                        log_delivery_error(id, &error);
                    }
                }
                Err(error) => {
                    let provider = cfg.summarizer_provider.as_deref().unwrap_or("the model");
                    result.ok = false;
                    result.reason = Some(
                        error
                            .user_message
                            .filter(|reason| !reason.is_empty())
                            .unwrap_or_else(|| {
                                describe_summarizer_error(
                                    &summarizers::Error::new(error.message),
                                    provider,
                                )
                            }),
                    );
                }
            }
            result.status = store.get_meeting(id)?.map(|meeting| meeting.status);
        }
    }
    Ok(result)
}

fn log_delivery_error(id: i64, error: &str) {
    tracing::warn!(meeting_id = id, %error, "Could not post meeting notes");
}

fn audio_dir(data_dir: &Path, id: i64) -> PathBuf {
    data_dir.join("audio").join(id.to_string())
}

/// Whether the meeting still has saved PCM tracks that a retry could transcribe.
pub fn has_saved_audio(data_dir: &Path, id: i64) -> io::Result<bool> {
    match pcm_paths(&audio_dir(data_dir, id)) {
        Ok(paths) => Ok(!paths.is_empty()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

fn pcm_paths(dir: &Path) -> io::Result<Vec<PathBuf>> {
    let mut paths = Vec::new();
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        if path.extension() == Some(OsStr::new("pcm")) && path.is_file() {
            paths.push(path);
        }
    }
    paths.sort_unstable();
    Ok(paths)
}

fn saved_tracks(store: &Store, id: i64, dir: &Path) -> Result<Vec<Track>> {
    let names: HashMap<_, _> = store
        .list_attendees(id)?
        .into_iter()
        .filter_map(|attendee| Some((attendee.user_id?, attendee.display_name?)))
        .collect();
    let mut tracks = Vec::new();
    for pcm_path in pcm_paths(dir)? {
        let name = pcm_path
            .file_name()
            .and_then(OsStr::to_str)
            .unwrap_or_default();
        let Some(parsed) = parse_pcm_name(name) else {
            return Err(Error::new(format!("Invalid PCM track name: {name}")));
        };
        let user_id = parsed
            .user_id
            .parse::<u64>()
            .ok()
            .filter(|id| id.to_string() == parsed.user_id)
            .ok_or_else(|| Error::new(format!("Invalid PCM track user ID: {name}")))?;
        let display_name = names
            .get(&parsed.user_id)
            .filter(|name| !name.is_empty())
            .cloned()
            .unwrap_or_else(|| parsed.user_id.clone());
        i64::try_from(parsed.start_ms)
            .map_err(|_| Error::new(format!("Invalid PCM track start time: {name}")))?;
        tracks.push(Track {
            user_id,
            display_name,
            start_ms: parsed.start_ms,
            pcm_path,
        });
    }
    tracks.sort_by_key(|track| track.start_ms);
    Ok(tracks)
}

use std::path::PathBuf;

use futures_util::{StreamExt, stream};
use store::{UtteranceContent, config::GuildConfig};
use stt_client::{SttConfig, TranscribeOptions, Transcriber, resolve_stt_model};
use tokio::fs;

use crate::{Error, Result, convert_pcm_to_wav, is_js_whitespace, pcm_duration_ms};

#[derive(Debug)]
pub struct Track {
    pub user_id: String,
    pub display_name: String,
    pub start_ms: i64,
    pub pcm_path: PathBuf,
}

#[derive(Debug, PartialEq, Eq)]
pub struct TrackFailure {
    pub user_id: String,
    pub display_name: String,
    pub error: String,
}

#[derive(Debug, Default)]
pub struct Transcription {
    pub utterances: Vec<UtteranceContent>,
    pub failures: Vec<TrackFailure>,
}

pub async fn transcribe_tracks(
    tracks: &[Track],
    cfg: &GuildConfig,
    transcriber: &dyn Transcriber,
) -> Transcription {
    let limit = if cfg.stt_provider.as_deref() == Some("openai") {
        4
    } else {
        2
    };
    transcribe_with_limit(tracks, cfg, transcriber, limit).await
}

pub(super) async fn transcribe_with_limit(
    tracks: &[Track],
    cfg: &GuildConfig,
    transcriber: &dyn Transcriber,
    limit: usize,
) -> Transcription {
    let model = resolve_stt_model(&stt_config(cfg), None);
    let language = cfg.language.as_deref();
    let tasks = tracks.iter().enumerate().map(|(index, track)| async move {
        let opts = TranscribeOptions { model, language };
        (
            index,
            track,
            transcribe_track(track, transcriber, opts).await,
        )
    });
    let mut tasks = stream::iter(tasks).buffer_unordered(limit.max(1));

    let mut result = Transcription::default();
    let mut utterances = Vec::new();
    while let Some((index, track, outcome)) = tasks.next().await {
        match outcome {
            Ok(Some(utterance)) => utterances.push((index, utterance)),
            Ok(None) => {}
            Err(error) => result.failures.push(TrackFailure {
                user_id: track.user_id.clone(),
                display_name: track.display_name.clone(),
                error: error.message,
            }),
        }
    }
    utterances.sort_unstable_by_key(|(index, _)| *index);
    result.utterances = utterances
        .into_iter()
        .map(|(_, utterance)| utterance)
        .collect();
    result
}

pub(super) fn stt_config(cfg: &GuildConfig) -> SttConfig<'_> {
    SttConfig {
        stt_provider: cfg.stt_provider.as_deref(),
        whisper_model: cfg.whisper_model.as_deref(),
        stt_model: cfg.stt_model.as_deref(),
    }
}

async fn transcribe_track(
    track: &Track,
    transcriber: &dyn Transcriber,
    opts: TranscribeOptions<'_>,
) -> Result<Option<UtteranceContent>> {
    if track.pcm_path.extension().is_none_or(|ext| ext != "pcm") {
        return Err(Error::new("Track file must have a .pcm extension."));
    }
    let wav = track.pcm_path.with_extension("wav");
    let outcome = async {
        convert_pcm_to_wav(&track.pcm_path, &wav).await?;
        let transcript = transcriber
            .transcribe(&wav, opts)
            .await
            .map_err(|error| Error::new(error.to_string()))?;
        let text = transcript.text.trim_matches(is_js_whitespace);
        if text.is_empty() {
            return Ok(None);
        }
        let duration_ms = match transcript.words.last() {
            Some(word) => word.end.map(|end| end * 1000.0),
            None => Some(pcm_duration_ms(&track.pcm_path).await?),
        };
        let end_ms = duration_ms.filter(|ms| ms.is_finite()).map(|ms| {
            let floor = ms.floor();
            let rounded = if ms - floor >= 0.5 {
                floor + 1.0
            } else {
                floor
            };
            track.start_ms.saturating_add(rounded as i64)
        });
        Ok(Some(UtteranceContent {
            user_id: Some(track.user_id.clone()),
            display_name: Some(track.display_name.clone()),
            start_ms: Some(track.start_ms),
            end_ms,
            text: Some(text.to_owned()),
        }))
    }
    .await;
    let _ = fs::remove_file(wav).await;
    outcome
}

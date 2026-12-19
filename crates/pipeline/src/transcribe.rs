use std::collections::HashMap;

use futures_util::{StreamExt, stream};
use pcm_track::Track;
use store::{UtteranceContent, config::GuildConfig, javascript::is_js_whitespace};
use stt_client::{SttConfig, TranscribeOptions, Transcriber, resolve_stt_model};
use tokio::fs;

use crate::{Error, Result, convert_pcm_to_wav, pcm_duration_ms};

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

struct TranscribedTrack {
    utterance: UtteranceContent,
    detected_language: Option<String>,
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
    let mut outcomes = Vec::new();
    let mut remaining: Vec<_> = (0..tracks.len()).collect();
    let mut languages = vec![language; tracks.len()];
    if matches!(
        cfg.stt_provider.as_deref(),
        None | Some("sidecar" | "whisper")
    ) && matches!(language, None | Some("auto"))
    {
        let mut longest = HashMap::new();
        for (index, track) in tracks.iter().enumerate() {
            let duration = pcm_duration_ms(&track.pcm_path).await.unwrap_or_default();
            let probe = longest.entry(track.user_id).or_insert((index, duration));
            if duration > probe.1 {
                *probe = (index, duration);
            }
        }
        let (probes, rest): (Vec<_>, _) = remaining.into_iter().partition(|&index| {
            longest
                .get(&tracks[index].user_id)
                .is_some_and(|&(probe, _)| probe == index)
        });
        outcomes = transcribe_batch(tracks, transcriber, model, &languages, probes, limit).await;
        remaining = rest;
    }
    let pinned: HashMap<_, _> = outcomes
        .iter()
        .filter_map(|(index, outcome)| {
            let detected = outcome
                .as_ref()
                .ok()?
                .as_ref()?
                .detected_language
                .as_deref()?;
            Some((tracks[*index].user_id, detected))
        })
        .collect();
    for &index in &remaining {
        if let Some(&detected) = pinned.get(&tracks[index].user_id) {
            languages[index] = Some(detected);
        }
    }
    let rest = transcribe_batch(tracks, transcriber, model, &languages, remaining, limit).await;

    let mut result = Transcription::default();
    let mut utterances = Vec::new();
    for (index, outcome) in outcomes.into_iter().chain(rest) {
        let track = &tracks[index];
        match outcome {
            Ok(Some(track)) => utterances.push((index, track.utterance)),
            Ok(None) => {}
            Err(error) => result.failures.push(TrackFailure {
                user_id: track.user_id.to_string(),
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

/// `languages[index]` is the language for track `index`. The stream closure takes only a
/// `usize`: a borrowed `&str` argument there makes the caller's future fail the
/// higher-ranked `Send` check when `discord-bot` boxes it.
async fn transcribe_batch(
    tracks: &[Track],
    transcriber: &dyn Transcriber,
    model: Option<&str>,
    languages: &[Option<&str>],
    indexes: Vec<usize>,
    limit: usize,
) -> Vec<(usize, Result<Option<TranscribedTrack>>)> {
    let tasks = indexes.into_iter().map(|index| async move {
        let opts = TranscribeOptions {
            model,
            language: languages[index],
        };
        (
            index,
            transcribe_track(&tracks[index], transcriber, opts).await,
        )
    });
    stream::iter(tasks)
        .buffer_unordered(limit.max(1))
        .collect()
        .await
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
) -> Result<Option<TranscribedTrack>> {
    if track.pcm_path.extension().is_none_or(|ext| ext != "pcm") {
        return Err(Error::new("Track file must have a .pcm extension."));
    }
    let start_ms = i64::try_from(track.start_ms)
        .map_err(|_| Error::new("PCM track start time exceeds SQLite's integer range."))?;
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
            start_ms.saturating_add(rounded as i64)
        });
        Ok(Some(TranscribedTrack {
            utterance: UtteranceContent {
                user_id: Some(track.user_id.to_string()),
                display_name: Some(track.display_name.clone()),
                start_ms: Some(start_ms),
                end_ms,
                text: Some(text.to_owned()),
            },
            detected_language: transcript.language.filter(|_| {
                transcript
                    .language_probability
                    .is_some_and(|probability| probability >= 0.8)
            }),
        }))
    }
    .await;
    let _ = fs::remove_file(wav).await;
    outcome
}

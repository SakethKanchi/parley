use std::{fs, sync::atomic::Ordering, time::Duration};

use serde_json::json;
use store::{UtteranceContent, config::GuildConfig};

use crate::{transcribe::transcribe_with_limit, transcribe_tracks};

use super::{TestDir, TestServer, TestStt};

fn ids(utterances: &[UtteranceContent]) -> Vec<&str> {
    utterances
        .iter()
        .map(|u| u.user_id.as_deref().unwrap())
        .collect()
}

#[tokio::test]
async fn transcribe_tracks_maps_each_track_to_a_labeled_utterance() {
    let dir = TestDir::new();
    let tracks = dir.tracks(&["Alice", "Bob"]);
    let mut server = TestServer::transcriptions(json!({
        "text": " hello ", "words": [{"start": 0, "end": 1}],
    }))
    .await;
    let cfg = GuildConfig {
        stt_provider: Some("openai".into()),
        stt_model: Some("whisper-1".into()),
        language: Some("fr".into()),
        ..GuildConfig::default()
    };
    let result = transcribe_tracks(&tracks, &cfg, &server.transcriber()).await;
    assert!(result.failures.is_empty());
    assert_eq!(result.utterances.len(), 2);
    assert_eq!(result.utterances[0].display_name.as_deref(), Some("Alice"));
    assert_eq!(result.utterances[0].text.as_deref(), Some("hello"));
    assert_eq!(result.utterances[0].start_ms, Some(0));
    for _ in &tracks {
        let request = server.uploads.try_recv().unwrap();
        assert_eq!(request.fields["model"], "whisper-1");
        assert_eq!(request.fields["language"], "fr");
        assert_eq!(request.fields["timestamp_granularities[]"], "word");
    }
}

#[tokio::test]
async fn transcribe_tracks_skips_empty_transcripts() {
    let dir = TestDir::new();
    let tracks = dir.tracks(&["Alice"]);
    let stt = TestStt::replies([("Alice", Ok((" \u{feff} ", &[][..])))]);
    let result = transcribe_tracks(&tracks, &GuildConfig::default(), &stt).await;
    assert!(result.utterances.is_empty());
    assert!(result.failures.is_empty());
    assert!(!tracks[0].pcm_path.with_extension("wav").exists());
}

#[tokio::test]
async fn transcribe_tracks_computes_end_ms_from_last_word_timestamp() {
    let dir = TestDir::new();
    let mut tracks = dir.tracks(&["Alice"]);
    tracks[0].start_ms = 1000;
    let stt = TestStt::replies([("Alice", Ok(("hi there", &[0.5, 2.0][..])))]);
    let result = transcribe_tracks(&tracks, &GuildConfig::default(), &stt).await;
    assert_eq!(result.utterances[0].end_ms, Some(3000));
}

async fn check_pcm_duration(model: &str) {
    let dir = TestDir::new();
    let mut tracks = dir.tracks(&["Alice"]);
    let pcm = vec![0; 80_000];
    fs::write(&tracks[0].pcm_path, &pcm).unwrap();
    tracks[0].start_ms = 1000;
    let mut server = TestServer::transcriptions(json!({"text": "hello team"})).await;
    let cfg = GuildConfig {
        stt_provider: Some("openai".into()),
        stt_model: Some(model.into()),
        ..GuildConfig::default()
    };
    let result = transcribe_tracks(&tracks, &cfg, &server.transcriber()).await;

    let upload = server.uploads.try_recv().unwrap();
    assert_eq!(upload.fields["model"], model);
    assert_eq!(upload.fields["response_format"], "json");
    assert!(!upload.fields.contains_key("timestamp_granularities[]"));
    assert_eq!(upload.filename, "Alice.wav");
    assert_eq!(upload.wav[44..], pcm);
    assert!(result.failures.is_empty());
    let [utterance] = result.utterances.as_slice() else {
        panic!("expected one utterance")
    };
    assert_eq!(utterance.user_id.as_deref(), Some("1"));
    assert_eq!(utterance.display_name.as_deref(), Some("Alice"));
    assert_eq!(utterance.start_ms, Some(1000));
    assert_eq!(utterance.end_ms, Some(3500));
    assert_eq!(utterance.text.as_deref(), Some("hello team"));
    assert!(!tracks[0].pcm_path.with_extension("wav").exists());
    assert!(tracks[0].pcm_path.exists());
}

#[tokio::test]
async fn gpt_4o_transcribe_transcripts_use_recorded_pcm_duration_when_timestamps_are_absent() {
    check_pcm_duration("gpt-4o-transcribe").await;
}

#[tokio::test]
async fn gpt_transcribe_transcripts_use_recorded_pcm_duration_when_timestamps_are_absent() {
    check_pcm_duration("gpt-transcribe").await;
}

#[tokio::test]
async fn transcribe_tracks_preserves_original_track_order_regardless_of_completion_order() {
    let dir = TestDir::new();
    let tracks = dir.tracks(&["Alice", "Bob", "Cara", "Dan"]);
    let stt = TestStt {
        delays: [("Alice", Duration::from_millis(200))].into(),
        ..TestStt::default()
    };
    let cfg = GuildConfig {
        stt_provider: Some("openai".into()),
        ..GuildConfig::default()
    };
    let result = transcribe_tracks(&tracks, &cfg, &stt).await;
    assert_ne!(stt.finished.lock().unwrap()[0], "Alice");
    assert_eq!(ids(&result.utterances), ["1", "2", "3", "4"]);
}

#[tokio::test]
async fn transcribe_tracks_respects_the_concurrency_limit_max_simultaneous_in_flight() {
    let dir = TestDir::new();
    let tracks = dir.tracks(&["A", "B", "C", "D", "E", "F", "G", "H"]);
    let stt = TestStt {
        delay: Duration::from_millis(200),
        ..TestStt::default()
    };
    let result = transcribe_with_limit(&tracks, &GuildConfig::default(), &stt, 3).await;
    assert_eq!(result.utterances.len(), 8);
    assert_eq!(stt.peak.load(Ordering::Relaxed), 3);
}

#[tokio::test]
async fn transcribe_tracks_defaults_concurrency_to_4_for_openai_and_2_otherwise() {
    let dir = TestDir::new();
    for (provider, expected) in [("openai", 4), ("sidecar", 2)] {
        let mut tracks = dir.tracks(&["A", "B", "C", "D", "E", "F"]);
        if provider == "openai" {
            for track in &mut tracks {
                track.user_id = 1;
            }
        }
        let cfg = GuildConfig {
            stt_provider: Some(provider.into()),
            language: Some("auto".into()),
            ..GuildConfig::default()
        };
        let stt = TestStt {
            delay: Duration::from_millis(200),
            ..TestStt::default()
        };
        let result = transcribe_tracks(&tracks, &cfg, &stt).await;
        assert_eq!(result.utterances.len(), 6);
        assert_eq!(stt.peak.load(Ordering::Relaxed), expected);
        assert!(
            stt.started
                .lock()
                .unwrap()
                .iter()
                .all(|(_, language)| { language.as_deref() == Some("auto") })
        );
    }
}

#[tokio::test]
async fn local_stt_probes_each_speakers_longest_track_and_pins_their_language() {
    let dir = TestDir::new();
    let mut tracks = dir.tracks(&["Alice-short", "Bob-short", "Bob-long", "Alice-long"]);
    tracks[2].user_id = tracks[1].user_id;
    tracks[3].user_id = tracks[0].user_id;
    fs::write(&tracks[2].pcm_path, [0; 320]).unwrap();
    fs::write(&tracks[3].pcm_path, [0; 640]).unwrap();
    for (provider, language) in [(None, None), (Some("whisper"), Some("auto"))] {
        let stt = TestStt {
            detections: [("Alice-long", ("fr", 0.8)), ("Bob-long", ("en", 0.95))].into(),
            ..TestStt::default()
        };
        let cfg = GuildConfig {
            stt_provider: provider.map(str::to_owned),
            language: language.map(str::to_owned),
            ..GuildConfig::default()
        };

        let result = transcribe_tracks(&tracks, &cfg, &stt).await;

        let started = stt.started.lock().unwrap();
        let mut requests: Vec<_> = started
            .iter()
            .map(|(name, language)| (name.as_str(), language.as_deref()))
            .collect();
        requests[..2].sort_unstable();
        requests[2..].sort_unstable();
        assert_eq!(
            requests,
            [
                ("Alice-long", language),
                ("Bob-long", language),
                ("Alice-short", Some("fr")),
                ("Bob-short", Some("en")),
            ],
            "{provider:?}"
        );
        assert!(result.failures.is_empty());
        assert_eq!(
            result
                .utterances
                .iter()
                .map(|u| u.start_ms)
                .collect::<Vec<_>>(),
            [Some(0), Some(1000), Some(2000), Some(3000)]
        );
    }
}

#[tokio::test]
async fn sidecar_keeps_auto_after_low_confidence_silent_or_failed_probes() {
    let dir = TestDir::new();
    let mut tracks = dir.tracks(&["Low", "Silent", "Failed", "A", "B", "C"]);
    for index in 0..3 {
        fs::write(&tracks[index].pcm_path, [0; 320]).unwrap();
        tracks[index + 3].user_id = tracks[index].user_id;
    }
    let stt = TestStt {
        detections: [("Low", ("fr", 0.79)), ("Silent", ("de", 0.99))].into(),
        ..TestStt::replies([
            ("Silent", Ok((" \t ", &[][..]))),
            ("Failed", Err("bad audio")),
        ])
    };
    let cfg = GuildConfig {
        stt_provider: Some("sidecar".into()),
        language: Some("auto".into()),
        ..GuildConfig::default()
    };

    let result = transcribe_tracks(&tracks, &cfg, &stt).await;

    let started = stt.started.lock().unwrap();
    assert_eq!(started.len(), tracks.len());
    assert!(
        started
            .iter()
            .all(|(_, language)| language.as_deref() == Some("auto"))
    );
    assert_eq!(ids(&result.utterances), ["1", "1", "2", "3"]);
    assert_eq!(result.failures.len(), 1);
    assert_eq!(result.failures[0].error, "bad audio");
}

#[tokio::test]
async fn sidecar_with_explicit_language_uses_a_single_pool() {
    let dir = TestDir::new();
    let mut tracks = dir.tracks(&["First", "Second"]);
    tracks[1].user_id = tracks[0].user_id;
    let stt = TestStt {
        delay: Duration::from_millis(200),
        ..TestStt::default()
    };
    let cfg = GuildConfig {
        language: Some("ja".into()),
        ..GuildConfig::default()
    };

    let result = transcribe_tracks(&tracks, &cfg, &stt).await;

    assert!(result.failures.is_empty());
    assert_eq!(result.utterances.len(), 2);
    assert_eq!(stt.peak.load(Ordering::Relaxed), 2);
    assert!(
        stt.started
            .lock()
            .unwrap()
            .iter()
            .all(|(_, language)| { language.as_deref() == Some("ja") })
    );
}

#[tokio::test]
async fn transcribe_tracks_keeps_successful_tracks_when_some_tracks_fail_partial_failure() {
    let dir = TestDir::new();
    let tracks = dir.tracks(&["Alice", "Bad", "Cara"]);
    let stt = TestStt::replies([("Bad", Err("corrupt pcm"))]);
    let result = transcribe_tracks(&tracks, &GuildConfig::default(), &stt).await;
    assert_eq!(ids(&result.utterances), ["1", "3"]);
    assert_eq!(result.failures.len(), 1);
    assert_eq!(result.failures[0].user_id, "2");
    assert_eq!(result.failures[0].error, "corrupt pcm");
}

#[tokio::test]
async fn transcribe_tracks_still_cleans_up_the_wav_file_for_a_failed_track() {
    let dir = TestDir::new();
    let tracks = dir.tracks(&["Bad"]);
    let stt = TestStt::replies([("Bad", Err("stt exploded"))]);
    let result = transcribe_tracks(&tracks, &GuildConfig::default(), &stt).await;
    assert!(result.utterances.is_empty());
    assert_eq!(result.failures.len(), 1);
    assert!(!tracks[0].pcm_path.with_extension("wav").exists());
    assert!(tracks[0].pcm_path.exists());
}

#[tokio::test]
async fn transcribe_tracks_returns_all_failures_and_no_utterances_when_every_track_fails() {
    let dir = TestDir::new();
    let tracks = dir.tracks(&["Alice", "Bob"]);
    let stt = TestStt::replies([("Alice", Err("sidecar down")), ("Bob", Err("sidecar down"))]);
    let result = transcribe_tracks(&tracks, &GuildConfig::default(), &stt).await;
    assert!(result.utterances.is_empty());
    assert_eq!(result.failures.len(), 2);
}

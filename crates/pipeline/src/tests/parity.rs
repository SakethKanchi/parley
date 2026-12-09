use std::fs;

use chrono::{DateTime, SecondsFormat, Utc};
use serde_json::{Value, json};
use store::{Store, UtteranceContent};
use stt_client::SttEnv;
use summarizers::Env;

use crate::{RetryOptions, build_transcript, compute_talk_time, retry_meeting, wav_header};

use super::{SYNTHETIC_AUTH, TestDir, TestServer};

fn assert_iso(raw: &str) {
    let parsed = DateTime::parse_from_rfc3339(raw).unwrap();
    assert_eq!(
        parsed
            .with_timezone(&Utc)
            .to_rfc3339_opts(SecondsFormat::Millis, true),
        raw
    );
}

#[test]
fn transcript_and_talk_time_match_node_goldens_byte_for_byte() {
    let input: Vec<Vec<Value>> =
        serde_json::from_str(include_str!("../../tests/fixtures/utterances.json")).unwrap();
    let utterances: Vec<Vec<_>> = input
        .iter()
        .map(|set| {
            set.iter()
                .map(|u| UtteranceContent {
                    user_id: u["userId"].as_str().map(str::to_owned),
                    display_name: u["displayName"].as_str().map(str::to_owned),
                    start_ms: u["startMs"].as_i64(),
                    end_ms: u["endMs"].as_i64(),
                    text: u["text"].as_str().map(str::to_owned),
                })
                .collect()
        })
        .collect();
    let transcripts: Vec<_> = utterances.iter().map(|set| build_transcript(set)).collect();
    let talk_time: Vec<_> = utterances
        .iter()
        .map(|set| compute_talk_time(set))
        .collect();
    assert_eq!(
        serde_json::to_string(&transcripts).unwrap(),
        include_str!("../../tests/fixtures/transcripts.json")
    );
    assert_eq!(
        serde_json::to_string(&talk_time).unwrap(),
        include_str!("../../tests/fixtures/talk-time.json")
    );
}

#[tokio::test]
async fn rust_retries_a_meeting_written_by_node() {
    let dir = TestDir::new();
    let id = 1;
    let audio_dir = dir.path().join("audio").join(id.to_string());
    let pcm = include_bytes!(
        "../../../../test/fixtures/capture-spike/123456789012345678_1796688000123.pcm"
    );
    fs::create_dir_all(&audio_dir).unwrap();
    fs::write(audio_dir.join("123456789012345678_1796688000123.pcm"), pcm).unwrap();
    fs::write(
        dir.path().join("retry-fixture.db"),
        include_bytes!("../../tests/fixtures/node-retry.sqlite"),
    )
    .unwrap();
    let mut server = TestServer::transcriptions(json!({
        "text": "synthetic fixture speech",
        "words": [{ "word": "speech", "start": 0.01, "end": 0.02 }],
    }))
    .await;
    let store = Store::open(dir.path().join("retry-fixture.db")).unwrap();
    let result = retry_meeting(
        &store,
        id,
        RetryOptions {
            data_dir: dir.path(),
            env: &Env::default(),
            stt_env: &SttEnv {
                openai_base_url: Some(&server.base_url),
                openai_api_key: Some(SYNTHETIC_AUTH),
                ..SttEnv::default()
            },
            deliver: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(
        json!(result),
        json!({"ok": true, "action": "retranscribe", "status": "done", "empty": false})
    );
    let upload = server.uploads.try_recv().unwrap();
    assert_eq!(upload.filename, "123456789012345678_1796688000123.wav");
    assert_eq!(upload.fields["model"], "whisper-1");
    assert_eq!(upload.fields["language"], "en");
    assert_eq!(upload.wav[..44], wav_header(pcm.len() as u64).unwrap());
    assert_eq!(&upload.wav[44..], pcm);
    let meeting = store.get_meeting(id).unwrap().unwrap();
    assert_eq!(meeting.status, "done");
    assert_eq!(meeting.transcription_complete, Some(1));
    assert_iso(meeting.ended_at.as_deref().unwrap());
    let utterances = store.list_utterances(id).unwrap();
    assert_eq!(utterances.len(), 1);
    let utterance = json!(utterances[0]);
    assert_eq!(
        json!([
            utterance["user_id"],
            utterance["display_name"],
            utterance["start_ms"],
            utterance["end_ms"],
            utterance["text"]
        ]),
        json!([
            "123456789012345678",
            "Alice",
            1796688000123_i64,
            1796688000143_i64,
            "synthetic fixture speech"
        ])
    );
    assert_eq!(
        store
            .search_utterances("fixture", "synthetic")
            .unwrap()
            .len(),
        1
    );
    assert!(
        store
            .search_utterances("fixture", "partial")
            .unwrap()
            .is_empty()
    );
    let summary = json!(store.get_summary(id).unwrap().unwrap());
    assert_eq!(summary["model_used"], "fake:fixture");
    assert_eq!(
        summary["notes"],
        json!({
            "title": "", "tldr": "Fake summary.", "topics": [{"title": "Topic", "points": ["point"]}],
            "decisions": ["decided x"], "openQuestions": ["q?"],
            "actionItems": [{"assignee": "Alice", "task": "do thing"}],
        })
    );
    assert_eq!(
        summary["talktime"],
        json!([{"displayName": "Alice", "ms": 20, "words": 3, "pct": 100}])
    );
    assert_eq!(summary["timings"]["tracks"], 1);
    for field in ["transcribeMs", "summarizeMs"] {
        assert!(summary["timings"][field].as_f64().unwrap() >= 0.0);
    }
    assert_iso(summary["created_at"].as_str().unwrap());
    let todos = store
        .list_todos("fixture", store::TodoFilter::default())
        .unwrap();
    assert_eq!(todos.len(), 1);
    let todo = json!(todos[0]);
    assert_eq!(todo["task"], "do thing");
    assert_eq!(todo["assignee"], "Alice");
    assert_eq!(todo["created_at"], "2026-12-07T21:20:00.000Z");
    assert_eq!(
        todo["assignees"],
        json!([{"userId": "123456789012345678", "name": "Alice"}])
    );
    assert_eq!(
        store::config::get_guild_config(&store, "fixture")
            .unwrap()
            .stt_provider
            .as_deref(),
        Some("openai")
    );
    assert!(!audio_dir.exists());
}

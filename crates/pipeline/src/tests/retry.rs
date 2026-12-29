use std::fs;

use serde_json::json;
use store::{Store, config::set_guild_config};
use stt_client::SttEnv;
use summarizers::Env;

use crate::{
    RETRYABLE_STATUSES, RetryAction, RetryOptions, retry_meeting, retry_plan,
    summarize_saved_transcript,
};

use super::{TestDir, TestServer, fake_cfg, seed, utterance};

fn save_pcm(dir: &TestDir, id: i64) -> std::path::PathBuf {
    let audio = dir.path().join("audio").join(id.to_string());
    fs::create_dir_all(&audio).unwrap();
    fs::write(audio.join(pcm_track::pcm_name("1", 0)), b"x").unwrap();
    audio
}

fn save_transcript(store: &Store, id: i64, complete: Option<bool>, text: &str) {
    store
        .replace_utterances(
            id,
            &[utterance("Alice", 0, 5, text)],
            complete.unwrap_or_default(),
        )
        .unwrap();
    if complete.is_none() {
        store.set_transcription_complete(id, None).unwrap();
    }
    store
        .set_meeting_status(id, "summary_failed", None)
        .unwrap();
}

#[test]
fn retry_plan_re_summarize_when_utterances_exist() {
    let dir = TestDir::new();
    let (store, id) = seed();
    save_transcript(&store, id, None, "hi");
    let plan = retry_plan(&store, id, dir.path()).unwrap();
    assert!(plan.ok);
    assert_eq!(plan.action, RetryAction::Resummarize);
}

#[test]
fn retry_plan_re_summarizes_a_known_complete_transcript_even_when_pcm_remains() {
    let dir = TestDir::new();
    let (store, id) = seed();
    save_transcript(&store, id, Some(true), "hi");
    save_pcm(&dir, id);
    assert_eq!(
        retry_plan(&store, id, dir.path()).unwrap().action,
        RetryAction::Resummarize
    );
}

#[test]
fn retry_plan_retranscribes_an_explicitly_incomplete_transcript_when_pcm_remains() {
    let dir = TestDir::new();
    let (store, id) = seed();
    save_transcript(&store, id, Some(false), "partial");
    save_pcm(&dir, id);
    assert_eq!(
        retry_plan(&store, id, dir.path()).unwrap().action,
        RetryAction::Retranscribe
    );
}

#[test]
fn retry_plan_conservatively_retranscribes_a_legacy_unknown_transcript_when_pcm_remains() {
    let dir = TestDir::new();
    let (store, id) = seed();
    save_transcript(&store, id, None, "possibly partial");
    save_pcm(&dir, id);
    assert_eq!(
        store
            .get_meeting(id)
            .unwrap()
            .unwrap()
            .transcription_complete,
        None
    );
    assert_eq!(
        retry_plan(&store, id, dir.path()).unwrap().action,
        RetryAction::Retranscribe
    );
}

#[test]
fn retry_plan_retranscribe_when_pcm_exists_but_no_utterances() {
    let dir = TestDir::new();
    let (store, id) = seed();
    store
        .set_meeting_status(id, "transcription_failed", None)
        .unwrap();
    save_pcm(&dir, id);
    let plan = retry_plan(&store, id, dir.path()).unwrap();
    assert!(plan.ok);
    assert_eq!(plan.action, RetryAction::Retranscribe);
}

#[tokio::test]
async fn retry_rejects_a_noncanonical_pcm_user_id_before_changing_the_meeting() {
    let dir = TestDir::new();
    let (store, id) = seed();
    store
        .set_meeting_status(id, "transcription_failed", None)
        .unwrap();
    let audio = save_pcm(&dir, id);
    let malformed = audio.join("01_0.pcm");
    fs::rename(audio.join("1_0.pcm"), &malformed).unwrap();

    let error = retry_meeting(
        &store,
        id,
        RetryOptions {
            data_dir: dir.path(),
            env: &Env::default(),
            stt_env: &SttEnv::default(),
            deliver: None,
        },
    )
    .await
    .unwrap_err();

    assert_eq!(error.message, "Invalid PCM track user ID: 01_0.pcm");
    assert_eq!(
        store.get_meeting(id).unwrap().unwrap().status,
        "transcription_failed"
    );
    assert!(malformed.exists());
}

#[test]
fn retry_plan_unrecoverable_when_no_utterances_and_no_audio() {
    let dir = TestDir::new();
    let (store, id) = seed();
    store
        .set_meeting_status(id, "transcription_failed", None)
        .unwrap();
    let plan = retry_plan(&store, id, dir.path()).unwrap();
    assert!(!plan.ok);
    assert_eq!(plan.action, RetryAction::None);
    assert_eq!(
        plan.reason,
        Some("No transcript and no saved audio remain for this meeting, so it cannot be retried.")
    );
}

#[tokio::test]
async fn retry_resummarizes_cleans_complete_audio_and_logs_delivery_failure() {
    let dir = TestDir::new();
    let log = dir.path().join("retry.log");
    let subscriber = tracing_subscriber::fmt()
        .with_ansi(false)
        .with_writer(fs::File::create(&log).unwrap())
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);
    let (store, id) = seed();
    save_transcript(&store, id, Some(true), "ship on friday");
    let audio = save_pcm(&dir, id);
    set_guild_config(
        &store,
        "g",
        json!({"summarizerProvider": "fake"}).as_object().unwrap(),
    )
    .unwrap();
    let deliver: &crate::Delivery<'_> =
        &|_, _, _| Box::pin(async { Err(crate::Error::new("Missing Permissions")) });

    let result = retry_meeting(
        &store,
        id,
        RetryOptions {
            data_dir: dir.path(),
            env: &Env::default(),
            stt_env: &SttEnv::default(),
            deliver: Some(deliver),
        },
    )
    .await
    .unwrap();
    assert_eq!(
        json!(result),
        json!({"ok": true, "action": "resummarize", "status": "done"})
    );
    assert_eq!(store.get_meeting(id).unwrap().unwrap().status, "done");
    assert!(!audio.exists());
    let summary = store.get_summary(id).unwrap().unwrap();
    assert_eq!(summary.notes["tldr"], "Fake summary.");
    assert!(summary.timings.is_null());
    let logs = fs::read_to_string(log).unwrap();
    assert!(logs.contains("Could not post meeting notes"));
    assert!(logs.contains(&format!("meeting_id={id}")));
    assert!(logs.contains("Missing Permissions"));
}

#[test]
fn retryable_statuses_covers_the_failure_states() {
    assert_eq!(
        RETRYABLE_STATUSES,
        ["transcription_failed", "summary_failed"]
    );
    assert!(!RETRYABLE_STATUSES.contains(&"done"));
}

#[tokio::test]
async fn retry_meeting_missing_meeting_omits_status_and_empty_from_json() {
    let dir = TestDir::new();
    let (store, id) = seed();
    let result = retry_meeting(
        &store,
        id + 1,
        RetryOptions {
            data_dir: dir.path(),
            env: &Env::default(),
            stt_env: &SttEnv::default(),
            deliver: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(
        json!(result),
        json!({"ok": false, "action": "none", "reason": "Meeting not found."})
    );
}

#[tokio::test]
async fn retry_preserves_status_when_the_summarizer_key_is_missing() {
    let dir = TestDir::new();
    let (store, id) = seed();
    save_transcript(&store, id, None, "existing");
    set_guild_config(
        &store,
        "g",
        json!({"summarizerProvider": "openai"}).as_object().unwrap(),
    )
    .unwrap();

    let result = retry_meeting(
        &store,
        id,
        RetryOptions {
            data_dir: dir.path(),
            env: &Env::default(),
            stt_env: &SttEnv::default(),
            deliver: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(
        json!(result),
        json!({
            "ok": false, "action": "resummarize", "status": "summary_failed",
            "reason": "OPENAI_API_KEY is not set in .env",
        })
    );
    assert_eq!(
        store.get_meeting(id).unwrap().unwrap().status,
        "summary_failed"
    );
}

#[tokio::test]
async fn summarize_saved_transcript_replaces_the_summary_without_changing_status() {
    let (store, id) = seed();
    save_transcript(&store, id, Some(true), "already stored");
    store
        .save_summary(
            id,
            &json!({"tldr":"old"}),
            &json!([]),
            None,
            None,
            Some(&json!({"tracks": 4})),
        )
        .unwrap();
    let result = summarize_saved_transcript(&store, id, &fake_cfg(), &Env::default())
        .await
        .unwrap();
    assert_eq!(result.notes.tldr, "Fake summary.");
    assert_eq!(
        store.get_meeting(id).unwrap().unwrap().status,
        "summary_failed"
    );
    let summary = store.get_summary(id).unwrap().unwrap();
    assert_eq!(summary.notes["tldr"], "Fake summary.");
    assert!(summary.timings.is_null());
}

#[tokio::test]
async fn a_failed_auto_todo_insert_rolls_back_the_summary_and_todo_changes() {
    let (store, id) = seed();
    save_transcript(&store, id, Some(true), "already stored");
    store
        .save_summary(id, &json!({"tldr":"old"}), &json!([]), None, None, None)
        .unwrap();
    store
        .seed_todos(
            id,
            "g",
            &[store::ActionItem {
                assignee: Some("Alice".into()),
                task: "old task".into(),
            }],
            None,
        )
        .unwrap();
    store
        .with_connection(|db| {
            db.execute_batch(
                "CREATE TEMP TRIGGER fail_todo_insert AFTER INSERT ON todos
                 BEGIN SELECT RAISE(FAIL, 'forced to-do write failure'); END;",
            )?;
            Ok(())
        })
        .unwrap();

    let error = summarize_saved_transcript(&store, id, &fake_cfg(), &Env::default())
        .await
        .expect_err("to-do insertion failed");
    assert!(error.message.contains("forced to-do write failure"));
    assert_eq!(store.get_summary(id).unwrap().unwrap().notes["tldr"], "old");
    let todos = store.list_todos("g", Default::default()).unwrap();
    assert_eq!(todos.len(), 1);
    assert_eq!(todos[0].task, "old task");
}

#[tokio::test]
async fn retranscribe_retry_finishes_and_logs_delivery_failure() {
    let dir = TestDir::new();
    let log = dir.path().join("retry.log");
    let subscriber = tracing_subscriber::fmt()
        .with_ansi(false)
        .with_writer(fs::File::create(&log).unwrap())
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);
    let (store, id) = seed();
    store
        .set_meeting_status(id, "transcription_failed", None)
        .unwrap();
    save_pcm(&dir, id);
    set_guild_config(
        &store,
        "g",
        json!({"summarizerProvider":"fake","sttProvider":"openai"})
            .as_object()
            .unwrap(),
    )
    .unwrap();
    let server = TestServer::transcriptions(json!({"text":"fixture speech"})).await;
    let key = dir.path().file_name().unwrap().to_str().unwrap();
    let deliver: &crate::Delivery<'_> =
        &|_, _, _| Box::pin(async { Err(crate::Error::new("Missing Permissions")) });
    let result = retry_meeting(
        &store,
        id,
        RetryOptions {
            data_dir: dir.path(),
            env: &Env::default(),
            stt_env: &SttEnv {
                openai_base_url: Some(&server.base_url),
                openai_api_key: Some(key),
                ..SttEnv::default()
            },
            deliver: Some(deliver),
        },
    )
    .await
    .unwrap();
    assert!(result.ok);
    assert_eq!(result.action, RetryAction::Retranscribe);
    assert_eq!(result.status.as_deref(), Some("done"));
    assert_eq!(store.get_meeting(id).unwrap().unwrap().status, "done");
    let logs = fs::read_to_string(log).unwrap();
    assert!(logs.contains("Could not post meeting notes"));
    assert!(logs.contains(&format!("meeting_id={id}")));
    assert!(logs.contains("Missing Permissions"));
}

#[tokio::test]
async fn retry_preserves_the_previous_summary_if_the_insert_fails() {
    let dir = TestDir::new();
    let (store, id) = seed();
    save_transcript(&store, id, Some(true), "already stored");
    store
        .set_meeting_status(id, "transcription_failed", None)
        .unwrap();
    set_guild_config(
        &store,
        "g",
        json!({"summarizerProvider": "fake"}).as_object().unwrap(),
    )
    .unwrap();
    store
        .save_summary(id, &json!({"tldr":"old"}), &json!([]), None, None, None)
        .unwrap();
    store
        .with_connection(|db| {
            db.execute_batch(
                "CREATE TEMP TRIGGER fail_summary_insert AFTER INSERT ON summaries
                 BEGIN SELECT RAISE(FAIL, 'forced summary write failure'); END;",
            )?;
            Ok(())
        })
        .unwrap();

    let error = retry_meeting(
        &store,
        id,
        RetryOptions {
            data_dir: dir.path(),
            env: &Env::default(),
            stt_env: &SttEnv::default(),
            deliver: None,
        },
    )
    .await
    .unwrap_err();
    assert!(error.message.contains("forced summary write failure"));
    assert_eq!(store.get_summary(id).unwrap().unwrap().notes["tldr"], "old");
    assert_eq!(
        store.get_meeting(id).unwrap().unwrap().status,
        "transcription_failed"
    );
}

#[tokio::test]
async fn retranscribing_keeps_pcm_on_failure_and_removes_it_after_empty_success() {
    let dir = TestDir::new();
    let (store, id) = seed();
    store
        .set_meeting_status(id, "transcription_failed", None)
        .unwrap();
    let audio = save_pcm(&dir, id);
    set_guild_config(
        &store,
        "g",
        json!({
            "summarizerProvider": "fake",
            "sttProvider": "openai",
        })
        .as_object()
        .unwrap(),
    )
    .unwrap();
    let server = TestServer::transcriptions(json!({"text": " "})).await;

    let mut stt_env = SttEnv {
        openai_base_url: Some(&server.base_url),
        ..SttEnv::default()
    };
    let env = Env::default();
    let result = retry_meeting(
        &store,
        id,
        RetryOptions {
            data_dir: dir.path(),
            env: &env,
            stt_env: &stt_env,
            deliver: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(
        json!(result),
        json!({
            "ok": false, "action": "retranscribe", "status": "transcription_failed",
            "reason": "Transcription failed — the STT sidecar may be down or unreachable. (All 1 track(s) failed transcription)",
        })
    );
    assert!(audio.join("1_0.pcm").exists());
    assert!(!audio.join("1_0.wav").exists());

    stt_env.openai_api_key = Some(super::SYNTHETIC_AUTH);
    let result = retry_meeting(
        &store,
        id,
        RetryOptions {
            data_dir: dir.path(),
            env: &env,
            stt_env: &stt_env,
            deliver: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(
        json!(result),
        json!({"ok": true, "action": "retranscribe", "status": "empty", "empty": true})
    );
    assert!(!audio.exists());
    assert_eq!(
        store
            .get_meeting(id)
            .unwrap()
            .unwrap()
            .transcription_complete,
        Some(1)
    );
    assert!(store.get_summary(id).unwrap().is_none());
}

#[tokio::test]
async fn preclaimed_retry_regenerates_notes_and_restores_status_on_setup_failure() {
    let dir = TestDir::new();
    let (store, id) = seed();
    save_transcript(&store, id, None, "the stored transcript");
    let env = Env::default();
    let stt_env = SttEnv::default();
    let opts = || RetryOptions {
        data_dir: dir.path(),
        env: &env,
        stt_env: &stt_env,
        deliver: None,
    };
    for provider in ["openai", "fake"] {
        set_guild_config(
            &store,
            "g",
            json!({"summarizerProvider": provider}).as_object().unwrap(),
        )
        .unwrap();
        let plan = retry_plan(&store, id, dir.path()).unwrap();
        assert!(
            store
                .claim_meeting_retry(plan.meeting.as_ref().unwrap())
                .unwrap()
        );
        let result = crate::retry_claimed_meeting(&store, plan, opts())
            .await
            .unwrap();
        if provider == "openai" {
            assert!(!result.ok);
            assert_eq!(
                store.get_meeting(id).unwrap().unwrap().status,
                "summary_failed"
            );
        } else {
            assert!(result.ok);
            assert_eq!(store.get_meeting(id).unwrap().unwrap().status, "done");
            assert!(store.get_summary(id).unwrap().is_some());
        }
    }
}

#[tokio::test]
async fn retry_refuses_a_recording_and_a_claimed_meeting() {
    let dir = TestDir::new();
    let (store, id) = seed();
    let audio = save_pcm(&dir, id);
    for status in ["recording", "processing"] {
        if status == "processing" {
            store
                .set_meeting_status(id, "transcription_failed", None)
                .unwrap();
            let meeting = store.get_meeting(id).unwrap().unwrap();
            assert!(store.claim_meeting_retry(&meeting).unwrap());
            assert!(!store.claim_meeting_retry(&meeting).unwrap());
        }
        let result = retry_meeting(
            &store,
            id,
            RetryOptions {
                data_dir: dir.path(),
                env: &Env::default(),
                stt_env: &SttEnv::default(),
                deliver: None,
            },
        )
        .await
        .unwrap();
        assert!(!result.ok);
        assert_eq!(result.action, RetryAction::None);
        assert_eq!(
            result.reason.as_deref(),
            Some("This meeting is still being recorded or processed.")
        );
        assert_eq!(store.get_meeting(id).unwrap().unwrap().status, status);
        assert_eq!(fs::read(audio.join("1_0.pcm")).unwrap(), b"x");
    }
}

#[tokio::test]
async fn partial_retry_keeps_pcm_until_a_complete_retry() {
    let dir = TestDir::new();
    let (store, id) = seed();
    let audio = save_pcm(&dir, id);
    let second = audio.join("2_1000.pcm");
    fs::write(&second, [0; 32]).unwrap();
    let blocked_wav = second.with_extension("wav");
    fs::create_dir(&blocked_wav).unwrap();
    store
        .set_meeting_status(id, "transcription_failed", None)
        .unwrap();
    set_guild_config(
        &store,
        "g",
        json!({"summarizerProvider": "fake", "sttProvider": "openai"})
            .as_object()
            .unwrap(),
    )
    .unwrap();
    let server = TestServer::transcriptions(json!({"text":"fixture speech"})).await;
    let key = dir.path().file_name().unwrap().to_str().unwrap();
    let env = Env::default();
    let stt_env = SttEnv {
        openai_base_url: Some(&server.base_url),
        openai_api_key: Some(key),
        ..SttEnv::default()
    };
    let options = || RetryOptions {
        data_dir: dir.path(),
        env: &env,
        stt_env: &stt_env,
        deliver: None,
    };

    assert!(retry_meeting(&store, id, options()).await.unwrap().ok);
    let plan = retry_plan(&store, id, dir.path()).unwrap();
    assert!(plan.ok);
    assert_eq!(plan.action, RetryAction::Retranscribe);
    let meeting = plan.meeting.unwrap();
    assert_eq!(meeting.status, "done");
    assert_eq!(meeting.transcription_complete, Some(0));
    assert_eq!(store.list_utterances(id).unwrap().len(), 1);
    assert!(audio.join("1_0.pcm").is_file());
    assert!(second.is_file());

    fs::remove_dir(blocked_wav).unwrap();
    assert!(retry_meeting(&store, id, options()).await.unwrap().ok);
    assert_eq!(store.list_utterances(id).unwrap().len(), 2);
    assert_eq!(
        store
            .get_meeting(id)
            .unwrap()
            .unwrap()
            .transcription_complete,
        Some(1)
    );
    assert!(!audio.exists());
    assert!(!retry_plan(&store, id, dir.path()).unwrap().ok);
}

#[tokio::test]
async fn retry_without_speech_keeps_the_transcript_notes_audio_and_retry() {
    let server = TestServer::transcriptions(json!({"text": " "})).await;
    let env = Env::default();
    let stt_env = SttEnv {
        openai_base_url: Some(&server.base_url),
        openai_api_key: Some(super::SYNTHETIC_AUTH),
        ..SttEnv::default()
    };
    for (status, complete, preclaimed) in [
        ("done", Some(false), false),
        ("done", Some(false), true),
        ("transcription_failed", Some(false), false),
        ("summary_failed", None, true),
    ] {
        let dir = TestDir::new();
        let (store, id) = seed();
        save_transcript(&store, id, complete, "keep this speech");
        store.set_meeting_status(id, status, None).unwrap();
        store
            .save_summary(id, &json!({"tldr":"old"}), &json!([]), None, None, None)
            .unwrap();
        set_guild_config(
            &store,
            "g",
            json!({"summarizerProvider": "fake", "sttProvider": "openai"})
                .as_object()
                .unwrap(),
        )
        .unwrap();
        let audio = save_pcm(&dir, id);
        let opts = RetryOptions {
            data_dir: dir.path(),
            env: &env,
            stt_env: &stt_env,
            deliver: None,
        };
        let result = if preclaimed {
            let plan = retry_plan(&store, id, dir.path()).unwrap();
            assert!(
                store
                    .claim_meeting_retry(plan.meeting.as_ref().unwrap())
                    .unwrap()
            );
            crate::retry_claimed_meeting(&store, plan, opts).await
        } else {
            retry_meeting(&store, id, opts).await
        }
        .unwrap();
        assert_eq!(
            json!(result),
            json!({
                "ok": false, "action": "retranscribe", "status": status,
                "reason": "The retry found no speech in the saved audio. Parley kept the existing transcript and audio.",
            })
        );
        let lines = store.list_utterances(id).unwrap();
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].content.text.as_deref(), Some("keep this speech"));
        assert_eq!(store.get_summary(id).unwrap().unwrap().notes["tldr"], "old");
        assert!(audio.join("1_0.pcm").is_file());
        let plan = retry_plan(&store, id, dir.path()).unwrap();
        assert!(plan.ok);
        assert_eq!(plan.action, RetryAction::Retranscribe);
    }
}

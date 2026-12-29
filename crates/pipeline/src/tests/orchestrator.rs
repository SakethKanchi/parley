use std::sync::atomic::{AtomicBool, Ordering};

use axum::{Router, http::StatusCode, routing::post};
use serde_json::json;
use store::{Meeting, Store, TodoFilter, config::GuildConfig};
use stt_client::SttError;
use summarizers::{Env, Fake, Summarizer};
use tokio::sync::mpsc;

use crate::{Delivery, Error, ProcessOptions, ProcessResult, Result, Track, process_meeting};

use super::{STARTED_AT, TestDir, TestServer, TestStt, fake_cfg, seed, utterance};

struct Run {
    _dir: TestDir,
    store: Store,
    id: i64,
    tracks: Vec<Track>,
    cfg: GuildConfig,
    env: Env,
    stt: TestStt,
}

impl Run {
    fn new(speakers: &[&str]) -> Self {
        let dir = TestDir::new();
        let tracks = dir.tracks(speakers);
        let (store, id) = seed();
        Self {
            _dir: dir,
            store,
            id,
            tracks,
            cfg: fake_cfg(),
            env: Env::default(),
            stt: TestStt::default(),
        }
    }

    fn meeting(&self) -> Meeting {
        self.store.get_meeting(self.id).unwrap().unwrap()
    }

    fn utterance_texts(&self) -> Vec<String> {
        self.store
            .list_utterances(self.id)
            .unwrap()
            .into_iter()
            .map(|u| u.content.text.unwrap())
            .collect()
    }

    fn options(&self) -> ProcessOptions<'_> {
        ProcessOptions {
            tracks: &self.tracks,
            cfg: &self.cfg,
            env: &self.env,
            transcriber: Ok(&self.stt),
            summarizer: None,
            deliver: None,
        }
    }

    async fn process<'a>(
        &'a self,
        summarizer: Option<&'a dyn Summarizer>,
        deliver: Option<&'a Delivery<'a>>,
    ) -> Result<ProcessResult> {
        process_meeting(
            &self.store,
            self.id,
            ProcessOptions {
                summarizer,
                deliver,
                ..self.options()
            },
        )
        .await
    }
}

#[tokio::test]
async fn process_meeting_transcribes_summarizes_stores_sets_done_delivers() {
    let mut run = Run::new(&["Alice"]);
    run.cfg.language = Some("fr".into());
    run.cfg.summary_language = Some("match".into());
    run.cfg.summary_prompt = Some("Synthetic custom prompt".into());
    let called = AtomicBool::new(false);
    let deliver: &Delivery<'_> = &|notes, talktime, meta| {
        assert!(!notes.tldr.is_empty());
        assert_eq!(talktime[0].display_name.as_deref(), Some("Alice"));
        assert_eq!(meta.channel_name, "general");
        assert_eq!(meta.date, STARTED_AT);
        assert_eq!(meta.attendees, ["Alice"]);
        assert_eq!(meta.summary_language.as_deref(), Some("fr"));
        assert_eq!(
            meta.summary_prompt.as_deref(),
            Some("Synthetic custom prompt")
        );
        assert_eq!(run.meeting().status, "done");
        assert!(run.store.get_summary(run.id).unwrap().is_some());
        called.store(true, Ordering::Relaxed);
        Box::pin(async { Ok(()) })
    };
    let result = run
        .process(Some(&Fake::default()), Some(deliver))
        .await
        .unwrap();
    assert!(result.delivered);
    assert!(called.load(Ordering::Relaxed));
    assert_eq!(run.meeting().status, "done");
    assert!(run.meeting().ended_at.is_some());
    assert_eq!(run.meeting().transcription_complete, Some(1));
    assert_eq!(run.utterance_texts(), ["hello team"]);
    assert_eq!(
        run.store
            .get_summary(run.id)
            .unwrap()
            .unwrap()
            .model_used
            .as_deref(),
        Some("fake:")
    );
}

#[tokio::test]
async fn process_meeting_marks_transcription_failed_and_rethrows_on_stt_error() {
    let run = Run::new(&["Alice"]);
    let stt_error = SttError::new("sidecar down");
    let error = process_meeting(
        &run.store,
        run.id,
        ProcessOptions {
            transcriber: Err(&stt_error),
            ..run.options()
        },
    )
    .await
    .unwrap_err();
    assert_eq!(error.message, "sidecar down");
    assert_eq!(
        error.user_message.as_deref(),
        Some("Transcription failed — the STT sidecar may be down or unreachable. (sidecar down)")
    );
    assert_eq!(run.meeting().status, "transcription_failed");
    assert_eq!(run.meeting().transcription_complete, Some(0));
}

#[tokio::test]
async fn process_meeting_keeps_a_meeting_alive_when_only_some_tracks_fail_transcription() {
    let mut run = Run::new(&["Alice", "Bob"]);
    run.stt = TestStt::replies([("Bob", Err("corrupt pcm"))]);
    let result = run.process(Some(&Fake::default()), None).await.unwrap();
    assert_eq!(run.meeting().status, "done");
    assert_eq!(run.meeting().transcription_complete, Some(0));
    assert_eq!(run.utterance_texts(), ["hello team"]);
    assert!(!result.complete);
    assert!(!result.notes.unwrap().tldr.is_empty());
    assert_eq!(result.talktime[0].display_name.as_deref(), Some("Alice"));
}

#[tokio::test]
async fn process_meeting_marks_transcription_failed_when_every_track_fails_no_partial_results() {
    let mut run = Run::new(&["Alice"]);
    run.stt = TestStt::replies([("Alice", Err("sidecar down"))]);
    let error = run.process(Some(&Fake::default()), None).await.unwrap_err();
    assert_eq!(error.message, "All 1 track(s) failed transcription");
    assert_eq!(
        error.user_message.as_deref(),
        Some(
            "Transcription failed — the STT sidecar may be down or unreachable. (All 1 track(s) failed transcription)"
        )
    );
    assert_eq!(run.meeting().status, "transcription_failed");
    assert_eq!(run.meeting().transcription_complete, Some(0));
    assert!(run.utterance_texts().is_empty());
}

#[tokio::test]
async fn process_meeting_rolls_back_transcript_replacement_and_fails_safely_when_persistence_throws()
 {
    let mut run = Run::new(&["Alice", "Bob"]);
    run.store
        .replace_utterances(run.id, &[utterance("Old", 0, 1, "preserve me")], true)
        .unwrap();
    run.store
        .with_connection(|db| {
            db.execute_batch(
                "
            CREATE TRIGGER fail_pipeline_replacement BEFORE INSERT ON utterances
            WHEN NEW.text = 'explode'
            BEGIN
              SELECT RAISE(ABORT, 'forced replacement failure');
            END;
        ",
            )?;
            Ok(())
        })
        .unwrap();
    run.stt = TestStt::replies([
        ("Alice", Ok(("first", &[1.0][..]))),
        ("Bob", Ok(("explode", &[1.0][..]))),
    ]);
    let error = run.process(Some(&Fake::default()), None).await.unwrap_err();
    assert!(error.message.contains("forced replacement failure"));
    assert_eq!(
        error.user_message,
        Some(format!(
            "Transcription could not be saved safely. ({})",
            error.message
        ))
    );
    assert_eq!(run.meeting().status, "transcription_failed");
    assert_eq!(run.utterance_texts(), ["preserve me"]);
    assert_eq!(run.meeting().transcription_complete, Some(1));
}

#[tokio::test]
async fn process_meeting_replaces_an_existing_partial_transcript_instead_of_appending_duplicates() {
    let mut run = Run::new(&["Alice"]);
    run.store
        .replace_utterances(run.id, &[utterance("Old", 0, 1, "old partial")], false)
        .unwrap();
    run.stt = TestStt::replies([("Alice", Ok(("replacement", &[1.0][..])))]);
    run.process(Some(&Fake::default()), None).await.unwrap();
    assert_eq!(run.utterance_texts(), ["replacement"]);
    assert_eq!(run.meeting().transcription_complete, Some(1));
}

#[tokio::test]
async fn process_meeting_without_speech_is_empty_first_and_keeps_an_existing_transcript_later() {
    let mut run = Run::new(&["Alice"]);
    run.stt = TestStt::replies([("Alice", Ok((" ", &[][..])))]);
    let result = run.process(Some(&Fake::default()), None).await.unwrap();
    assert!(result.empty);
    assert_eq!(run.meeting().status, "empty");

    run.store
        .replace_utterances(run.id, &[utterance("Alice", 0, 1, "keep me")], false)
        .unwrap();
    run.store
        .set_meeting_status(run.id, "recording", None)
        .unwrap();
    let error = run.process(Some(&Fake::default()), None).await.unwrap_err();
    assert!(error.user_message.unwrap().contains("found no speech"));
    assert_eq!(run.utterance_texts(), ["keep me"]);
    assert_eq!(run.meeting().status, "transcription_failed");
}

async fn reject_summarizer() -> TestServer {
    let (_, uploads) = mpsc::unbounded_channel();
    let app = Router::new().route(
        "/v1/chat/completions",
        post(|| async { (StatusCode::TOO_MANY_REQUESTS, "synthetic quota exceeded") }),
    );
    TestServer::start(app, uploads).await
}

fn use_local_openai(run: &mut Run, server: &TestServer) {
    run.cfg.summarizer_provider = Some("openai".into());
    run.cfg.summarizer_model = Some("primary".into());
    run.env.openai.base_url = server.base_url.clone();
    run.env.openai.api_key = Some(super::SYNTHETIC_AUTH.into());
}

#[tokio::test]
async fn process_meeting_marks_summary_failed_when_summarizer_throws() {
    let mut run = Run::new(&["Alice"]);
    let server = reject_summarizer().await;
    use_local_openai(&mut run, &server);
    let error = run.process(None, None).await.unwrap_err();
    assert!(error.message.contains("429"));
    assert_eq!(
        error.user_message.as_deref(),
        Some(
            "Quota or rate limit hit (429) on openai. You may be out of API credits, or requests are going too fast — check your provider's billing/quota."
        )
    );
    assert_eq!(run.meeting().status, "summary_failed");
    assert_eq!(run.utterance_texts(), ["hello team"]);
}

#[tokio::test]
async fn process_meeting_measures_and_stores_per_stage_timings_on_the_summary_row() {
    let mut run = Run::new(&["Alice"]);
    run.stt.delay = std::time::Duration::from_millis(5);
    run.process(Some(&Fake::default()), None).await.unwrap();
    let summary = run.store.get_summary(run.id).unwrap().unwrap();
    assert!(summary.timings["transcribeMs"].as_u64().unwrap() >= 5);
    assert!(summary.timings["summarizeMs"].as_u64().is_some());
    assert_eq!(summary.timings["tracks"], 1);
}

#[tokio::test]
async fn process_meeting_keeps_a_meeting_done_when_delivery_fails_notes_still_saved() {
    let run = Run::new(&["Alice"]);
    let deliver: &Delivery<'_> =
        &|_, _, _| Box::pin(async { Err(Error::new("missing permissions")) });
    let result = run
        .process(Some(&Fake::default()), Some(deliver))
        .await
        .unwrap();
    assert_eq!(run.meeting().status, "done");
    assert!(run.store.get_summary(run.id).unwrap().is_some());
    assert!(!result.delivered);
    assert_eq!(
        result.delivery_error.as_deref(),
        Some("missing permissions")
    );
}

#[tokio::test]
async fn process_meeting_reports_delivered_true_on_a_successful_post() {
    let run = Run::new(&["Alice"]);
    let deliver: &Delivery<'_> = &|_, _, _| Box::pin(async { Ok(()) });
    let result = run
        .process(Some(&Fake::default()), Some(deliver))
        .await
        .unwrap();
    assert!(result.delivered);
    assert_eq!(result.delivery_error, None);
}

#[tokio::test]
async fn process_meeting_seeds_todos_from_action_items() {
    let mut run = Run::new(&["Alice"]);
    run.cfg.summarizer_provider = Some("test".into());
    run.cfg.summarizer_model = Some("m".into());
    let fake = Fake {
        canned: Some(
            json!({ "tldr": "t", "actionItems": [{ "assignee": "Alice", "task": "do the thing" }] }),
        ),
        ..Fake::default()
    };
    run.process(Some(&fake), None).await.unwrap();
    let todos = run.store.list_todos("g", TodoFilter::default()).unwrap();
    assert_eq!(todos.len(), 1);
    assert_eq!(todos[0].task, "do the thing");
    assert_eq!(todos[0].assignee.as_deref(), Some("Alice"));
    assert_eq!(todos[0].created_at.as_str(), STARTED_AT);
}

#[tokio::test]
async fn process_meeting_uses_the_real_fallback_and_saves_its_model() {
    let mut run = Run::new(&["Alice"]);
    let server = reject_summarizer().await;
    use_local_openai(&mut run, &server);
    run.cfg.summarizer_fallback_provider = Some("fake".into());
    run.cfg.summarizer_fallback_model = Some("secondary".into());

    let result = run.process(None, None).await.unwrap();
    assert_eq!(run.meeting().status, "done");
    assert_eq!(result.notes.unwrap().tldr, "Fake summary.");
    let summary = run.store.get_summary(run.id).unwrap().unwrap();
    assert_eq!(summary.model_used.as_deref(), Some("fake:secondary"));
}

#[tokio::test]
async fn process_meeting_preserves_the_real_fallback_failure_message() {
    let mut run = Run::new(&["Alice"]);
    let server = reject_summarizer().await;
    use_local_openai(&mut run, &server);
    run.cfg.summarizer_fallback_provider = Some("openai".into());
    run.cfg.summarizer_fallback_model = Some("secondary".into());

    let error = run.process(None, None).await.unwrap_err();
    assert_eq!(run.meeting().status, "summary_failed");
    assert_eq!(
        error.user_message.as_deref(),
        Some(concat!(
            "Both summarizers failed. openai:primary — ",
            "Quota or rate limit hit (429) on openai:primary. You may be out of API credits, or requests are going too fast — check your provider's billing/quota. ",
            "Then openai:secondary — ",
            "Quota or rate limit hit (429) on openai:secondary. You may be out of API credits, or requests are going too fast — check your provider's billing/quota.",
        ))
    );
}

#[tokio::test]
async fn process_meeting_leaves_status_unchanged_if_summarizer_creation_fails() {
    let mut run = Run::new(&["Alice"]);
    run.cfg.summarizer_provider = Some("openai".into());
    let error = run.process(None, None).await.unwrap_err();
    assert!(error.message.contains("OPENAI_API_KEY"));
    assert_eq!(run.meeting().status, "recording");
    assert!(run.utterance_texts().is_empty());
}

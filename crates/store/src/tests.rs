use super::*;
use crate::{
    config::{get_guild_config, set_guild_config},
    people::{match_attendee, resolve_assignees, split_assignee_names},
    reconcile::reconcile_on_boot,
    secrets::{
        Settings, connection_status, is_secret_provider, set_connection, set_provider_key,
        upsert_env_line,
    },
    users::{hash_password, verify_password},
};
use serde_json::json;
use std::{fs, path::PathBuf};

const STARTED: &str = "2026-06-01T10:00:00.000Z";
const ENDED: &str = "2026-06-01T11:00:00.000Z";

fn meeting(store: &Store, guild: &str) -> i64 {
    store
        .create_meeting(Some(guild), Some("c"), Some("general"), Some(STARTED))
        .unwrap()
}

fn say(text: &str, time: i64) -> UtteranceContent {
    UtteranceContent {
        text: Some(text.into()),
        start_ms: Some(time),
        end_ms: Some(time + 1),
        ..UtteranceContent::default()
    }
}

fn item(assignee: Option<&str>, task: &str) -> ActionItem {
    ActionItem {
        assignee: assignee.map(str::to_owned),
        task: task.into(),
    }
}

fn assignee(id: Option<&str>, name: Option<&str>) -> TodoAssignee {
    TodoAssignee {
        user_id: id.map(str::to_owned),
        name: name.map(str::to_owned),
    }
}

fn tasks(store: &Store, guild: &str) -> Vec<Todo> {
    store.list_todos(guild, TodoFilter::default()).unwrap()
}

fn task_id(store: &Store, task: &str) -> i64 {
    tasks(store, "g")
        .iter()
        .find(|todo| todo.task == task)
        .unwrap()
        .id
}

fn test_dir() -> PathBuf {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/store-fixtures");
    fs::create_dir_all(&root).unwrap();
    let dir = root.join(format!(
        "rust-{}-{:016x}",
        std::process::id(),
        rand::random::<u64>()
    ));
    fs::create_dir(&dir).unwrap();
    dir
}

#[test]
fn meetings_transcripts_fts_and_json() {
    let store = Store::open(":memory:").unwrap();
    let id = meeting(&store, "g");
    let row = store.get_meeting(id).unwrap().unwrap();
    assert_eq!(row.status, "recording");
    assert_eq!(row.transcription_complete, None);
    assert_eq!(row.guild_id.as_deref(), Some("g"));
    store.add_attendee(id, Some("a"), Some("Alice")).unwrap();
    store.add_attendee(id, Some("a"), Some("Renamed")).unwrap();
    assert_eq!(
        store.list_attendees(id).unwrap()[0].display_name.as_deref(),
        Some("Alice")
    );
    assert_eq!(store.list_attendees(id).unwrap().len(), 1);
    store
        .replace_utterances(id, &[say("obsolete rocket", 0)], true)
        .unwrap();
    assert_eq!(
        store.search_utterances("g", "rocket").unwrap()[0].meeting_title,
        Value::Null
    );
    assert!(
        store
            .search_utterances("g", "rocket OR (")
            .unwrap()
            .is_empty()
    );
    store
        .replace_utterances(id, &[say("new transcript", 1)], true)
        .unwrap();
    assert!(store.search_utterances("g", "obsolete").unwrap().is_empty());
    assert_eq!(
        store
            .get_meeting(id)
            .unwrap()
            .unwrap()
            .transcription_complete,
        Some(1)
    );

    store
        .save_summary(
            id,
            &json!({"title": "Launch"}),
            &json!([{"displayName": "Alice", "ms": 1}]),
            Some("model"),
            None,
            Some(&json!({"tracks": 1})),
        )
        .unwrap();
    assert_eq!(
        store.search_utterances("g", "transcript").unwrap()[0].meeting_title,
        "Launch"
    );
    let summary = json!(store.get_summary(id).unwrap().unwrap());
    assert_eq!(summary["talktime"][0]["displayName"], "Alice");
    assert_eq!(summary["timings"]["tracks"], 1);
    assert!(summary.get("notes_json").is_none() && summary.get("talktime_json").is_none());

    store
        .set_meeting_status(id, "processing", Some(ENDED))
        .unwrap();
    assert_eq!(store.find_orphaned_meetings().unwrap()[0].id, id);
    store.set_meeting_status(id, "done", Some(STARTED)).unwrap();
    let recent = store.list_recent("g", None).unwrap().pop().unwrap();
    assert_eq!(recent.meeting.ended_at.as_deref(), Some(ENDED));
    assert_eq!(recent.utterance_count, 1);
    assert!(store.find_orphaned_meetings().unwrap().is_empty());
}

#[test]
fn transcript_replacement_rolls_back_after_insert_error() {
    let store = Store::open(":memory:").unwrap();
    let id = meeting(&store, "g");
    store
        .replace_utterances(id, &[say("preserve me", 0)], true)
        .unwrap();
    store
        .with_connection(|db| {
            db.execute_batch(
                "CREATE TRIGGER fail_replacement BEFORE INSERT ON utterances
             WHEN NEW.text = 'explode' BEGIN
               SELECT RAISE(ROLLBACK, 'forced replacement failure');
             END;",
            )?;
            Ok(())
        })
        .unwrap();
    let err = store
        .replace_utterances(id, &[say("first", 0), say("explode", 1)], false)
        .unwrap_err();
    assert!(err.to_string().contains("forced replacement failure"));
    assert_eq!(
        store.list_utterances(id).unwrap()[0]
            .content
            .text
            .as_deref(),
        Some("preserve me")
    );
    assert_eq!(
        store
            .get_meeting(id)
            .unwrap()
            .unwrap()
            .transcription_complete,
        Some(1)
    );
    assert_eq!(store.search_utterances("g", "preserve").unwrap().len(), 1);
    assert!(store.search_utterances("g", "first").unwrap().is_empty());
}

#[test]
fn claimed_merge_moves_transcript_only_if_every_meeting_is_inactive() {
    let store = Store::open(":memory:").unwrap();
    let target = meeting(&store, "g");
    let source = meeting(&store, "g");
    store.set_meeting_status(target, "empty", None).unwrap();
    store
        .replace_utterances(source, &[say("merged speech", 0)], true)
        .unwrap();
    let snapshot = store.get_meeting(target).unwrap().unwrap();
    assert!(matches!(
        store.merge_meetings_and_claim(&snapshot, &[source]),
        Err(Error::MeetingBusy)
    ));
    assert_eq!(store.get_meeting(target).unwrap().unwrap().status, "empty");
    assert_eq!(store.list_utterances(source).unwrap().len(), 1);
    store.set_meeting_status(source, "done", None).unwrap();
    store.set_meeting_status(target, "done", None).unwrap();
    assert!(matches!(
        store.merge_meetings_and_claim(&snapshot, &[source]),
        Err(Error::MeetingBusy)
    ));
    let snapshot = store.get_meeting(target).unwrap().unwrap();
    assert_eq!(
        store
            .merge_meetings_and_claim(&snapshot, &[source])
            .unwrap(),
        [source]
    );
    assert_eq!(
        store.get_meeting(target).unwrap().unwrap().status,
        "processing"
    );
    assert!(matches!(
        store.delete_meeting(target),
        Err(Error::MeetingBusy)
    ));
    assert!(store.get_meeting(source).unwrap().is_none());
    assert_eq!(store.list_utterances(target).unwrap().len(), 1);
}

#[test]
fn merge_refuses_a_missing_meeting_and_keeps_every_transcript() {
    let store = Store::open(":memory:").unwrap();
    let target = meeting(&store, "g");
    let source = meeting(&store, "g");
    let deleted = meeting(&store, "g");
    for id in [target, source, deleted] {
        store.set_meeting_status(id, "done", None).unwrap();
    }
    store
        .replace_utterances(source, &[say("keep this speech", 0)], true)
        .unwrap();
    let snapshot = store.get_meeting(deleted).unwrap().unwrap();
    store.delete_meeting(deleted).unwrap();
    for result in [
        store.merge_meetings(deleted, &[source]),
        store.merge_meetings_and_claim(&snapshot, &[source]),
        store.merge_meetings(target, &[source, deleted]),
    ] {
        assert!(matches!(result, Err(Error::NotFound(_))), "{result:?}");
        assert!(store.get_meeting(source).unwrap().is_some());
        let hits = store.search_utterances("g", "keep this speech").unwrap();
        assert_eq!(hits[0].utterance.meeting_id, Some(source));
    }
    store.delete_meeting(deleted).unwrap();
}

#[test]
fn merge_moves_only_touched_todos_and_delete_cleans_fts() {
    let store = Store::open(":memory:").unwrap();
    let target = meeting(&store, "g");
    let source = meeting(&store, "g");
    store.set_meeting_status(target, "done", None).unwrap();
    store.set_meeting_status(source, "done", None).unwrap();
    store
        .add_attendee(target, Some("dana"), Some("Dana"))
        .unwrap();
    store
        .add_attendee(source, Some("omar"), Some("Omar"))
        .unwrap();
    store
        .replace_utterances(target, &[say("hello", 0)], true)
        .unwrap();
    store
        .replace_utterances(source, &[say("goodbye", 1)], true)
        .unwrap();
    store
        .seed_todos(target, "g", &[item(Some("Dana"), "keep target")], None)
        .unwrap();
    store
        .seed_todos(
            source,
            "g",
            &[item(Some("Omar"), "keep source"), item(None, "drop source")],
            None,
        )
        .unwrap();
    let kept = task_id(&store, "keep source");
    store
        .update_todo(
            kept,
            &TodoPatch {
                done: Some(true),
                ..TodoPatch::default()
            },
        )
        .unwrap();
    store
        .save_summary(
            source,
            &json!({"title":"Source"}),
            &json!([]),
            None,
            None,
            None,
        )
        .unwrap();
    assert!(store.merge_meetings(target, &[]).unwrap().is_empty());
    assert!(store.merge_meetings(target, &[target]).unwrap().is_empty());
    assert_eq!(store.merge_meetings(target, &[source]).unwrap(), [source]);
    assert!(store.get_meeting(source).unwrap().is_none());
    assert!(store.get_summary(source).unwrap().is_none());
    assert_eq!(store.list_attendees(target).unwrap().len(), 2);
    assert_eq!(store.list_utterances(target).unwrap().len(), 2);
    assert_eq!(
        store.search_utterances("g", "goodbye").unwrap()[0]
            .utterance
            .meeting_id,
        Some(target)
    );
    assert_eq!(
        store.get_todo(kept).unwrap().unwrap().meeting_id,
        Some(target)
    );
    assert_eq!(tasks(&store, "g").len(), 2);
    store.delete_meeting(target).unwrap();
    assert!(store.get_meeting(target).unwrap().is_none());
    assert!(store.list_attendees(target).unwrap().is_empty());
    assert!(store.list_utterances(target).unwrap().is_empty());
    assert!(store.search_utterances("g", "goodbye").unwrap().is_empty());
    assert!(tasks(&store, "g").is_empty());
    store
        .with_connection(|db| {
            assert_eq!(
                db.query_row("SELECT COUNT(*) FROM todo_assignees", [], |r| r
                    .get::<_, i64>(0))?,
                0
            );
            Ok(())
        })
        .unwrap();
}

#[test]
fn replace_and_backfill_preserve_user_edits_and_dates() {
    let store = Store::open(":memory:").unwrap();
    let id = meeting(&store, "g");
    store
        .add_attendee(id, Some("dana"), Some("Dana Reyes"))
        .unwrap();
    store.add_attendee(id, Some("omar"), Some("Omar")).unwrap();
    let initial = [
        item(Some("Dana"), "original"),
        item(Some("Omar"), "deleted"),
        item(Some("Dana"), "checked"),
        item(None, "untouched"),
    ];
    assert_eq!(store.seed_todos(id, "g", &initial, None).unwrap(), 4);
    assert_eq!(store.seed_todos(id, "g", &initial, None).unwrap(), 0);
    let edited = task_id(&store, "original");
    let deleted = task_id(&store, "deleted");
    let checked = task_id(&store, "checked");
    store
        .update_todo(
            edited,
            &TodoPatch {
                task: Some("edited".into()),
                ..TodoPatch::default()
            },
        )
        .unwrap();
    assert!(store.delete_todo(deleted).unwrap());
    assert!(!store.delete_todo(deleted).unwrap());
    store
        .update_todo(
            checked,
            &TodoPatch {
                done: Some(true),
                ..TodoPatch::default()
            },
        )
        .unwrap();

    let replaced = [
        item(None, "  OrIGinal "),
        item(None, "deleted"),
        item(None, "CHECKED"),
        item(None, "fresh"),
    ];
    assert_eq!(
        store
            .replace_auto_todos(id, "g", &replaced, Some(STARTED))
            .unwrap(),
        1
    );
    assert_eq!(
        tasks(&store, "g")
            .iter()
            .map(|t| t.task.as_str())
            .collect::<Vec<_>>(),
        ["fresh", "checked", "edited"]
    );
    assert_eq!(
        store
            .list_todos(
                "g",
                TodoFilter {
                    open: true,
                    ..TodoFilter::default()
                }
            )
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        store
            .list_todos(
                "g",
                TodoFilter {
                    assignee: Some(None),
                    ..TodoFilter::default()
                }
            )
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        store
            .list_todos(
                "g",
                TodoFilter {
                    assignee: Some(Some("Dana")),
                    ..TodoFilter::default()
                }
            )
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        json!(store.list_assignees("g").unwrap()),
        json!([{"assignee":null},{"assignee":"Dana"}])
    );

    store.save_summary(id, &json!({"actionItems":[{"task":"backfilled"}, {"task":"original"}, {"task":"deleted"}, null]}), &json!([]), None, Some(ENDED), None).unwrap();
    assert_eq!(store.backfill_todos().unwrap(), 1);
    assert_eq!(store.backfill_todos().unwrap(), 0);
    assert!(tasks(&store, "g").iter().all(|t| t.created_at == ENDED));
    assert!(store.restore_todo(deleted).unwrap());
    assert_eq!(tasks(&store, "g").len(), 5);
    store
        .with_connection(|db| {
            db.execute("DELETE FROM summaries WHERE meeting_id = ?", [id])?;
            Ok(())
        })
        .unwrap();
    assert!(store.get_summary(id).unwrap().is_none());
    assert_eq!(tasks(&store, "g").len(), 5);
    assert_eq!(store.backfill_todos().unwrap(), 0);
    assert_eq!(
        tasks(&store, "g")
            .iter()
            .map(|todo| todo.created_at.as_str())
            .collect::<Vec<_>>(),
        [STARTED; 5]
    );
}

#[test]
fn todo_reassign_and_merge_are_atomic() {
    let store = Store::open(":memory:").unwrap();
    let id = meeting(&store, "g");
    store
        .add_attendee(id, Some("dana"), Some("Dana Reyes"))
        .unwrap();
    store.add_attendee(id, Some("omar"), Some("Omar")).unwrap();
    store
        .seed_todos(
            id,
            "g",
            &[
                item(Some("Dana"), "one"),
                item(Some("Dana"), "two"),
                item(Some("Omar"), "other"),
            ],
            None,
        )
        .unwrap();
    let one = task_id(&store, "one");
    let two = task_id(&store, "two");
    let other = task_id(&store, "other");
    let renamed = meeting(&store, "g");
    store
        .add_attendee(renamed, Some("dana"), Some("Dee R"))
        .unwrap();
    assert_eq!(
        store.get_todo(one).unwrap().unwrap().assignees[0]
            .name
            .as_deref(),
        Some("Dee R")
    );
    for (task, error) in [(" ", "INVALID"), ("one", "DUPLICATE")] {
        let result = store.update_todo(
            two,
            &TodoPatch {
                done: Some(true),
                task: Some(task.into()),
                ..TodoPatch::default()
            },
        );
        assert_eq!(result.unwrap_err().code(), Some(error));
    }
    assert_eq!(store.get_todo(two).unwrap().unwrap().done, 0);
    let reassigned = store
        .update_todo(
            other,
            &TodoPatch {
                done: Some(true),
                assignees: Some(vec![
                    assignee(Some("omar"), None),
                    assignee(None, Some(" Guest ")),
                ]),
                ..TodoPatch::default()
            },
        )
        .unwrap()
        .unwrap();
    assert_eq!(reassigned.assignee.as_deref(), Some("Omar, Guest"));
    assert_eq!(
        store.merge_todos(&[one]).unwrap_err().code(),
        Some("INVALID")
    );
    assert_eq!(
        store.merge_todos(&[one, 999]).unwrap_err().code(),
        Some("NOT_FOUND")
    );
    let foreign = meeting(&store, "other");
    store
        .seed_todos(foreign, "other", &[item(None, "foreign")], None)
        .unwrap();
    assert_eq!(
        store
            .merge_todos(&[one, tasks(&store, "other")[0].id])
            .unwrap_err()
            .code(),
        Some("INVALID")
    );
    let kept = store.merge_todos(&[other, one, other]).unwrap();
    assert_eq!(kept.id, one);
    assert_eq!(kept.done, 0);
    assert_eq!(
        json!(kept.assignees),
        json!([
            {"userId":"dana","name":"Dee R"},{"userId":"omar","name":"Omar"},{"userId":null,"name":"Guest"},
        ])
    );
    assert!(store.get_todo(other).unwrap().unwrap().deleted_at.is_some());
    let cleared = store
        .update_todo(
            one,
            &TodoPatch {
                assignees: Some(Vec::new()),
                ..TodoPatch::default()
            },
        )
        .unwrap()
        .unwrap();
    assert!(cleared.assignee.is_none() && cleared.assignees.is_empty());
}

#[test]
fn desktop_guilds_default_to_whisper_without_overwriting_existing_choices() {
    let store = Store::open(":memory:")
        .unwrap()
        .with_default_stt_provider("whisper");
    let existing = json!({"sttProvider":"sidecar"});
    set_guild_config(&store, "existing", existing.as_object().unwrap()).unwrap();
    let patch = json!({"language":"es"});
    set_guild_config(&store, "first-save", patch.as_object().unwrap()).unwrap();
    for (guild, provider) in [
        ("new", "whisper"),
        ("first-save", "whisper"),
        ("existing", "sidecar"),
    ] {
        let config = get_guild_config(&store, guild).unwrap();
        assert_eq!(config.stt_provider.as_deref(), Some(provider));
    }
}

#[test]
fn guild_defaults_patch_aggregation_and_timeline() {
    let store = Store::open(":memory:").unwrap();
    let defaults = get_guild_config(&store, "g").unwrap();
    assert_eq!(defaults.summarizer_provider.as_deref(), Some("gemini"));
    assert_eq!(defaults.summary_language.as_deref(), Some("en"));
    assert_eq!(defaults.stt_provider.as_deref(), Some("sidecar"));
    assert_eq!(defaults.summary_prompt, None);
    for patch in [
        json!({"guildId":"different", "summarizerProvider":"ollama", "whisperModel":"medium", "notesChannelId":"123"}),
        json!({"language":"es", "summaryLanguage":"de", "useThread":false, "autoJoin":false, "summaryPrompt":"Write notes.", "sttProvider":"openai", "sttModel":"whisper-1"}),
        json!({"autoJoinExcludedChannels":["11", "12"]}),
        json!({"notesChannelId":null}),
    ] {
        assert_eq!(
            set_guild_config(&store, "g", patch.as_object().unwrap()).unwrap()["guildId"],
            "g"
        );
    }
    let config = json!(get_guild_config(&store, "g").unwrap());
    for (key, expected) in [
        ("summarizerProvider", json!("ollama")),
        ("whisperModel", json!("medium")),
        ("notesChannelId", Value::Null),
        ("summaryLanguage", json!("de")),
        ("useThread", json!(false)),
        ("autoJoin", json!(false)),
        ("sttProvider", json!("openai")),
        ("sttModel", json!("whisper-1")),
        ("summaryPrompt", json!("Write notes.")),
        ("autoJoinExcludedChannels", json!(["11", "12"])),
    ] {
        assert_eq!(config[key], expected);
    }

    let now = timestamp();
    let first = store
        .create_meeting(Some("g"), None, None, Some(&now))
        .unwrap();
    let second = store
        .create_meeting(Some("g"), None, None, Some(&now))
        .unwrap();
    store
        .add_attendee(first, Some("dana"), Some("Dana"))
        .unwrap();
    store
        .add_attendee(second, Some("dana"), Some("Dee R"))
        .unwrap();
    store.set_meeting_status(first, "done", None).unwrap();
    store
        .set_meeting_status(second, "summary_failed", None)
        .unwrap();
    store
        .replace_utterances(first, &[say("launch", 0)], false)
        .unwrap();
    store.set_transcription_complete(first, None).unwrap();
    store
        .save_summary(
            first,
            &json!({"title":"Launch", "tldr":"Notes", "topics":[{}], "decisions":["Ship"]}),
            &json!([{"displayName":"Dana","ms":100,"words":10}]),
            None,
            None,
            None,
        )
        .unwrap();
    store
        .save_summary(
            second,
            &json!({}),
            &json!([{"displayName":"Dee R","ms":200,"words":20}]),
            None,
            None,
            None,
        )
        .unwrap();
    store
        .seed_todos(
            first,
            "g",
            &[item(None, "keep"), item(None, "delete")],
            None,
        )
        .unwrap();
    store.delete_todo(task_id(&store, "delete")).unwrap();
    store.upsert_guild("named", Some("Old label")).unwrap();
    store.upsert_guild("named", Some("New label")).unwrap();
    assert_eq!(
        json!(store.list_guilds().unwrap()),
        json!([{"guild_id":"g"},{"guild_id":"named"}])
    );
    assert_eq!(store.get_guild_names().unwrap()["named"], "New label");
    let rich = store.list_recent_rich("g", None).unwrap();
    assert!(rich[0].failed);
    assert_eq!(
        (
            rich[1].utterance_count,
            rich[1].action_count,
            rich[1].open_action_count
        ),
        (1, 1, 1)
    );
    assert_eq!((rich[1].topic_count, rich[1].decision_count), (1, 1));
    assert_eq!(rich[1].title, "Launch");
    let stats = store.guild_stats("g").unwrap();
    assert_eq!(
        (
            stats.total_meetings,
            stats.done_meetings,
            stats.people,
            stats.total_utterances,
            stats.todos.total
        ),
        (2, 1, 1, 1, 1)
    );
    assert_eq!(stats.total_talk_ms, 300);
    assert_eq!(
        json!(store.talk_time_leaderboard("g").unwrap()),
        json!([{"userId":"dana","displayName":"Dee R","ms":300,"words":30,"meetings":2}])
    );
    let timeline = store.meetings_timeline("g", Some(7)).unwrap();
    assert_eq!(timeline.len(), 7);
    assert_eq!(timeline.last().unwrap().count, 2);
    assert_eq!(timeline[0].count, 0);
}

#[test]
fn assignee_names_match_by_unambiguous_user() {
    let store = Store::open(":memory:").unwrap();
    let meeting = meeting(&store, "g");
    for (id, name) in [
        ("dana", "Dana Reyes"),
        ("omar", "Omar"),
        ("sam1", "Sam Lee"),
        ("sam2", "Sam Ortiz"),
    ] {
        store.add_attendee(meeting, Some(id), Some(name)).unwrap();
    }
    let attendees = store.list_attendees(meeting).unwrap();
    assert_eq!(
        split_assignee_names(Some("Dana & @Omar / Priya and Sam; Andrew, Dana")),
        ["Dana", "Omar", "Priya", "Sam", "Andrew"]
    );
    assert!(split_assignee_names(None).is_empty());
    assert_eq!(
        match_attendee("dana reyes", &attendees).user_id.as_deref(),
        Some("dana")
    );
    assert_eq!(
        match_attendee("Omar Kumar", &attendees)
            .display_name
            .as_deref(),
        Some("Omar")
    );
    assert_eq!(match_attendee("Sam", &attendees).user_id, None);
    assert_eq!(
        json!(resolve_assignees(
            Some("Dana, Dana Reyes, Guest"),
            &attendees
        )),
        json!([{"userId":"dana","displayName":"Dana Reyes"},{"userId":null,"displayName":"Guest"}])
    );
}

#[test]
fn verifies_a_hash_written_by_the_node_bot() {
    // Made by Node's `scryptSync(password, salt, 64)` (the v2.x users.js format), so existing
    // dashboard logins keep working after an upgrade from the Node bot.
    let node_hash = concat!(
        "scrypt$00112233445566778899aabbccddeeff$",
        "68d5ad2e1599bf8dbb37d69e2f9671a36bedb62eec2cb41df2fc47d62ef8b57b",
        "93409fb7799d5112e2a9b165c69728f5e296cfdbdf8509729c0de208646db015",
    );
    assert!(verify_password("node-format-vector", node_hash));
    assert!(!verify_password("node-format-vectoR", node_hash));
}

#[test]
fn a_session_with_an_invalid_expiry_is_rejected_and_deleted() {
    let store = Store::open(":memory:").unwrap();
    store.install_users().unwrap();
    let session = store.create_session(1, None).unwrap();
    store
        .with_connection(|db| {
            db.execute(
                "UPDATE sessions SET expires_at = 'garbage' WHERE token = ?",
                [&session.token],
            )?;
            Ok(())
        })
        .unwrap();
    assert!(store.get_session_user(&session.token).unwrap().is_none());
    store
        .with_connection(|db| {
            let count: i64 = db.query_row(
                "SELECT COUNT(*) FROM sessions WHERE token = ?",
                [&session.token],
                |row| row.get(0),
            )?;
            assert_eq!(count, 0);
            Ok(())
        })
        .unwrap();
}

#[test]
fn users_passwords_and_sessions() {
    let password = format!("test {:032x} password", rand::random::<u128>());
    let hash = hash_password(&password);
    assert!(verify_password(&password, &hash));
    assert!(!verify_password("wrong", &hash));
    assert!(!verify_password(&password, &hash[..hash.len() - 2]));
    assert!(!verify_password("wrong", "unknown"));
    let store = Store::open(":memory:").unwrap();
    store.install_users().unwrap();
    store.install_users().unwrap();
    assert_eq!(store.count_users().unwrap(), 1);
    assert!(store.default_password_active().unwrap());
    let password = format!("test {:032x} password", rand::random::<u128>());
    let admin_name = "admin";
    let admin = store.authenticate(" ADMIN ", admin_name).unwrap().unwrap();
    assert!(admin.is_admin && admin.must_change_password);
    store.set_password(admin.id, &password).unwrap();
    assert!(!store.default_password_active().unwrap());
    assert!(store.authenticate("admin", "admin").unwrap().is_none());

    let new_user = || NewUser {
        username: " Test ",
        email: Some("test@example.invalid"),
        password: &password,
        is_admin: true,
        must_change_password: false,
    };
    let user = store.create_user(new_user()).unwrap();
    assert!(matches!(
        store.create_user(new_user()),
        Err(Error::Duplicate(_))
    ));
    assert_eq!(store.list_users().unwrap()[1].email, user.email);
    assert_eq!(store.count_admins().unwrap(), 2);
    store
        .update_user(
            user.id,
            UserPatch {
                email: Some(None),
                is_admin: Some(false),
            },
        )
        .unwrap();
    assert_eq!(store.count_admins().unwrap(), 1);
    assert!(store.get_user(user.id).unwrap().unwrap().email.is_none());
    assert!(store.authenticate(" TEST ", &password).unwrap().is_some());

    let live = store.create_session(user.id, None).unwrap();
    let expired = store.create_session(user.id, Some(-1000)).unwrap();
    assert_eq!(live.token.len(), 64);
    assert_eq!(
        store.get_session_user(&live.token).unwrap().unwrap().id,
        user.id
    );
    assert!(store.get_session_user(&expired.token).unwrap().is_none());
    store.delete_session(&live.token).unwrap();
    assert!(store.get_session_user(&live.token).unwrap().is_none());
    let expired = store.create_session(user.id, Some(-1000)).unwrap();
    store.purge_expired_sessions().unwrap();
    let count = |token: &str| {
        store
            .with_connection(|db| {
                Ok(db.query_row(
                    "SELECT COUNT(*) FROM sessions WHERE token = ?",
                    [token],
                    |r| r.get::<_, i64>(0),
                )?)
            })
            .unwrap()
    };
    assert_eq!(count(&expired.token), 0);
    let live = store.create_session(user.id, None).unwrap();
    store.delete_user_sessions(user.id).unwrap();
    assert_eq!(count(&live.token), 0);
    let live = store.create_session(user.id, None).unwrap();
    store.delete_user(user.id).unwrap();
    assert_eq!(count(&live.token), 0);
    assert!(store.get_user(user.id).unwrap().is_none());
}

#[test]
fn authenticating_an_unknown_username_returns_none() {
    let store = Store::open(":memory:").unwrap();
    store.install_users().unwrap();
    let password = format!("{:032x}", rand::random::<u128>());
    assert!(store.authenticate("unknown", &password).unwrap().is_none());
}

#[test]
fn reconciliation_keeps_retryable_audio() {
    let root = test_dir();
    let store = Store::open(":memory:").unwrap();
    let recording = meeting(&store, "g");
    let processing = meeting(&store, "g");
    let done = meeting(&store, "g");
    let failed = meeting(&store, "g");
    store
        .set_meeting_status(processing, "processing", None)
        .unwrap();
    store.set_meeting_status(done, "done", None).unwrap();
    store
        .set_meeting_status(failed, "summary_failed", None)
        .unwrap();
    for id in [recording, processing, done, failed, 999] {
        fs::create_dir(root.join(id.to_string())).unwrap();
    }
    fs::create_dir(root.join("notes")).unwrap();
    let result = reconcile_on_boot(&store, &root).unwrap();
    assert_eq!((result.orphan_meetings, result.swept_dirs), (2, 2));
    assert_eq!(
        store.get_meeting(processing).unwrap().unwrap().status,
        "transcription_failed"
    );
    assert!(root.join(recording.to_string()).is_dir());
    assert!(root.join(failed.to_string()).is_dir());
    assert!(!root.join(done.to_string()).exists());
    assert!(root.join("notes").is_dir());
    assert_eq!(
        reconcile_on_boot(&store, &root.join("missing"))
            .unwrap()
            .swept_dirs,
        0
    );
}

#[test]
fn reconciliation_keeps_partial_done_audio_and_skips_non_decimal_names() {
    let root = test_dir();
    let store = Store::open(":memory:").unwrap();
    let id = meeting(&store, "g");
    store.set_meeting_status(id, "done", None).unwrap();
    store
        .replace_utterances(id, &[say("partial", 0)], false)
        .unwrap();
    let saved = root.join(id.to_string());
    fs::create_dir(&saved).unwrap();
    fs::write(saved.join("1_0.pcm"), [0; 32]).unwrap();
    for name in ["0x999", "0b111", "0o77", "999.0", " 999 "] {
        fs::create_dir(root.join(name)).unwrap();
    }

    let result = reconcile_on_boot(&store, &root).unwrap();

    assert_eq!(result.swept_dirs, 0);
    assert!(saved.join("1_0.pcm").is_file());
    for name in ["0x999", "0b111", "0o77", "999.0", " 999 "] {
        assert!(root.join(name).is_dir());
    }
}

#[cfg(target_os = "linux")]
#[test]
fn reconciliation_does_not_count_a_failed_directory_removal() {
    let root = test_dir();
    let orphan = root.join("999999999");
    fs::create_dir(&orphan).unwrap();
    // Linux accepts the parent path, but appending the entry exceeds PATH_MAX.
    let audio_root = root.join("./".repeat((4094 - root.as_os_str().len()) / 2));
    assert_eq!(fs::read_dir(&audio_root).unwrap().count(), 1);
    let store = Store::open(":memory:").unwrap();

    let result = reconcile_on_boot(&store, &audio_root).unwrap();
    assert_eq!(result.swept_dirs, 0);
    assert!(orphan.is_dir());
    fs::remove_dir(orphan).unwrap();
    fs::remove_dir(root).unwrap();
}

#[test]
fn desktop_routes_credentials_to_secret_storage_and_other_settings_to_dotenv() {
    use crate::secrets::{COMMAND_WEBHOOK_SECRET, SecretWriter};
    use std::{collections::HashMap, sync::Arc};

    #[derive(Default)]
    struct MemorySecrets(Mutex<HashMap<String, String>>);

    impl SecretWriter for MemorySecrets {
        fn write(&self, key: &str, value: &str) -> Result<()> {
            let mut values = self.0.lock().unwrap();
            if value.is_empty() {
                values.remove(key);
            } else {
                values.insert(key.into(), value.into());
            }
            Ok(())
        }
    }

    let memory = Arc::new(MemorySecrets::default());
    let mut settings = Settings::default();
    settings.set_secret_writer(memory.clone());
    let path = test_dir().join("parley.env");
    let token = "not-a-real-token";
    let connection = set_connection(
        &mut settings,
        &path,
        &[
            ("discordToken", Some(token)),
            ("discordClientId", Some("42")),
        ],
    )
    .unwrap();
    assert!(connection.discord_token.set && settings.discord_token() == token);
    assert_eq!(connection.discord_client_id.value, "42");
    for (provider, var) in crate::secrets::PROVIDER_SECRETS {
        assert!(set_provider_key(&mut settings, &path, provider, "synthetic").is_ok());
        assert!(memory.0.lock().unwrap().contains_key(var));
        set_provider_key(&mut settings, &path, provider, "").unwrap();
        assert!(!memory.0.lock().unwrap().contains_key(var));
    }
    crate::secrets::set_command_webhook_secret(&mut settings, &path, "synthetic-signing-value")
        .unwrap();
    assert!(
        memory
            .0
            .lock()
            .unwrap()
            .contains_key(COMMAND_WEBHOOK_SECRET)
    );
    assert!(
        memory
            .0
            .lock()
            .unwrap()
            .get("DISCORD_TOKEN")
            .is_some_and(|value| value == token)
    );
    assert!(fs::read_to_string(path).unwrap() == "DISCORD_CLIENT_ID=42\n");
}

#[test]
fn saving_keychain_secrets_removes_their_plaintext_assignments() {
    use crate::secrets::SecretWriter;
    use std::sync::Arc;

    struct MemorySecret(Mutex<String>);

    impl SecretWriter for MemorySecret {
        fn write(&self, _: &str, value: &str) -> Result<()> {
            *self.0.lock().unwrap() = value.to_owned();
            Ok(())
        }
    }

    let memory = Arc::new(MemorySecret(Mutex::new(String::new())));
    let mut settings = Settings::default();
    settings.set_secret_writer(memory.clone());
    let path = test_dir().join("parley.env");
    fs::write(
        &path,
        concat!(
            "# copied settings\r\n",
            "DISCORD_TOKEN=old\r\n",
            "export DISCORD_TOKEN = 'older\r\n",
            "continued'\r\n",
            "NOTES='preserve these lines\r\n",
            "DISCORD_TOKEN=sample'\r\n",
            "STT_URL=http://localhost:8000\r\n",
        ),
    )
    .unwrap();
    let token = "synthetic";
    set_connection(&mut settings, &path, &[("discordToken", Some(token))]).unwrap();
    assert!(*memory.0.lock().unwrap() == token);
    assert!(
        fs::read_to_string(path).unwrap()
            == concat!(
                "# copied settings\r\n",
                "NOTES='preserve these lines\r\n",
                "DISCORD_TOKEN=sample'\r\n",
                "STT_URL=http://localhost:8000\r\n",
            )
    );
}

#[test]
fn a_failed_keychain_rollback_is_reported() {
    use crate::secrets::SecretWriter;
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };

    struct FailsAfterSave(AtomicBool);

    impl SecretWriter for FailsAfterSave {
        fn write(&self, _: &str, _: &str) -> Result<()> {
            if self.0.swap(true, Ordering::Relaxed) {
                return Err(Error::SecretStoreUnavailable);
            }
            Ok(())
        }
    }

    let mut settings = Settings::default();
    settings.set_secret_writer(Arc::new(FailsAfterSave(AtomicBool::new(false))));
    let error = set_connection(
        &mut settings,
        &test_dir(),
        &[
            ("discordToken", Some("synthetic")),
            ("discordClientId", Some("42")),
        ],
    )
    .unwrap_err();
    assert!(error.to_string().contains("rollback"));
    assert!(
        error
            .to_string()
            .contains(&Error::SecretStoreUnavailable.to_string())
    );
    assert!(settings.discord_token().is_empty());
}

#[test]
fn a_failed_dotenv_write_restores_the_previous_keychain_secret() {
    use crate::secrets::SecretWriter;
    use std::{collections::HashMap, sync::Arc};

    #[derive(Default)]
    struct MemorySecrets(Mutex<HashMap<String, String>>);

    impl SecretWriter for MemorySecrets {
        fn write(&self, key: &str, value: &str) -> Result<()> {
            self.0.lock().unwrap().insert(key.into(), value.into());
            Ok(())
        }
    }

    let memory = Arc::new(MemorySecrets::default());
    memory.write("DISCORD_TOKEN", "previous-token").unwrap();
    let mut settings = Settings::new(
        String::new(),
        String::new(),
        String::new(),
        String::new(),
        "previous-token".into(),
        "41".into(),
        String::new(),
    );
    settings.set_secret_writer(memory.clone());
    // A directory cannot be written as the dotenv file, so the save fails after the keychain.
    let result = set_connection(
        &mut settings,
        &test_dir(),
        &[
            ("discordToken", Some("not-a-real-token")),
            ("discordClientId", Some("42")),
        ],
    );
    assert!(result.is_err());
    assert_eq!(settings.discord_token(), "previous-token");
    assert_eq!(
        memory
            .0
            .lock()
            .unwrap()
            .get("DISCORD_TOKEN")
            .map(String::as_str),
        Some("previous-token")
    );
}

#[test]
fn unavailable_keychain_never_falls_back_to_dotenv() {
    use crate::secrets::SecretWriter;
    use std::sync::Arc;

    struct Unavailable;

    impl SecretWriter for Unavailable {
        fn write(&self, _: &str, _: &str) -> Result<()> {
            Err(Error::SecretStoreUnavailable)
        }
    }

    let path = test_dir().join("parley.env");
    fs::write(&path, "UPDATE_CHECK=weekly\n").unwrap();
    let mut settings = Settings::default();
    settings.set_secret_writer(Arc::new(Unavailable));
    let result = set_connection(
        &mut settings,
        &path,
        &[
            ("discordToken", Some("not-a-real-token")),
            ("discordClientId", Some("42")),
        ],
    );
    assert!(matches!(result, Err(Error::SecretStoreUnavailable)));
    assert!(settings.discord_token().is_empty() && settings.discord_client_id.is_empty());
    assert!(fs::read_to_string(path).unwrap() == "UPDATE_CHECK=weekly\n");
}

#[test]
fn replacing_an_env_token_preserves_dollar_patterns() {
    let path = test_dir().join("fixture-settings.txt");
    fs::write(&path, "A=1\nDISCORD_TOKEN=previous\nB=2\n").unwrap();
    let token = "synthetic-$$-$&-$`-$'";
    set_connection(
        &mut Settings::default(),
        &path,
        &[("discordToken", Some(token))],
    )
    .unwrap();

    let contents = fs::read_to_string(&path).unwrap();
    assert!(
        contents == format!("A=1\nDISCORD_TOKEN={token}\nB=2\n"),
        "saved .env value changed"
    );
}

#[cfg(unix)]
#[test]
fn saving_a_provider_key_creates_a_private_env_and_preserves_other_lines() {
    use std::os::unix::fs::{PermissionsExt, symlink};

    let dir = test_dir();
    let path = dir.join(".env");
    let mut settings = Settings::default();
    let key = format!("{:032x}", rand::random::<u128>());
    set_provider_key(&mut settings, &path, "openai", &key).unwrap();
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert!(fs::read_to_string(&path).unwrap() == format!("OPENAI_API_KEY={key}\n"));

    fs::write(&path, format!("# Keep\nOPENAI_API_KEY={key}\nWEB_UI=1\n")).unwrap();
    let link = dir.join(".env-link");
    symlink(".env", &link).unwrap();
    let next_key = format!("{:032x}", rand::random::<u128>());
    set_provider_key(&mut settings, &link, "openai", &next_key).unwrap();
    assert!(link.is_symlink());
    assert!(
        fs::read_to_string(&path).unwrap()
            == format!("# Keep\nOPENAI_API_KEY={next_key}\nWEB_UI=1\n")
    );
}

#[test]
fn an_invalid_connection_field_leaves_the_entire_patch_unsaved() {
    let path = test_dir().join(".env");
    let original = "DISCORD_CLIENT_ID=41\n";
    fs::write(&path, original).unwrap();
    let mut settings = Settings::default();
    settings.discord_client_id = "41".into();
    let before = json!(connection_status(&settings));
    let error = set_connection(
        &mut settings,
        &path,
        &[
            ("discordClientId", Some("42")),
            ("sttUrl", Some("file:///tmp/stt")),
        ],
    )
    .unwrap_err();
    assert!(matches!(error, Error::Invalid(_)));
    assert_eq!(json!(connection_status(&settings)), before);
    assert!(fs::read_to_string(&path).unwrap() == original);
}

#[test]
fn env_updates_reject_unicode_line_breaks_without_writing() {
    let path = test_dir().join(".env");
    let original = "WEB_UI=1\n";
    fs::write(&path, original).unwrap();
    let mut settings = Settings::default();
    for separator in ['\u{2028}', '\u{2029}'] {
        let key = format!("{:032x}{separator}WEB_UI=0", rand::random::<u128>());
        assert!(matches!(
            set_provider_key(&mut settings, &path, "openai", &key),
            Err(crate::Error::Invalid(
                "Value contains illegal control characters."
            ))
        ));
        assert!(fs::read_to_string(&path).unwrap() == original);
    }
}

#[test]
fn settings_show_presence_and_validate_before_writing() {
    assert_eq!(
        upsert_env_line("# A=old\nA=\nZ=1\n", "A", "new"),
        "# A=old\nA=new\nZ=1\n"
    );
    assert_eq!(upsert_env_line("A=1", "B", "2"), "A=1\nB=2\n");
    assert_eq!(
        upsert_env_line("A.+?=first\nAfoo=other", "A.+?", "new"),
        "A.+?=new\nAfoo=other"
    );
    assert!(is_secret_provider("gemini") && !is_secret_provider("ollama"));
    let path = test_dir().join("fixture-settings.txt");
    let mut settings = Settings::default();
    assert!(set_provider_key(&mut settings, &path, "ollama", "synthetic").is_err());
    assert!(set_provider_key(&mut settings, &path, "openai", "synthetic\nbad").is_err());
    assert!(!path.exists());
    assert!(
        set_provider_key(&mut settings, &path, "openai", " synthetic ")
            .unwrap()
            .openai
    );
    assert!(
        fs::read_to_string(&path)
            .unwrap()
            .lines()
            .any(|line| line.starts_with("OPENAI_API_KEY="))
    );
    assert!(
        !set_provider_key(&mut settings, &path, "openai", "")
            .unwrap()
            .openai
    );

    let status = set_connection(
        &mut settings,
        &path,
        &[
            ("unknown", Some("ignored")),
            ("discordToken", Some("synthetic")),
            ("discordClientId", Some(" 42 ")),
            ("sttUrl", Some("http://192.168.1.2:8000/")),
        ],
    )
    .unwrap();
    assert_eq!(
        json!(status),
        json!({
            "discordToken":{"set":true}, "discordClientId":{"set":true,"value":"42"},
            "sttUrl":{"set":true,"value":"http://192.168.1.2:8000/"}
        })
    );
    for invalid in ["file:///etc/passwd", "http://", "http://localhost:99999"] {
        assert!(set_connection(&mut settings, &path, &[("sttUrl", Some(invalid))]).is_err());
    }
    for blocked in [
        "http://169.254.169.254",
        "http://0xa9fea9fe",
        "http://metadata.google.internal",
        "http://[::]",
    ] {
        assert!(set_connection(&mut settings, &path, &[("sttUrl", Some(blocked))]).is_err());
    }
    set_connection(&mut settings, &path, &[("sttUrl", None)]).unwrap();
    assert_eq!(
        connection_status(&settings).stt_url.value,
        "http://127.0.0.1:8000"
    );
}

#[test]
fn remote_stt_override_requires_the_boot_setting() {
    let path = test_dir().join(".env");
    let mut settings = Settings::default();
    let url = "http://[::]";
    let patch = [("sttUrl", Some(url))];

    assert!(matches!(
        set_connection(&mut settings, &path, &patch),
        Err(crate::Error::Invalid(
            "STT URL points at a blocked address. Set ALLOW_REMOTE_STT=1 to override."
        ))
    ));
    assert!(!path.exists());

    settings.allow_remote_stt = true;
    let status = set_connection(&mut settings, &path, &patch).unwrap();
    assert_eq!(status.stt_url.value, url);
    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        format!("STT_URL={url}\n")
    );
}

#[test]
fn custom_commands_stay_scoped_to_their_server() {
    use crate::commands::{CommandContext, CommandKind, CommandSpec};
    let store = Store::open(":memory:").unwrap();
    let spec = CommandSpec {
        name: "digest".into(),
        description: "Summarize".into(),
        kind: CommandKind::Prompt,
        prompt: Some("List blockers".into()),
        webhook_url: None,
        context: CommandContext::Meeting,
        input_description: None,
        admin_only: false,
        private_reply: false,
    };
    let id = store.create_custom_command("g1", &spec).unwrap();
    assert!(matches!(
        store.create_custom_command("g1", &spec),
        Err(Error::Duplicate(_))
    ));
    store.create_custom_command("g2", &spec).unwrap();

    assert!(store.get_custom_command("g2", id).unwrap().is_none());
    assert!(matches!(
        store.update_custom_command("g2", id, &spec),
        Err(Error::NotFound(_))
    ));
    assert!(matches!(
        store.delete_custom_command("g2", id),
        Err(Error::NotFound(_))
    ));
    assert_eq!(
        store
            .find_custom_command("g1", "digest")
            .unwrap()
            .unwrap()
            .id,
        id
    );
    assert_eq!(store.list_custom_commands("g2").unwrap().len(), 1);
}

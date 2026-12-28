use rusqlite::params;
use serde::Serialize;
use serde_json::{Value, json};
use std::{fs, path::PathBuf};
use store::{
    ActionItem, NewUser, Store, TodoAssignee, TodoFilter, TodoPatch, UtteranceContent,
    config::{get_guild_config, set_guild_config},
    people::{match_attendee, resolve_assignees, split_assignee_names},
};

const STARTED: &str = "2026-06-12T10:00:00.000Z";
const ENDED: &str = "2026-06-12T10:30:00.000Z";

// Keep the fixture meeting and the timeline window relative to the test date.
fn golden(json: &str, today: chrono::NaiveDate) -> Value {
    serde_json::from_str(
        &json
            .replace("<local-noon>", &format!("{today}T12:00:00"))
            .replace("<day-2>", &(today - chrono::Days::new(2)).to_string())
            .replace("<day-1>", &(today - chrono::Days::new(1)).to_string())
            .replace("<day-0>", &today.to_string()),
    )
    .unwrap()
}

fn value(result: store::Result<impl Serialize>) -> Value {
    serde_json::to_value(result.unwrap()).unwrap()
}

fn schema(store: &Store) -> Value {
    store
        .with_connection(|db| {
            let mut stmt = db.prepare(
                "SELECT type, name, tbl_name, sql FROM sqlite_master ORDER BY type, name",
            )?;
            let rows = stmt.query_map([], |r| {
                Ok(json!({
                    "type": r.get::<_, String>(0)?, "name": r.get::<_, String>(1)?,
                    "tbl_name": r.get::<_, String>(2)?, "sql": r.get::<_, Option<String>>(3)?,
                }))
            })?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
        .unwrap()
}

fn compare(actual: &Value, expected: &Value) {
    let actual = actual.as_object().unwrap();
    let expected = expected.as_object().unwrap();
    assert_eq!(actual.len(), expected.len());
    for (key, value) in expected {
        assert_eq!(&actual[key], value, "{key}");
    }
}

fn snapshot(store: &Store, guild: &str, id: i64) -> Value {
    json!({
        "meeting": value(store.get_meeting(id)),
        "recent": value(store.list_recent(guild, None)),
        "orphaned": value(store.find_orphaned_meetings()),
        "attendees": value(store.list_attendees(id)),
        "utterances": value(store.list_utterances(id)),
        "search": value(store.search_utterances(guild, "launch")),
        "summary": value(store.get_summary(id)),
        "todos": value(store.list_todos(guild, TodoFilter::default())),
        "open": value(store.list_todos(guild, TodoFilter { open: true, ..TodoFilter::default() })),
        "filtered": value(store.list_todos(guild, TodoFilter { assignee: Some(Some("Dana & Omar")), ..TodoFilter::default() })),
        "unassigned": value(store.list_todos(guild, TodoFilter { assignee: Some(None), ..TodoFilter::default() })),
        "deleted": value(store.list_todos(guild, TodoFilter { include_deleted: true, ..TodoFilter::default() })),
        "todo": value(store.get_todo(1)),
        "assignees": value(store.list_assignees(guild)),
        "people": value(store.list_people(guild)),
        "guilds": value(store.list_guilds()),
        "guildNames": value(store.get_guild_names()),
        "rich": value(store.list_recent_rich(guild, None)),
        "stats": value(store.guild_stats(guild)),
        "emptyStats": value(store.guild_stats("missing")),
        "leaderboard": value(store.talk_time_leaderboard(guild)),
        "timeline": value(store.meetings_timeline(guild, Some(3))),
        "config": value(get_guild_config(store, guild)),
        "defaults": value(get_guild_config(store, "missing")),
    })
}

fn id(value: &Value, key: &str) -> i64 {
    value[key].as_i64().unwrap()
}

fn string<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap()
}

struct FixtureAuth {
    password: String,
    hash: String,
    session: String,
    expired: String,
}

impl FixtureAuth {
    fn new() -> Self {
        let password = format!("{:032x}", rand::random::<u128>());
        let hash = store::users::hash_password(&password);
        let token = || {
            format!(
                "{:032x}{:032x}",
                rand::random::<u128>(),
                rand::random::<u128>()
            )
        };
        Self {
            password,
            hash,
            session: token(),
            expired: token(),
        }
    }

    fn hydrate(&self, golden: &str) -> String {
        golden
            .replace("{{password}}", &self.password)
            .replace("{{passwordHash}}", &self.hash)
            .replace("{{session}}", &self.session)
            .replace("{{expired}}", &self.expired)
    }

    fn restore(&self, store: &Store, user_id: i64) {
        store
            .with_connection(|db| {
                assert_eq!(
                    db.execute(
                        "UPDATE users SET password_hash = ? WHERE id = ?",
                        params![self.hash, user_id],
                    )?,
                    1
                );
                // The frozen active session has a distant expiration so it survives fixture aging.
                assert_eq!(db.execute(
                "UPDATE sessions SET token = CASE WHEN expires_at = '9999-12-31T00:00:00.000Z'
                    THEN ?1 ELSE ?2 END WHERE user_id = ?3",
                params![self.session, self.expired, user_id],
            )?, 2);
                Ok(())
            })
            .unwrap();
    }
}

fn session_exists(store: &Store, token: &str) -> bool {
    store
        .with_connection(|db| {
            Ok(db.query_row(
                "SELECT EXISTS (SELECT 1 FROM sessions WHERE token = ?)",
                [token],
                |r| r.get(0),
            )?)
        })
        .unwrap()
}

fn assert_pragmas(store: &Store) {
    store
        .with_connection(|db| {
            let journal: String = db.query_row("PRAGMA journal_mode", [], |r| r.get(0))?;
            let busy: i64 = db.query_row("PRAGMA busy_timeout", [], |r| r.get(0))?;
            let foreign_keys: i64 = db.query_row("PRAGMA foreign_keys", [], |r| r.get(0))?;
            assert_eq!((journal.as_str(), busy, foreign_keys), ("wal", 5000, 1));
            Ok(())
        })
        .unwrap();
}

#[test]
fn frozen_node_reads_migrations_and_rust_writes() {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(format!(
        "../../target/store-parity/{:032x}",
        rand::random::<u128>()
    ));
    fs::create_dir_all(&dir).unwrap();
    for (file, bytes) in [
        ("node.db", include_bytes!("fixtures/node.sqlite").as_slice()),
        (
            "legacy.db",
            include_bytes!("fixtures/legacy.sqlite").as_slice(),
        ),
        (
            "interrupted.db",
            include_bytes!("fixtures/interrupted.sqlite").as_slice(),
        ),
        (
            "node-write.db",
            include_bytes!("fixtures/node-write.sqlite").as_slice(),
        ),
    ] {
        fs::write(dir.join(file), bytes).unwrap();
    }
    let today = chrono::Local::now().date_naive();
    let auth = FixtureAuth::new();
    let expected = golden(&auth.hydrate(include_str!("fixtures/goldens.json")), today);
    let ids = &expected["ids"];
    let node = Store::open(dir.join("node.db")).unwrap();
    node.install_users().unwrap();
    auth.restore(&node, id(ids, "userId"));
    assert_pragmas(&node);
    node.with_connection(|db| {
        db.execute(
            "UPDATE meetings SET started_at = ? WHERE id = ?",
            params![format!("{today}T12:00:00"), id(ids, "second")],
        )?;
        Ok(())
    })
    .unwrap();
    let first = id(ids, "first");
    compare(&snapshot(&node, "fixture", first), &expected["modern"]);
    assert!(
        node.search_utterances("fixture", "erased")
            .unwrap()
            .is_empty()
    );
    assert!(node.search_utterances("fixture", "old").unwrap().is_empty());
    assert_eq!(
        node.search_utterances("fixture", "merged").unwrap()[0]
            .utterance
            .meeting_id,
        Some(first)
    );

    let attendees = node.list_attendees(first).unwrap();
    let input = "Dana, Dana Reyes / Guest AND @Omar";
    assert_eq!(json!(split_assignee_names(Some(input))), expected["split"]);
    assert_eq!(json!(match_attendee("Dana", &attendees)), expected["match"]);
    assert_eq!(
        json!(resolve_assignees(Some(input), &attendees)),
        expected["resolve"]
    );

    use store::secrets::{
        Settings, connection_status, is_secret_provider, secret_status, set_connection,
        set_provider_key, upsert_env_line,
    };
    let mut settings = Settings::default();
    let settings_path = dir.join("rust-settings.txt");
    let initial = json!({
        "providers": secret_status(&settings),
        "connection": connection_status(&settings),
    });
    let providers =
        set_provider_key(&mut settings, &settings_path, "openai", " synthetic ").unwrap();
    let connection = set_connection(
        &mut settings,
        &settings_path,
        &[
            ("discordToken", Some(" synthetic ")),
            ("discordClientId", Some(" 42 ")),
            ("sttUrl", Some("http://192.168.1.2:8000/")),
        ],
    )
    .unwrap();
    assert_eq!(
        json!({
            "initial": initial, "providers": providers, "connection": connection,
            "upsert": upsert_env_line("# APP.X=comment\nAPP.X=old\nOTHER=value", "APP.X", "updated"),
            "providerNames": (["gemini", "ollama", "openai", "constructor"].map(is_secret_provider)),
        }),
        expected["settings"]
    );

    assert_eq!(value(node.count_users()), expected["userCount"]);
    assert_eq!(value(node.count_admins()), expected["adminCount"]);
    assert_eq!(
        value(node.default_password_active()),
        expected["defaultPassword"]
    );
    assert_eq!(value(node.list_users()), expected["users"]);
    assert_eq!(value(node.get_user(id(ids, "userId"))), expected["user"]);
    assert!(
        value(node.get_user_by_username(" FiXtUrE ")) == expected["rawUser"],
        "private user row mismatch"
    );
    assert_eq!(
        value(node.authenticate(" FiXtUrE ", string(&expected, "fixturePassword"))),
        expected["auth"]
    );
    assert_eq!(
        value(node.get_session_user(string(ids, "session"))),
        expected["sessionUser"]
    );
    let expired = string(ids, "expired");
    assert!(session_exists(&node, expired));
    let missing = json!({
        "meeting": value(node.get_meeting(id(ids, "removed"))),
        "merged": value(node.get_meeting(id(ids, "source"))),
        "todo": value(node.get_todo(99999)),
        "summary": value(node.get_summary(id(ids, "removed"))),
        "user": value(node.get_user(99999)),
        "rawUser": value(node.get_user_by_username("missing")),
        "expired": value(node.get_session_user(expired)),
        "session": value(node.get_session_user("")),
    });
    assert_eq!(missing, expected["missing"]);
    assert!(!session_exists(&node, expired));
    drop(node);

    for (file, schema_key) in [
        ("legacy.db", "legacySchema"),
        ("interrupted.db", "interruptedSchema"),
    ] {
        let legacy_path = dir.join(file);
        for _ in 0..2 {
            let legacy = Store::open(&legacy_path).unwrap();
            legacy.install_users().unwrap();
            compare(&snapshot(&legacy, "legacy", 1), &expected["legacy"]);
            assert_eq!(schema(&legacy), expected[schema_key]);
        }
    }

    let rust = Store::open(dir.join("rust.db")).unwrap();
    rust.install_users().unwrap();
    assert_pragmas(&rust);
    assert_eq!(schema(&rust), expected["schema"]);
    let create = |name| {
        rust.create_meeting(Some("cross"), Some("voice"), Some(name), Some(STARTED))
            .unwrap()
    };
    let first = create("Rust meeting");
    let source = create("Rust source");
    let removed = create("Rust deleted");
    rust.add_attendee(first, Some("dana"), Some("Dana"))
        .unwrap();
    rust.add_attendee(source, Some("omar"), Some("Omar"))
        .unwrap();
    let say = |text: &str, at| UtteranceContent {
        start_ms: Some(at),
        end_ms: Some(at + 1),
        text: Some(text.into()),
        ..UtteranceContent::default()
    };
    rust.replace_utterances(first, &[say("discarded transcript", 0)], false)
        .unwrap();
    rust.replace_utterances(first, &[say("rust launch", 0)], true)
        .unwrap();
    rust.replace_utterances(source, &[say("merged launch", 1)], true)
        .unwrap();
    rust.replace_utterances(removed, &[say("discarded meeting", 2)], true)
        .unwrap();
    rust.set_meeting_status(first, "processing", Some(ENDED))
        .unwrap();
    rust.set_meeting_status(first, "done", Some(STARTED))
        .unwrap();
    rust.save_summary(
        first,
        &json!({"title": "Rust title"}),
        &json!([]),
        Some("rust:model"),
        Some(ENDED),
        Some(&json!({"tracks": 1})),
    )
    .unwrap();
    rust.seed_todos(
        first,
        "cross",
        &[
            ActionItem {
                assignee: Some("Dana".into()),
                task: "rust task".into(),
            },
            ActionItem {
                assignee: None,
                task: "hide me".into(),
            },
        ],
        Some(ENDED),
    )
    .unwrap();
    let rows = rust.list_todos("cross", TodoFilter::default()).unwrap();
    let todo = rows.iter().find(|row| row.task == "rust task").unwrap().id;
    rust.update_todo(
        todo,
        &TodoPatch {
            done: Some(true),
            task: Some("rust edited".into()),
            assignees: Some(vec![TodoAssignee {
                user_id: Some("dana".into()),
                name: None,
            }]),
        },
    )
    .unwrap();
    rust.delete_todo(rows.iter().find(|row| row.task == "hide me").unwrap().id)
        .unwrap();
    rust.set_meeting_status(source, "done", None).unwrap();
    rust.set_meeting_status(removed, "done", None).unwrap();
    rust.merge_meetings(first, &[source]).unwrap();
    rust.delete_meeting(removed).unwrap();
    set_guild_config(
        &rust,
        "cross",
        json!({"summaryLanguage": "fr"}).as_object().unwrap(),
    )
    .unwrap();

    let password = format!("{:032x}", rand::random::<u128>());
    let user = rust
        .create_user(NewUser {
            username: " Rust ",
            email: Some("rust@example.invalid"),
            password: &password,
            is_admin: false,
            must_change_password: false,
        })
        .unwrap();
    let session = rust.create_session(user.id, None).unwrap();
    let expired = rust.create_session(user.id, Some(-1000)).unwrap();
    assert!(session_exists(&rust, &expired.token));
    let meeting = value(rust.get_meeting(first));
    assert_eq!(
        meeting,
        json!({"id": first, "guild_id": "cross", "channel_id": "voice", "channel_name": "Rust meeting",
            "started_at": STARTED, "ended_at": ENDED, "status": "done", "transcription_complete": 1})
    );
    assert_eq!(
        value(rust.list_attendees(first))
            .as_array()
            .unwrap()
            .iter()
            .map(|a| &a["display_name"])
            .collect::<Vec<_>>(),
        ["Dana", "Omar"]
    );
    assert_eq!(
        value(rust.list_utterances(first))
            .as_array()
            .unwrap()
            .iter()
            .map(|u| &u["text"])
            .collect::<Vec<_>>(),
        ["rust launch", "merged launch"]
    );
    assert_eq!(rust.search_utterances("cross", "launch").unwrap().len(), 2);
    assert!(
        rust.search_utterances("cross", "discarded")
            .unwrap()
            .is_empty()
    );
    let summary = value(rust.get_summary(first));
    assert_eq!(summary["notes"]["title"], "Rust title");
    assert_eq!(summary["timings"]["tracks"], 1);
    assert_eq!(
        rust.list_todos("cross", TodoFilter::default())
            .unwrap()
            .len(),
        1
    );
    let edited = value(rust.get_todo(todo));
    assert_eq!(edited["task"], "rust edited");
    assert_eq!(edited["touched"], 1);
    assert_eq!(edited["done"], 1);
    assert_eq!(
        edited["assignees"],
        json!([{"userId": "dana", "name": "Dana"}])
    );
    assert!(rust.get_meeting(removed).unwrap().is_none());
    assert!(rust.get_meeting(source).unwrap().is_none());
    assert_eq!(
        value(get_guild_config(&rust, "cross"))["summaryLanguage"],
        "fr"
    );
    assert_eq!(
        value(rust.authenticate(" RUST ", &password))["username"],
        "rust"
    );
    assert_eq!(
        value(rust.get_session_user(&session.token))["username"],
        "rust"
    );
    assert!(rust.get_session_user(&expired.token).unwrap().is_none());
    assert!(!session_exists(&rust, &expired.token));

    let auth = FixtureAuth::new();
    let output = golden(
        &auth.hydrate(include_str!("fixtures/node-write.json")),
        today,
    );
    let cross = &output["cross"];
    let rust = Store::open(dir.join("node-write.db")).unwrap();
    auth.restore(&rust, id(&output["publicUser"], "id"));
    let written = id(cross, "id");
    compare(&snapshot(&rust, "cross", written), &output["expected"]);
    assert_eq!(
        rust.get_meeting(written)
            .unwrap()
            .unwrap()
            .ended_at
            .as_deref(),
        Some(ENDED)
    );
    assert_eq!(
        rust.get_todo(id(cross, "todo")).unwrap().unwrap().task,
        "node edited"
    );
    assert!(rust.get_meeting(id(cross, "source")).unwrap().is_none());
    assert!(rust.get_meeting(id(cross, "removed")).unwrap().is_none());
    assert!(
        rust.search_utterances("cross", "deleted")
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        value(rust.authenticate("node", string(&output, "password"))),
        output["publicUser"]
    );
    assert_eq!(
        value(rust.get_session_user(string(cross, "session"))),
        output["publicUser"]
    );
    let expired = string(cross, "expired");
    assert!(session_exists(&rust, expired));
    assert!(rust.get_session_user(expired).unwrap().is_none());
    assert!(!session_exists(&rust, expired));

    // Both runtimes should leave a usable FTS index after compaction.
    rust.with_connection(|db| {
        db.execute(
            "INSERT INTO utterances_fts(utterances_fts) VALUES (?)",
            params!["optimize"],
        )?;
        Ok(())
    })
    .unwrap();
    assert_eq!(rust.search_utterances("cross", "launch").unwrap().len(), 3);
}

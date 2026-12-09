use std::{fs, path::Path, process::Command};

use delivery::{
    DEFAULT_CHUNK_LIMIT, Meeting, RenderMeta, chunk, group_action_items, notes_message,
    render_notes, thread_name,
};
use serde_json::{Value, json};
use serenity::model::id::ChannelId;

#[test]
fn notes_message_only_allows_user_mentions() {
    let content = "<@123> <@&456> @everyone @here";
    let payload = serde_json::to_value(notes_message(content)).unwrap();
    assert_eq!(
        payload["allowed_mentions"],
        json!({"parse":["users"], "users":[], "roles":[]})
    );
    assert_eq!(payload["content"], content);
}

fn launch_notes() -> Value {
    json!({
        "tldr": "We discussed the launch.",
        "topics": [{"title": "Launch", "points": ["date set", "owners assigned"]}],
        "decisions": ["Launch on Friday"],
        "openQuestions": ["Who writes the post?"],
        "actionItems": [
            {"assignee": "Alice", "task": "finish API"},
            {"assignee": "Alice", "task": "write tests"},
            {"assignee": null, "task": "book venue"}
        ]
    })
}

fn talktime() -> Vec<Value> {
    vec![
        json!({"displayName": "Alice", "ms": 60000, "words": 120, "pct": 75}),
        json!({"displayName": "Bob", "ms": 20000, "words": 40, "pct": 25}),
    ]
}

const META: RenderMeta<'static> = RenderMeta {
    channel_name: "general",
    date: "2026-06-04",
};

fn meeting() -> Meeting<'static> {
    Meeting {
        channel_id: ChannelId::new(1),
        channel_name: "general",
        started_at: "2026-06-04T10:00:00Z",
    }
}

#[test]
fn groups_action_items_by_assignee() {
    let notes = launch_notes();
    assert_eq!(
        group_action_items(notes["actionItems"].as_array().unwrap()),
        [
            (
                "Alice".into(),
                vec!["finish API".into(), "write tests".into()]
            ),
            ("Unassigned".into(), vec!["book venue".into()]),
        ],
    );
}

#[test]
fn renders_all_sections_and_per_person_tasks() {
    let markdown = render_notes(&launch_notes(), &talktime(), META);
    for text in [
        "We discussed the launch",
        "Launch on Friday",
        "Who writes the post",
        "**Alice**",
        "finish API",
        "Unassigned",
        "- Alice: 75%",
    ] {
        assert!(markdown.contains(text), "{text} missing from the notes");
    }
}

#[test]
fn renders_titled_and_untitled_headers() {
    let mut notes = launch_notes();
    assert!(
        render_notes(&notes, &talktime(), META)
            .starts_with("# 📝 Meeting Notes — general (2026-06-04)")
    );
    notes["title"] = json!("Launch plan");
    assert!(
        render_notes(&notes, &talktime(), META)
            .starts_with("# 📝 Launch plan\n_#general · 2026-06-04_")
    );
}

#[test]
fn names_threads_within_discord_limit() {
    let meeting = meeting();
    assert_eq!(
        thread_name(&json!({"title": "Launch plan"}), &meeting),
        "Launch plan · 2026-06-04",
    );
    assert_eq!(
        thread_name(&json!({"title": ""}), &meeting),
        "Notes — general 2026-06-04",
    );
    assert_eq!(
        thread_name(&json!({"title": "x".repeat(200)}), &meeting)
            .encode_utf16()
            .count(),
        100,
    );
}

#[test]
fn chunks_on_newlines() {
    let parts = chunk("a\nb\nc", 3);
    assert!(parts.iter().all(|part| part.encode_utf16().count() <= 3));
    assert_eq!(parts.join("\n"), "a\nb\nc");
}

#[test]
fn hard_splits_long_lines() {
    let text = "x".repeat(25);
    let parts = chunk(&text, 10);
    assert!(parts.iter().all(|part| part.encode_utf16().count() <= 10));
    assert_eq!(parts.concat(), text);
}

#[test]
fn omits_empty_optional_sections() {
    let markdown = render_notes(
        &json!({"tldr": "hi", "topics": [], "decisions": [], "openQuestions": [], "actionItems": []}),
        &[],
        RenderMeta {
            channel_name: "g",
            date: "d",
        },
    );
    for heading in [
        "## Topics",
        "## Decisions",
        "## Open Questions",
        "## Talk Time",
    ] {
        assert!(!markdown.contains(heading));
    }
    assert!(markdown.contains("## Action Items"));
    assert!(markdown.contains("_None._"));
}

#[test]
fn leaves_short_text_whole() {
    assert_eq!(chunk("short", DEFAULT_CHUNK_LIMIT), ["short"]);
}

#[test]
fn hard_split_keeps_carriage_returns_and_unicode_separators() {
    let text = "ab\rcd\u{2028}ef\u{2029}gh";
    let parts = chunk(text, 3);
    assert_eq!(parts, ["ab\r", "cd\u{2028}", "ef\u{2029}", "gh"]);
    assert_eq!(parts.concat(), text);
}

#[test]
fn boundaries_keep_surrogate_pairs_whole() {
    let text = "ab😀cd😀";
    let parts = chunk(text, 3);
    assert_eq!(parts, ["ab", "😀c", "d😀"]);
    assert!(parts.iter().all(|part| part.encode_utf16().count() <= 3));
    assert_eq!(parts.concat(), text);

    let prefix = "😀".repeat(49) + "x";
    let notes = json!({"title": format!("{prefix}😀")});
    assert_eq!(thread_name(&notes, &meeting()), prefix);
    let notes = json!({"title": "😀".repeat(51)});
    assert_eq!(thread_name(&notes, &meeting()), "😀".repeat(50));
}

#[test]
fn matches_node_goldens() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let status = Command::new("node")
        .current_dir(&root)
        .args(["test/fixtures/delivery/generate.mjs", "--write"])
        .status()
        .expect("run Node golden generator");
    assert!(status.success(), "Node golden generator failed");

    let bytes =
        fs::read(root.join("target/delivery-goldens.json")).expect("read generated goldens");
    let cases: Vec<Value> = serde_json::from_slice(&bytes).expect("parse generated goldens");
    for case in cases {
        let name = case["name"].as_str().unwrap();
        let notes = &case["notes"];
        let meta = RenderMeta {
            channel_name: case["meta"]["channelName"].as_str().unwrap(),
            date: case["meta"]["date"].as_str().unwrap(),
        };
        let markdown = render_notes(notes, case["talktime"].as_array().unwrap(), meta);
        assert_eq!(markdown, case["markdown"].as_str().unwrap(), "{name}");

        let meeting = Meeting {
            channel_id: ChannelId::new(1),
            channel_name: case["meeting"]["channel_name"].as_str().unwrap(),
            started_at: case["meeting"]["started_at"].as_str().unwrap(),
        };
        assert_eq!(
            thread_name(notes, &meeting),
            case["threadName"].as_str().unwrap(),
            "{name}"
        );

        for golden in case["chunks"].as_array().unwrap() {
            let limit = usize::try_from(golden["limit"].as_u64().unwrap()).unwrap();
            let expected: Vec<_> = golden["parts"]
                .as_array()
                .unwrap()
                .iter()
                .map(|part| part.as_str().unwrap())
                .collect();
            assert_eq!(chunk(&markdown, limit), expected, "{name} at {limit} units");
        }
    }
}

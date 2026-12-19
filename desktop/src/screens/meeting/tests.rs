use std::{
    fs,
    path::PathBuf,
    process::{Command, Stdio},
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use gpui::{AppContext, Entity, TestAppContext, VisualTestContext, px, size};
use gpui_component::Root;
use store::{Store, Utterance, UtteranceContent};
use web_api::ops;

use crate::{AppData, Screen, theme};

use super::Meeting;

use super::model::{bar_extent, starts_turn, timecode, topic_timestamp};

#[test]
fn timeline_uses_meeting_span_and_clips_at_its_edges() {
    assert_eq!(bar_extent(20_000, 50_000, 100_000), (0.2, 0.3));
    assert_eq!(bar_extent(-100, 2_000, 8_000), (0., 0.25));
    assert_eq!(bar_extent(6_000, 10_000, 8_000), (0.75, 0.25));
}

#[test]
fn displays_elapsed_time_and_reads_an_explicit_topic_marker() {
    assert_eq!(timecode(4_217), "00:04");
    assert_eq!(timecode(3_844_999), "1:04:04");
    assert_eq!(
        topic_timestamp("Decision [1:04:04]"),
        Some(("Decision", 3_844_000))
    );
    assert_eq!(topic_timestamp("Decision [04:60]"), None);
}

#[test]
fn transcript_starts_a_new_turn_when_two_speakers_share_a_name() {
    let utterance = |id, user_id: &str| Utterance {
        id,
        meeting_id: Some(1),
        content: UtteranceContent {
            user_id: Some(user_id.to_owned()),
            display_name: Some("Rita".into()),
            ..Default::default()
        },
    };
    let lines = [
        utterance(1, "one"),
        utterance(2, "one"),
        utterance(3, "two"),
    ];
    assert!(starts_turn(&lines, 0));
    assert!(!starts_turn(&lines, 1));
    assert!(starts_turn(&lines, 2));
}

struct Demo(PathBuf);

impl Demo {
    fn seed() -> Self {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let folder = Self(std::env::temp_dir().join(format!(
            "parley-meeting-test-{}-{nonce}",
            std::process::id()
        )));
        fs::create_dir(&folder.0).unwrap();
        let seeded = Command::new("node")
            .arg(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../scripts/seed-demo-db.mjs"
            ))
            .arg(folder.0.join("meetings.db"))
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .expect("Node is needed to seed the meeting demo");
        assert!(seeded.success(), "the demo seeder failed: {seeded}");
        folder
    }
}

impl Drop for Demo {
    fn drop(&mut self) {
        for file in [
            "meetings.db",
            "meetings.db-wal",
            "meetings.db-shm",
            "launch.md",
        ] {
            let _ = fs::remove_file(self.0.join(file));
        }
        let _ = fs::remove_dir(&self.0);
    }
}

async fn open(
    cx: &mut TestAppContext,
    data: AppData,
    id: i64,
) -> (VisualTestContext, Entity<Meeting>) {
    let mut entity = None;
    let window = cx.open_window(size(px(1280.), px(960.)), |window, cx| {
        let view = cx.new(|cx| Meeting::new(data, Screen::Meeting(id), cx));
        entity = Some(view.clone());
        Root::new(view, window, cx)
    });
    let entity = entity.unwrap();
    cx.condition(&entity, |view, _| view.detail.is_some()).await;
    (VisualTestContext::from_window(window.into(), cx), entity)
}

fn click(cx: &mut VisualTestContext, selector: &'static str) {
    cx.update(|window, cx| window.draw(cx).clear(cx));
    let bounds = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("{selector} must be visible"));
    cx.simulate_click(bounds.center(), Default::default());
}

#[gpui::test]
async fn seeded_meeting_actions_persist_and_topic_jumps(cx: &mut TestAppContext) {
    // SQLite work runs on real Tokio threads. Let the scheduler wait for their wakeups.
    cx.executor().allow_parking();
    cx.update(|cx| {
        theme::install_components(cx);
        crate::bind_keys(cx);
    });
    let demo = Demo::seed();
    let store = Arc::new(Store::open(demo.0.join("meetings.db")).unwrap());
    let tokio = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let data = AppData::detached(store.clone(), demo.0.clone(), tokio.handle().clone()).unwrap();
    for id in 2..=9 {
        let (mut window, _) = open(cx, data.clone(), id).await;
        window.update(|window, cx| window.draw(cx).clear(cx));
        assert!(window.debug_bounds("meeting-notes-tab").is_some());
        window.update(|window, _| window.remove_window());
    }
    let (mut window, meeting) = open(cx, data.clone(), 1).await;

    let before = store.get_todo(1).unwrap().unwrap().done;
    click(&mut window, "meeting-todo-1");
    cx.condition(&meeting, |view, _| view.pending_todos.is_empty())
        .await;
    assert_eq!(
        store.get_todo(1).unwrap().unwrap().done,
        i64::from(before == 0)
    );
    window.update(|window, _| window.remove_window());

    let (mut window, meeting) = open(cx, data, 1).await;
    assert_eq!(
        cx.update(|cx| meeting
            .read(cx)
            .detail
            .as_ref()
            .unwrap()
            .todos
            .iter()
            .find(|todo| todo.id == 1)
            .unwrap()
            .done),
        i64::from(before == 0)
    );
    click(&mut window, "topic-transcript-jump");
    window.update(|window, cx| window.draw(cx).clear(cx));
    assert!(window.debug_bounds("jumped-transcript-line").is_some());

    let path = demo.0.join("launch.md");
    click(&mut window, "export-meeting");
    assert!(cx.did_prompt_for_new_path());
    cx.simulate_new_path_selection(|_| Some(path.clone()));
    cx.condition(&meeting, |view, _| view.work.is_none()).await;
    let markdown = fs::read_to_string(path).unwrap();
    assert!(markdown.starts_with("# Launch go/no-go: solo ships Friday"));
    assert!(markdown.contains("## Full transcript"));

    let source = store.list_utterances(2).unwrap();
    let moved = source.first().unwrap().id;
    let merged_count = source.len() + store.list_utterances(1).unwrap().len();
    click(&mut window, "open-merge-meeting");
    click(&mut window, "merge-source-2");
    click(&mut window, "confirm-merge-meeting");
    cx.condition(&meeting, |view, _| view.work.is_none()).await;
    assert!(store.get_meeting(2).unwrap().is_none());
    assert!(
        store
            .list_utterances(1)
            .unwrap()
            .iter()
            .any(|line| line.id == moved)
    );
    tokio.block_on(async {
        let state = cx.update(|cx| meeting.read(cx).data.state.clone());
        tokio::time::timeout(Duration::from_secs(2), async {
            while ops::is_reprocessing(&state, 1) {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
    });
    cx.executor().advance_clock(Duration::from_secs(3));
    cx.condition(&meeting, |view, _| {
        view.detail
            .as_ref()
            .is_some_and(|detail| detail.lines.len() == merged_count)
    })
    .await;

    click(&mut window, "open-delete-meeting");
    assert!(store.get_meeting(1).unwrap().is_some());
    click(&mut window, "confirm-delete-meeting");
    cx.condition(&meeting, |view, _| view.work.is_none()).await;
    assert!(store.get_meeting(1).unwrap().is_none());
    assert!(store.list_utterances(1).unwrap().is_empty());
    assert!(store.get_todo(1).unwrap().is_none());
    window.update(|window, _| window.remove_window());
}

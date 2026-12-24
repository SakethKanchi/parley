use std::{
    fs,
    path::PathBuf,
    process::{Command, Stdio},
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use gpui::{
    AppContext, Entity, ScrollDelta, ScrollEvent, TestAppContext, VisualTestContext, point, px,
    size,
};
use gpui_component::Root;
use store::{Store, Utterance, UtteranceContent};
use web_api::ops;

use crate::{AppData, Screen, theme};

use super::Meeting;

use super::model::{bar_extent, starts_turn};

#[test]
fn timeline_uses_meeting_span_and_clips_at_its_edges() {
    assert_eq!(bar_extent(20_000, 50_000, 100_000), (0.2, 0.3));
    assert_eq!(bar_extent(-100, 2_000, 8_000), (0., 0.25));
    assert_eq!(bar_extent(6_000, 10_000, 8_000), (0.75, 0.25));
}

#[test]
fn displays_elapsed_time_and_reads_an_explicit_topic_marker() {
    assert_eq!(ops::offset(4_217), "00:04");
    assert_eq!(ops::offset(3_844_999), "1:04:04");
    let lines = [Utterance {
        id: 1,
        meeting_id: Some(1),
        content: UtteranceContent {
            start_ms: Some(3_844_000),
            ..Default::default()
        },
    }];
    let mut matcher = ops::TopicMatcher::new(&lines);
    assert_eq!(
        matcher.point("Decision [1:04:04]"),
        ("Decision", Some((0, false)))
    );
    assert_eq!(
        matcher.point("Decision [04:60]"),
        ("Decision [04:60]", None)
    );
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
    mut data: AppData,
    id: i64,
) -> (VisualTestContext, Entity<Meeting>) {
    data.guild_id = data
        .store
        .list_guilds()
        .unwrap()
        .into_iter()
        .next()
        .map(|guild| guild.guild_id.into());
    let mut entity = None;
    let window = cx.open_window(size(px(1280.), px(960.)), |window, cx| {
        let shell = cx.new(|cx| crate::AppShell::new(data, Screen::Meeting(id), window, cx));
        entity = shell.read(cx).meeting();
        Root::new(shell, window, cx)
    });
    let entity = entity.unwrap();
    cx.condition(&entity, |view, _| view.detail.is_some()).await;
    // The setup banner loads on its own and moves the page, so let it land before measuring clicks.
    cx.run_until_parked();
    (VisualTestContext::from_window(window.into(), cx), entity)
}

#[test]
fn interrupted_recording_and_stuck_processing_do_not_poll() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let store = Arc::new(Store::open(":memory:").unwrap());
    let id = store
        .create_meeting(Some("guild"), Some("voice"), Some("Planning"), None)
        .unwrap();
    let data = AppData::detached(
        store.clone(),
        std::env::temp_dir(),
        runtime.handle().clone(),
    )
    .unwrap();
    let load = |previous| {
        runtime
            .block_on(super::model::Detail::load(data.state.clone(), id, previous))
            .unwrap()
    };

    let history =
        crate::meeting_rows::MeetingHistory::load(&store, "guild", &[], |_| false).unwrap();
    let detail = load(None).unwrap();
    assert_eq!(history.rows[0].status.label, "Recording interrupted");
    assert_eq!(detail.status.label, "Recording interrupted");
    assert!(!detail.status.pending());
    assert!(!detail.can_manage);

    store.set_meeting_status(id, "processing", None).unwrap();
    let processing = load(None).unwrap().status;
    assert!(processing.pending());
    assert!(load(Some(processing)).is_none());

    store
        .set_meeting_status(id, "processing", Some("2000-01-01T00:00:00Z"))
        .unwrap();
    let stuck = load(Some(processing)).unwrap().status;
    assert_eq!(stuck.label, "Stuck processing");
    assert!(!stuck.pending());
}

#[test]
fn downloads_fallback_can_export_the_same_meeting_twice() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let demo = Demo::seed();
    let store = Arc::new(Store::open(demo.0.join("meetings.db")).unwrap());
    let data = AppData::detached(store, demo.0.clone(), runtime.handle().clone()).unwrap();
    let path = demo.0.join("launch.md");
    let save = || super::actions::save_markdown(data.state.clone(), 1, path.clone(), true);

    runtime.block_on(save()).unwrap();
    fs::write(&path, "Old export").unwrap();
    runtime.block_on(save()).unwrap();

    let markdown = fs::read_to_string(path).unwrap();
    assert!(markdown.starts_with("# Launch go/no-go: solo ships Friday"));
    assert!(markdown.contains("## Full transcript"));
}

fn click(cx: &mut VisualTestContext, selector: &'static str) {
    cx.update(|window, cx| window.draw(cx).clear(cx));
    let bounds = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("{selector} must be visible"));
    cx.simulate_click(bounds.center(), Default::default());
}

fn reveal_in_notes(
    cx: &mut VisualTestContext,
    selector: &'static str,
) -> gpui::Point<gpui::Pixels> {
    cx.update(|window, cx| window.draw(cx).clear(cx));
    let notes = cx.debug_bounds("meeting-notes-content").unwrap();
    let target = cx.debug_bounds(selector).unwrap();
    if !notes.contains(&target.center()) {
        cx.simulate_event(ScrollEvent {
            position: notes.center(),
            delta: ScrollDelta::Pixels(point(px(0.), notes.center().y - target.center().y)),
            ..Default::default()
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
    }
    let target = cx.debug_bounds(selector).unwrap().center();
    assert!(notes.contains(&target));
    target
}

fn click_in_notes(cx: &mut VisualTestContext, selector: &'static str) {
    let target = reveal_in_notes(cx, selector);
    cx.simulate_click(target, Default::default());
}

#[gpui::test]
async fn topic_links_jump_inside_the_visible_transcript_pane(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    cx.update(theme::install_components);
    let demo = Demo::seed();
    let store = Arc::new(Store::open(demo.0.join("meetings.db")).unwrap());
    let tokio = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let data = AppData::detached(store, demo.0.clone(), tokio.handle().clone()).unwrap();
    let (mut window, meeting) = open(cx, data, 1).await;
    window.simulate_resize(size(px(1440.), px(900.)));
    let link = reveal_in_notes(&mut window, "topic-transcript-jump");
    window.simulate_mouse_down(link, gpui::MouseButton::Left, Default::default());
    window.simulate_mouse_up(
        point(px(1.), px(1.)),
        gpui::MouseButton::Left,
        Default::default(),
    );
    assert!(meeting.read_with(&window, |view, _| view.target_line.is_none()));
    window.simulate_keystrokes("enter");
    window.simulate_event(gpui::KeyUpEvent {
        keystroke: gpui::Keystroke::parse("enter").unwrap(),
    });
    window.update(|window, cx| window.draw(cx).clear(cx));
    assert!(window.debug_bounds("meeting-notes-content").is_some());
    assert!(window.debug_bounds("meeting-transcript-content").is_some());
    assert!(window.debug_bounds("jumped-transcript-line").is_some());
    assert!(!meeting.read_with(&window, |view, _| view.transcript));
}

#[gpui::test]
async fn escape_blurs_the_ask_field_before_leaving_the_meeting(cx: &mut TestAppContext) {
    check_ask_escape(cx, 1000.).await;
}

#[gpui::test]
async fn escape_keeps_the_ask_draft_before_closing_split_detail(cx: &mut TestAppContext) {
    check_ask_escape(cx, 1440.).await;
}

async fn check_ask_escape(cx: &mut TestAppContext, width: f32) {
    cx.executor().allow_parking();
    cx.update(|cx| {
        theme::install_components(cx);
        crate::bind_keys(cx);
    });
    let demo = Demo::seed();
    let store = Arc::new(Store::open(demo.0.join("meetings.db")).unwrap());
    let guild = store.get_meeting(1).unwrap().unwrap().guild_id.unwrap();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let mut data = AppData::detached(store, demo.0.clone(), runtime.handle().clone()).unwrap();
    data.guild_id = Some(guild.into());
    let window = cx
        .update(|cx| {
            cx.open_window(Default::default(), move |window, cx| {
                let shell = cx.new(|cx| crate::AppShell::new(data, Screen::Meeting(1), window, cx));
                cx.new(|cx| gpui_component::Root::new(shell, window, cx))
            })
        })
        .await
        .unwrap();
    let shell = window.root(cx).unwrap().read_with(cx, |root, _| {
        root.view().clone().downcast::<crate::AppShell>().unwrap()
    });
    let meeting = shell.read_with(cx, |shell, _| shell.meeting().unwrap());
    cx.condition(&meeting, |view, _| view.detail.is_some())
        .await;
    let mut visual = VisualTestContext::from_window(window.into(), cx);
    visual.simulate_resize(size(px(width), px(900.)));
    visual.update(|window, cx| window.draw(cx).clear(cx));
    assert_eq!(
        visual.debug_bounds("meetings-view").is_some(),
        width == 1440.
    );
    let input = meeting.read_with(&visual, |view, _| view.input.as_ref().unwrap().0.clone());
    visual.update(|window, cx| input.update(cx, |input, cx| input.focus(window, cx)));
    visual.update(|window, cx| window.draw(cx).clear(cx));
    visual.simulate_input("Keep this draft");
    visual.simulate_keystrokes("escape");
    assert_eq!(
        shell.read_with(&visual, |shell, _| shell.meeting()),
        Some(meeting)
    );
    assert_eq!(
        input.read_with(&visual, |input, _| input.value()).as_str(),
        "Keep this draft"
    );
    assert!(
        !visual.update(
            |window, cx| gpui::Focusable::focus_handle(input.read(cx), cx).is_focused(window)
        )
    );
    visual.update(|window, cx| window.draw(cx).clear(cx));
    visual.simulate_keystrokes("escape");
    assert!(shell.read_with(&visual, |shell, _| shell.meeting().is_none()));
}

#[gpui::test]
async fn split_list_merge_reloads_the_open_target_and_closes_the_open_source(
    cx: &mut TestAppContext,
) {
    cx.executor().allow_parking();
    cx.update(|cx| {
        theme::install_components(cx);
        crate::bind_keys(cx);
    });
    let demo = Demo::seed();
    let store = Arc::new(Store::open(demo.0.join("meetings.db")).unwrap());
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let data = AppData::detached(store.clone(), demo.0.clone(), runtime.handle().clone()).unwrap();
    let (mut visual, meeting) = open(cx, data, 1).await;
    visual.simulate_resize(size(px(1440.), px(1400.)));
    visual.update(|window, cx| window.draw(cx).clear(cx));

    let executor = cx.executor().clone();
    let merge = |visual: &mut VisualTestContext, title, target, source| {
        let row = visual.debug_bounds(title).unwrap();
        visual.simulate_mouse_move(row.center(), None, Default::default());
        visual.update(|window, cx| window.draw(cx).clear(cx));
        click(visual, target);
        for _ in 0..30 {
            visual.run_until_parked();
            visual.update(|window, cx| window.draw(cx).clear(cx));
            if visual.debug_bounds(source).is_some() {
                break;
            }
            executor.advance_clock(Duration::from_millis(20));
        }
        click(visual, source);
        click(visual, "confirm-merge-meeting");
    };
    let wait_for_merge = |source, target| {
        let store = store.clone();
        runtime.spawn(async move {
            tokio::time::timeout(Duration::from_secs(3), async move {
                loop {
                    if store.get_meeting(source).unwrap().is_none()
                        && store
                            .get_meeting(target)
                            .unwrap()
                            .is_some_and(|meeting| !meeting.is_active())
                    {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .expect("the meeting merge should finish");
        })
    };
    let merged_count =
        store.list_utterances(1).unwrap().len() + store.list_utterances(2).unwrap().len();
    merge(
        &mut visual,
        "Launch go/no-go: solo ships Friday",
        "Merge meeting-1",
        "merge-source-2",
    );
    wait_for_merge(2, 1).await.unwrap();
    cx.condition(&meeting, |view, _| {
        view.detail
            .as_ref()
            .is_some_and(|detail| detail.status.pending() || detail.lines.len() == merged_count)
    })
    .await;
    visual.run_until_parked();
    executor.advance_clock(Duration::from_secs(3));
    cx.condition(&meeting, |view, _| {
        view.detail
            .as_ref()
            .is_some_and(|detail| detail.lines.len() == merged_count)
    })
    .await;

    visual.update(|window, cx| window.draw(cx).clear(cx));
    merge(
        &mut visual,
        "Sprint retro after the demo weekend",
        "Merge meeting-3",
        "merge-source-1",
    );
    wait_for_merge(1, 3).await.unwrap();
    let shell = visual.update(|window, cx| {
        window
            .root::<Root>()
            .flatten()
            .unwrap()
            .read(cx)
            .view()
            .clone()
            .downcast::<crate::AppShell>()
            .unwrap()
    });
    cx.condition(&shell, |view, _| view.meeting().is_none())
        .await;
    visual.update(|window, cx| window.draw(cx).clear(cx));
    assert!(visual.debug_bounds("no-meeting-open").is_some());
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
        if id == 7 {
            click(&mut window, "read-transcript");
            window.update(|window, cx| window.draw(cx).clear(cx));
            assert!(window.debug_bounds("meeting-transcript-content").is_some());
        }
        window.update(|window, _| window.remove_window());
    }
    let (mut window, meeting) = open(cx, data.clone(), 1).await;

    let before = store.get_todo(1).unwrap().unwrap().done;
    click_in_notes(&mut window, "meeting-todo-1");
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
    click_in_notes(&mut window, "topic-transcript-jump");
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

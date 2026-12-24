use std::sync::LazyLock;

use super::*;
use gpui::{TestAppContext, VisualTestContext, WindowHandle};

static TOKIO: LazyLock<tokio::runtime::Runtime> =
    LazyLock::new(|| tokio::runtime::Runtime::new().unwrap());

fn test_data(store: Arc<Store>) -> AppData {
    let data_dir = std::env::temp_dir().join(format!(
        "parley-shell-test-{}-{}",
        std::process::id(),
        Utc::now().timestamp_nanos_opt().unwrap(),
    ));
    let mut data = AppData::detached(store, data_dir, TOKIO.handle().clone()).unwrap();
    data.guild_id = Some("guild".into());
    data
}

async fn open_workspace(
    store: Arc<Store>,
    route: Screen,
    cx: &mut TestAppContext,
) -> (WindowHandle<Root>, Entity<AppShell>) {
    cx.executor().allow_parking();
    cx.update(|cx| {
        crate::theme::install_components(cx);
        bind_keys(cx);
    });
    let window = cx
        .update(|cx| {
            cx.open_window(Default::default(), move |window, cx| {
                let view = cx.new(|cx| AppShell::new(test_data(store), route, window, cx));
                cx.new(|cx| Root::new(view, window, cx))
            })
        })
        .await
        .unwrap();
    cx.run_until_parked();
    let shell = window.root(cx).unwrap().read_with(cx, |root, _| {
        root.view().clone().downcast::<AppShell>().unwrap()
    });
    (window, shell)
}

fn redraw(visual: &mut VisualTestContext) {
    visual.run_until_parked();
    visual.update(|window, cx| window.draw(cx).clear(cx));
}

/// Meetings load on Tokio threads that the test executor does not drive, so this waits in real
/// time as well as advancing the test clock.
async fn wait_for(visual: &mut VisualTestContext, ready: impl Fn(&mut VisualTestContext) -> bool) {
    for _ in 0..300 {
        redraw(visual);
        if ready(visual) {
            return;
        }
        TOKIO
            .spawn(async { tokio::time::sleep(Duration::from_millis(10)).await })
            .await
            .unwrap();
        visual.executor().advance_clock(Duration::from_millis(20));
    }
    panic!("the window did not reach the expected state");
}

#[gpui::test]
async fn palette_opens_a_partial_title_from_the_selected_guild(cx: &mut TestAppContext) {
    let store = Arc::new(Store::open(":memory:").unwrap());
    store.upsert_guild("guild", None).unwrap();
    store.upsert_guild("other", None).unwrap();
    let expected = save_meeting(
        &store,
        "guild",
        "Release planning retrospective",
        "2026-12-16",
    );
    save_meeting(&store, "other", "Planning retro", "2026-12-17");
    let (window, shell) = open_workspace(store, Screen::Meetings, cx).await;
    let mut visual = VisualTestContext::from_window(window.into(), cx);
    redraw(&mut visual);
    visual.simulate_keystrokes("secondary-k");
    redraw(&mut visual);
    assert!(visual.debug_bounds("command-palette").is_some());
    visual.simulate_keystrokes("j k / ? backspace delete enter");
    redraw(&mut visual);
    assert!(visual.debug_bounds("command-palette").is_some());
    assert_eq!(
        shell.read_with(&visual, |shell, _| shell.route),
        Screen::Meetings
    );
    visual.simulate_keystrokes("escape");
    redraw(&mut visual);
    assert!(visual.debug_bounds("command-palette").is_none());
    visual.simulate_keystrokes("secondary-k");
    redraw(&mut visual);
    visual.simulate_input("planning retro");
    redraw(&mut visual);
    visual.simulate_keystrokes("enter");
    redraw(&mut visual);
    assert_eq!(
        shell.read_with(&visual, |shell, _| shell.route),
        Screen::Meeting(expected)
    );
    assert!(visual.debug_bounds("command-palette").is_none());
}

#[gpui::test]
async fn selected_meeting_opens_and_escape_returns_after_dismissing_the_sheet(
    cx: &mut TestAppContext,
) {
    let store = Arc::new(Store::open(":memory:").unwrap());
    save_meeting(&store, "guild", "Roadmap review", "2026-12-16");
    let expected = save_meeting(&store, "guild", "Playtest notes", "2026-12-17");
    let (window, shell) = open_workspace(store, Screen::Meetings, cx).await;
    let mut visual = VisualTestContext::from_window(window.into(), cx);
    redraw(&mut visual);
    visual.simulate_keystrokes("down enter");
    redraw(&mut visual);
    assert_eq!(
        shell.read_with(&visual, |shell, _| shell.route),
        Screen::Meeting(expected)
    );
    visual.simulate_keystrokes("?");
    redraw(&mut visual);
    assert!(visual.update(|window, cx| window.has_active_dialog(cx)));
    visual.simulate_keystrokes("j k / ? backspace delete enter");
    redraw(&mut visual);
    assert!(visual.update(|window, cx| window.has_active_dialog(cx)));
    assert_eq!(
        shell.read_with(&visual, |shell, _| shell.route),
        Screen::Meeting(expected)
    );
    visual.simulate_keystrokes("escape");
    redraw(&mut visual);
    assert!(!visual.update(|window, cx| window.has_active_dialog(cx)));
    assert_eq!(
        shell.read_with(&visual, |shell, _| shell.route),
        Screen::Meeting(expected)
    );
    visual.simulate_keystrokes("escape");
    assert_eq!(
        shell.read_with(&visual, |shell, _| shell.route),
        Screen::Meetings
    );
}

#[gpui::test]
async fn a_context_menu_opens_the_right_clicked_meeting(cx: &mut TestAppContext) {
    let store = Arc::new(Store::open(":memory:").unwrap());
    let expected = save_meeting(&store, "guild", "Roadmap review", "2026-12-16");
    save_meeting(&store, "guild", "Playtest notes", "2026-12-17");
    let (window, shell) = open_workspace(store, Screen::Meetings, cx).await;
    let mut visual = VisualTestContext::from_window(window.into(), cx);
    redraw(&mut visual);
    let row = visual.debug_bounds("Roadmap review").unwrap();
    visual.simulate_mouse_down(row.center(), gpui::MouseButton::Right, Default::default());
    visual.simulate_mouse_up(row.center(), gpui::MouseButton::Right, Default::default());
    redraw(&mut visual);
    visual.simulate_keystrokes("j k / ? backspace delete");
    assert_eq!(
        shell.read_with(&visual, |shell, _| shell.route),
        Screen::Meetings
    );
    visual.simulate_keystrokes("down enter");
    redraw(&mut visual);
    assert_eq!(
        shell.read_with(&visual, |shell, _| shell.route),
        Screen::Meeting(expected)
    );
}

#[gpui::test]
async fn typing_in_search_does_not_run_workspace_keys(cx: &mut TestAppContext) {
    let store = Arc::new(Store::open(":memory:").unwrap());
    let (window, shell) = open_workspace(store, Screen::Meetings, cx).await;
    let mut visual = VisualTestContext::from_window(window.into(), cx);
    redraw(&mut visual);
    visual.simulate_keystrokes("/");
    redraw(&mut visual);
    let search = shell.read_with(&visual, |shell, _| {
        shell.routed.view.clone().downcast::<Search>().unwrap()
    });
    let state = |visual: &VisualTestContext| visual.read(|cx| search.read(cx).keyboard_state(cx));

    visual.simulate_keystrokes("j k / ?");
    assert_eq!(state(&visual), ("jk/?".into(), None));
    assert!(visual.debug_bounds("keyboard-shortcuts").is_none());
    visual.simulate_keystrokes("backspace delete");
    assert_eq!(state(&visual), ("jk/".into(), None));
    visual.simulate_keystrokes("enter");
    redraw(&mut visual);
    assert_eq!(
        shell.read_with(&visual, |shell, _| shell.route),
        Screen::Search
    );
}

#[gpui::test]
async fn first_run_does_not_accept_workspace_navigation(cx: &mut TestAppContext) {
    let store = Arc::new(Store::open(":memory:").unwrap());
    let (window, shell) = open_workspace(store, Screen::FirstRun, cx).await;
    let mut visual = VisualTestContext::from_window(window.into(), cx);
    redraw(&mut visual);
    visual.simulate_keystrokes("secondary-1 secondary-2 secondary-3 secondary-4 secondary-5 secondary-6 secondary-f secondary-k");
    assert_eq!(
        shell.read_with(&visual, |shell, _| shell.route),
        Screen::FirstRun
    );
    assert!(visual.debug_bounds("command-palette").is_none());
}

#[gpui::test]
async fn enter_activates_the_tab_focused_control_instead_of_the_selected_row(
    cx: &mut TestAppContext,
) {
    let store = Arc::new(Store::open(":memory:").unwrap());
    save_meeting(&store, "guild", "Selected meeting", "2026-12-17");
    let (window, shell) = open_workspace(store, Screen::Meetings, cx).await;
    let mut visual = VisualTestContext::from_window(window.into(), cx);
    redraw(&mut visual);
    visual.simulate_keystrokes("down");
    visual.update(|window, cx| shell.read(cx).focus.clone().focus(window, cx));
    redraw(&mut visual);
    visual.simulate_keystrokes("tab tab tab enter");
    visual.simulate_event(gpui::KeyUpEvent {
        keystroke: gpui::Keystroke::parse("enter").unwrap(),
    });
    assert_eq!(
        shell.read_with(&visual, |shell, _| shell.route),
        Screen::Live
    );
}

#[gpui::test]
async fn delete_keys_ignore_a_selection_when_another_row_is_hovered(cx: &mut TestAppContext) {
    let store = Arc::new(Store::open(":memory:").unwrap());
    let selected = save_meeting(&store, "guild", "Selected meeting", "2026-12-17");
    store
        .set_meeting_status(selected, "done", Some("2026-12-17T12:30:00Z"))
        .unwrap();
    save_meeting(&store, "guild", "Hovered meeting", "2026-12-16");
    let (window, shell) = open_workspace(store.clone(), Screen::Meetings, cx).await;
    let mut visual = VisualTestContext::from_window(window.into(), cx);
    redraw(&mut visual);
    visual.simulate_keystrokes("down");
    redraw(&mut visual);
    let hovered = visual.debug_bounds("Hovered meeting").unwrap().center();
    visual.simulate_mouse_move(hovered, None, Default::default());
    redraw(&mut visual);
    visual.simulate_keystrokes("backspace delete");
    for _ in 0..10 {
        redraw(&mut visual);
    }
    assert!(!visual.update(|window, cx| window.has_active_dialog(cx)));
    assert!(store.get_meeting(selected).unwrap().is_some());
    assert_eq!(
        shell.read_with(&visual, |shell, _| shell.route),
        Screen::Meetings
    );
}

#[gpui::test]
async fn deleting_a_meeting_from_the_list_keeps_the_list_open(cx: &mut TestAppContext) {
    let store = Arc::new(Store::open(":memory:").unwrap());
    let id = save_meeting(&store, "guild", "Delete from list", "2026-12-17");
    store
        .set_meeting_status(id, "done", Some("2026-12-17T12:30:00Z"))
        .unwrap();
    save_meeting(&store, "guild", "Earlier in the list", "2026-12-18");
    let replacement = save_meeting(&store, "guild", "Keep this meeting", "2026-12-16");
    let (window, shell) = open_workspace(store.clone(), Screen::Meetings, cx).await;
    let mut visual = VisualTestContext::from_window(window.into(), cx);
    redraw(&mut visual);

    visual.simulate_keystrokes("down down backspace");
    assert_eq!(
        shell.read_with(&visual, |shell, _| shell.route),
        Screen::Meetings
    );
    wait_for(&mut visual, |visual| {
        visual.debug_bounds("confirm-delete-meeting").is_some()
    })
    .await;
    assert!(visual.debug_bounds("confirm-delete-meeting").is_some());
    visual.simulate_keystrokes("escape");
    redraw(&mut visual);
    assert!(store.get_meeting(id).unwrap().is_some());
    assert!(visual.debug_bounds("Delete from list").is_some());
    assert_eq!(
        shell.read_with(&visual, |shell, _| shell.route),
        Screen::Meetings
    );

    visual.simulate_keystrokes("delete");
    wait_for(&mut visual, |visual| {
        visual.debug_bounds("confirm-delete-meeting").is_some()
    })
    .await;
    let confirm = visual.debug_bounds("confirm-delete-meeting").unwrap();
    visual.simulate_click(confirm.center(), Default::default());
    wait_for(&mut visual, |visual| {
        visual.debug_bounds("Delete from list").is_none()
    })
    .await;
    assert!(store.get_meeting(id).unwrap().is_none());
    assert!(visual.debug_bounds("Delete from list").is_none());
    assert!(visual.debug_bounds("Keep this meeting").is_some());
    assert_eq!(
        shell.read_with(&visual, |shell, _| shell.route),
        Screen::Meetings
    );
    visual.simulate_keystrokes("down enter");
    assert_eq!(
        shell.read_with(&visual, |shell, _| shell.route),
        Screen::Meeting(replacement)
    );
}

fn save_meeting(store: &Store, guild: &str, title: &str, date: &str) -> i64 {
    let id = store
        .create_meeting(
            Some(guild),
            Some("voice"),
            Some("Planning"),
            Some(&format!("{date}T12:00:00Z")),
        )
        .unwrap();
    let notes = format!(r#"{{"title":"{title}"}}"#).parse().unwrap();
    store
        .save_summary(id, &notes, &Default::default(), None, None, None)
        .unwrap();
    id
}

async fn open_meetings(store: Arc<Store>, cx: &mut TestAppContext) -> WindowHandle<AppShell> {
    cx.update(crate::theme::install_components);
    let window = cx
        .update(|cx| {
            cx.open_window(Default::default(), |window, cx| {
                cx.new(|cx| AppShell::new(test_data(store), Screen::Meetings, window, cx))
            })
        })
        .await
        .unwrap();
    cx.run_until_parked();
    window
}

#[gpui::test]
async fn lists_stored_meetings_and_opens_clicked_id(cx: &mut TestAppContext) {
    let store = Arc::new(Store::open(":memory:").unwrap());
    save_meeting(&store, "guild", "Roadmap review", "2026-12-16");
    let expected = save_meeting(&store, "guild", "Playtest notes", "2026-12-17");
    let window = open_meetings(store, cx).await;
    let mut visual = VisualTestContext::from_window(window.into(), cx);
    visual.update(|window, cx| window.draw(cx).clear(cx));
    assert!(visual.debug_bounds("Roadmap review").is_some());
    let row = visual.debug_bounds("Playtest notes").unwrap();
    visual.simulate_click(row.center(), Default::default());
    assert_eq!(
        window
            .root(&mut visual)
            .unwrap()
            .read_with(&visual, |shell, _| shell.route),
        Screen::Meeting(expected)
    );
}

#[gpui::test]
async fn refreshes_meetings_only_while_window_is_active(cx: &mut TestAppContext) {
    let store = Arc::new(Store::open(":memory:").unwrap());
    save_meeting(&store, "guild", "Roadmap review", "2026-12-16");
    let window = open_meetings(store.clone(), cx).await;
    let mut visual = VisualTestContext::from_window(window.into(), cx);
    visual.update(|window, _| window.activate_window());
    cx.run_until_parked();

    save_meeting(&store, "guild", "Playtest notes", "2026-12-17");
    cx.executor().advance_clock(REFRESH_INTERVAL);
    cx.run_until_parked();
    visual.update(|window, cx| window.draw(cx).clear(cx));
    assert!(visual.debug_bounds("Playtest notes").is_some());

    visual.deactivate_window();
    save_meeting(&store, "guild", "Launch meeting", "2026-12-18");
    cx.executor().advance_clock(REFRESH_INTERVAL);
    cx.run_until_parked();
    visual.update(|window, cx| window.draw(cx).clear(cx));
    assert!(visual.debug_bounds("Launch meeting").is_none());

    visual.update(|window, _| window.activate_window());
    cx.run_until_parked();
    visual.update(|window, cx| window.draw(cx).clear(cx));
    assert!(visual.debug_bounds("Launch meeting").is_some());
}

#[gpui::test]
async fn switching_guilds_displays_only_the_selected_guilds_history(cx: &mut TestAppContext) {
    let store = Arc::new(Store::open(":memory:").unwrap());
    store
        .upsert_guild("guild", Some("Planning studio"))
        .unwrap();
    store
        .upsert_guild("other", Some("Playtest studio"))
        .unwrap();
    save_meeting(&store, "guild", "Roadmap review", "2026-12-16");
    save_meeting(&store, "other", "Playtest notes", "2026-12-17");
    let window = open_meetings(store, cx).await;
    let mut visual = VisualTestContext::from_window(window.into(), cx);
    visual.update(|window, cx| window.draw(cx).clear(cx));
    assert!(visual.debug_bounds("Roadmap review").is_some());
    assert!(visual.debug_bounds("Playtest notes").is_none());

    let picker = visual
        .debug_bounds("Discord server: Planning studio")
        .unwrap();
    visual.simulate_click(picker.center(), Default::default());
    visual.update(|window, cx| window.draw(cx).clear(cx));
    let other = visual.debug_bounds("Playtest studio").unwrap();
    visual.simulate_click(other.center(), Default::default());
    cx.run_until_parked();
    visual.update(|window, cx| window.draw(cx).clear(cx));
    assert!(visual.debug_bounds("Roadmap review").is_none());
    assert!(visual.debug_bounds("Playtest notes").is_some());
}

#[gpui::test]
async fn switching_guilds_clears_the_old_banner_even_during_refresh(cx: &mut TestAppContext) {
    let store = Arc::new(Store::open(":memory:").unwrap());
    store.upsert_guild("guild", None).unwrap();
    store.upsert_guild("other", None).unwrap();
    let window = open_meetings(store, cx).await;
    let shell = window.root(cx).unwrap();

    cx.update(|cx| {
        shell.update(cx, |shell, cx| {
            assert!(!shell.setup_gaps.is_empty());
            shell.refresh_guilds(cx);
            shell.select_guild(Some("other".into()), cx);
            assert!(shell.setup_gaps.is_empty());
        });
    });

    cx.run_until_parked();
    assert!(shell.read_with(cx, |shell, _| shell.setup_gaps.is_empty()));
}

#[gpui::test]
async fn a_fresh_desktop_server_reports_the_missing_model_and_notes_key(_cx: &mut TestAppContext) {
    let store = Arc::new(
        Store::open(":memory:")
            .unwrap()
            .with_default_stt_provider("whisper"),
    );
    let data = test_data(store);
    assert_eq!(
        setup_gaps::find(&data),
        [
            setup_gaps::SetupGap::WhisperModel(stt_client::whisper::DEFAULT_WHISPER_MODEL.into()),
            setup_gaps::SetupGap::NotesKey("gemini".into()),
        ]
    );
}

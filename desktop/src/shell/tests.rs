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
async fn responsive_workspace_keeps_selection_and_restores_the_active_tab(cx: &mut TestAppContext) {
    let store = Arc::new(Store::open(":memory:").unwrap());
    let older = save_meeting(&store, "guild", "Roadmap review", "2026-12-16");
    let newest = save_meeting(&store, "guild", "Playtest notes", "2026-12-17");
    store
        .set_meeting_status(newest, "done", Some("2026-12-17T12:30:00Z"))
        .unwrap();
    let (window, shell) = open_workspace(store, Screen::Meetings, cx).await;
    let mut visual = VisualTestContext::from_window(window.into(), cx);
    let resize = |visual: &mut VisualTestContext, width| {
        visual.simulate_resize(gpui::size(px(width), px(900.)));
        redraw(visual);
    };
    resize(&mut visual, 1440.);
    assert!(visual.debug_bounds("meetings-view").is_some());
    assert!(visual.debug_bounds("no-meeting-open").is_some());

    visual.simulate_keystrokes("down enter");
    redraw(&mut visual);
    assert_eq!(
        shell.read_with(&visual, |shell, _| shell.route),
        Screen::Meeting(newest)
    );
    assert!(visual.debug_bounds("meetings-view").is_some());
    assert!(visual.debug_bounds("no-meeting-open").is_none());
    wait_for(&mut visual, |visual| {
        visual.debug_bounds("meeting-notes-content").is_some()
    })
    .await;
    assert!(visual.debug_bounds("meeting-transcript-content").is_some());
    visual.update(|window, cx| shell.read(cx).focus.clone().focus(window, cx));
    redraw(&mut visual);
    visual.simulate_keystrokes("enter");
    redraw(&mut visual);
    assert_eq!(
        shell.read_with(&visual, |shell, _| shell.route),
        Screen::Meeting(newest)
    );
    visual.simulate_keystrokes("k backspace");
    wait_for(&mut visual, |visual| {
        visual.debug_bounds("confirm-delete-meeting").is_some()
    })
    .await;
    assert!(visual.debug_bounds("confirm-delete-meeting").is_some());
    visual.simulate_keystrokes("escape");
    redraw(&mut visual);
    visual.simulate_keystrokes("j enter");
    redraw(&mut visual);
    assert_eq!(
        shell.read_with(&visual, |shell, _| shell.route),
        Screen::Meeting(older)
    );
    wait_for(&mut visual, |visual| {
        visual.debug_bounds("meeting-notes-content").is_some()
    })
    .await;

    resize(&mut visual, 1000.);
    assert!(visual.debug_bounds("meetings-view").is_none());
    assert!(visual.debug_bounds("meeting-notes-tab").is_some());
    let transcript = visual.debug_bounds("meeting-transcript-tab").unwrap();
    visual.simulate_click(transcript.center(), Default::default());
    redraw(&mut visual);
    assert!(visual.debug_bounds("meeting-notes-content").is_none());
    assert!(visual.debug_bounds("meeting-transcript-content").is_some());

    resize(&mut visual, 1440.);
    assert!(visual.debug_bounds("meetings-view").is_some());
    assert!(visual.debug_bounds("meeting-notes-content").is_some());
    resize(&mut visual, 1000.);
    assert_eq!(
        shell.read_with(&visual, |shell, _| shell.route),
        Screen::Meeting(older)
    );
    assert!(visual.debug_bounds("meeting-notes-content").is_none());
    assert!(visual.debug_bounds("meeting-transcript-content").is_some());

    resize(&mut visual, 1440.);
    visual.simulate_keystrokes("escape");
    redraw(&mut visual);
    assert_eq!(
        shell.read_with(&visual, |shell, _| shell.route),
        Screen::Meetings
    );
    assert!(visual.debug_bounds("meetings-view").is_some());
    assert!(visual.debug_bounds("no-meeting-open").is_some());
    assert!(visual.debug_bounds("meeting-transcript-content").is_none());
}

#[gpui::test]
async fn split_exports_from_the_same_target_in_the_palette_and_shortcut(cx: &mut TestAppContext) {
    let store = Arc::new(Store::open(":memory:").unwrap());
    save_meeting(&store, "guild", "Selected meeting", "2026-12-16");
    let open = save_meeting(&store, "guild", "Open meeting", "2026-12-17");
    let (window, shell) = open_workspace(store, Screen::Meeting(open), cx).await;
    let mut visual = VisualTestContext::from_window(window.into(), cx);
    visual.simulate_resize(gpui::size(px(1440.), px(900.)));
    redraw(&mut visual);
    visual.simulate_keystrokes("down");
    redraw(&mut visual);

    let dir = shell.read_with(&visual, |shell, _| shell.data.state.data_dir.clone());
    std::fs::create_dir_all(&dir).unwrap();
    for (list_has_focus, title, date) in [
        (true, "Selected meeting", "2026-12-16"),
        (false, "Open meeting", "2026-12-17"),
    ] {
        if !list_has_focus {
            visual.update(|window, cx| shell.read(cx).focus.clone().focus(window, cx));
            redraw(&mut visual);
        }
        for palette in [false, true] {
            if palette {
                visual.simulate_keystrokes("secondary-k");
                redraw(&mut visual);
                visual.simulate_input("Export meeting");
                redraw(&mut visual);
                visual.simulate_keystrokes("enter");
            } else {
                visual.simulate_keystrokes("secondary-e");
            }
            wait_for(&mut visual, |visual| visual.did_prompt_for_new_path()).await;
            let path = dir.join(format!("{list_has_focus}-{palette}.md"));
            cx.simulate_new_path_selection(|_| Some(path.clone()));
            let markdown = TOKIO
                .spawn(async move {
                    tokio::time::timeout(Duration::from_secs(2), async {
                        loop {
                            if let Ok(contents) = std::fs::read_to_string(&path)
                                && !contents.is_empty()
                            {
                                std::fs::remove_file(path).unwrap();
                                break contents;
                            }
                            tokio::time::sleep(Duration::from_millis(10)).await;
                        }
                    })
                    .await
                    .unwrap()
                })
                .await
                .unwrap();
            assert_eq!(
                markdown.lines().next(),
                Some(format!("# {title} — {date}").as_str()),
                "list focus: {list_has_focus}; palette: {palette}"
            );
        }
    }
    std::fs::remove_dir(dir).unwrap();
}

#[gpui::test]
async fn theme_choice_applies_immediately_and_is_saved(cx: &mut TestAppContext) {
    use gpui_component::{Theme, ThemeMode};
    use theme::ThemeChoice;
    let store = Arc::new(Store::open(":memory:").unwrap());
    let (window, shell) = open_workspace(store, Screen::Settings, cx).await;
    let mut visual = VisualTestContext::from_window(window.into(), cx);
    let data_dir = shell.read_with(&visual, |shell, _| shell.data.state.data_dir.clone());
    visual.update(|_, cx| {
        assert!(shell.update(cx, |shell, cx| shell.select_settings_section("app", cx)));
        assert_eq!(UiPreferences::get(cx).theme, ThemeChoice::System);
        AppShell::sync_appearance(WindowAppearance::Dark, cx);
        assert_eq!(Theme::global(cx).mode, ThemeMode::Dark);
    });
    redraw(&mut visual);
    let light = visual.debug_bounds("appearance-light").unwrap();
    visual.simulate_click(light.center(), Default::default());
    visual.read(|cx| {
        assert_eq!(UiPreferences::get(cx).theme, ThemeChoice::Light);
        assert_eq!(Theme::global(cx).mode, ThemeMode::Light);
        assert_eq!(
            Theme::global(cx).background,
            rgb(theme::active().ground).into()
        );
    });
    let saved =
        await_preferences(data_dir.clone(), |prefs| prefs.theme == ThemeChoice::Light).await;
    assert_eq!(saved.theme, ThemeChoice::Light);

    redraw(&mut visual);
    let dark = visual.debug_bounds("appearance-dark").unwrap();
    visual.simulate_click(dark.center(), Default::default());
    visual.update(|_, cx| {
        AppShell::sync_appearance(WindowAppearance::Light, cx);
        assert_eq!(Theme::global(cx).mode, ThemeMode::Dark);
    });
    await_preferences(data_dir, |prefs| prefs.theme == ThemeChoice::Dark).await;
}

#[gpui::test]
async fn dragging_the_meeting_divider_saves_the_rendered_width(cx: &mut TestAppContext) {
    let (window, shell) = open_workspace(
        Arc::new(Store::open(":memory:").unwrap()),
        Screen::Meetings,
        cx,
    )
    .await;
    let mut visual = VisualTestContext::from_window(window.into(), cx);
    visual.simulate_resize(gpui::size(px(1440.), px(900.)));
    redraw(&mut visual);
    let initial = visual.debug_bounds("Resize meeting list").unwrap().center();
    let mut moved = initial;
    moved.x += px(52.);
    visual.simulate_mouse_down(initial, gpui::MouseButton::Left, Default::default());
    visual.simulate_event(gpui::MouseMoveEvent {
        position: moved,
        modifiers: Default::default(),
        pressed_button: Some(gpui::MouseButton::Left),
    });
    visual.simulate_mouse_up(moved, gpui::MouseButton::Left, Default::default());
    redraw(&mut visual);
    let actual = visual.debug_bounds("Resize meeting list").unwrap().center();
    assert!((actual.x - moved.x).abs() <= px(2.));
    let data_dir = shell.read_with(&visual, |shell, _| shell.data.state.data_dir.clone());
    let saved = await_preferences(data_dir, |prefs| {
        prefs.meetings_width > theme::MEETINGS_PANE_DEFAULT
    })
    .await;
    assert!((px(saved.meetings_width) - (actual.x - px(theme::RAIL_WIDTH))).abs() <= px(2.));
}

async fn await_preferences(
    data_dir: PathBuf,
    matches: impl Fn(Preferences) -> bool + Send + 'static,
) -> Preferences {
    TOKIO
        .spawn(async move {
            tokio::time::timeout(Duration::from_secs(2), async move {
                loop {
                    let prefs = Preferences::read(&data_dir);
                    if matches(prefs) {
                        break prefs;
                    }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .expect("desktop preferences were not saved")
        })
        .await
        .unwrap()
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
async fn moving_the_pointer_does_not_take_keyboard_focus_from_the_list(cx: &mut TestAppContext) {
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
    visual.simulate_keystrokes("enter");
    redraw(&mut visual);
    assert_eq!(
        shell.read_with(&visual, |shell, _| shell.route),
        Screen::Meeting(selected)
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
    cx.executor().allow_parking();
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

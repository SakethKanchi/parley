use super::*;
use store::{Store, TodoFilter};

#[test]
fn person_counts_follow_completion_and_count_shared_tasks_once() {
    let store = Store::open(":memory:").unwrap();
    let id = store
        .create_meeting(Some("guild"), None, None, None)
        .unwrap();
    let notes = [
        store::ActionItem {
            assignee: Some("Rita".into()),
            task: "Open task".into(),
        },
        store::ActionItem {
            assignee: Some("Rita".into()),
            task: "Completed task".into(),
        },
        store::ActionItem {
            assignee: None,
            task: "Unassigned task".into(),
        },
    ];
    store.seed_todos(id, "guild", &notes, None).unwrap();
    let rows = store.list_todos("guild", TodoFilter::default()).unwrap();
    let completed = rows
        .iter()
        .find(|item| item.task == "Completed task")
        .unwrap();
    Mutation::Patch(
        completed.id,
        TodoPatch {
            done: Some(true),
            ..Default::default()
        },
    )
    .apply(&store)
    .unwrap();
    let open = rows.iter().find(|item| item.task == "Open task").unwrap();
    Mutation::Patch(
        open.id,
        TodoPatch {
            assignees: Some(vec![
                TodoAssignee {
                    user_id: None,
                    name: Some("Rita".into()),
                },
                TodoAssignee {
                    user_id: None,
                    name: Some("Nova".into()),
                },
            ]),
            ..Default::default()
        },
    )
    .apply(&store)
    .unwrap();
    let rows = store.list_todos("guild", TodoFilter::default()).unwrap();
    let open_only = filters(&rows, false, None);
    let all = filters(&rows, true, None);
    let counts = |chips: Vec<Filter>| {
        chips
            .into_iter()
            .map(|chip| (chip.name, chip.count))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        counts(open_only),
        vec![
            ("Everyone".into(), 2),
            ("Nova".into(), 1),
            ("Rita".into(), 1),
            ("Unassigned".into(), 1)
        ]
    );
    assert_eq!(
        counts(all),
        vec![
            ("Everyone".into(), 3),
            ("Nova".into(), 1),
            ("Rita".into(), 2),
            ("Unassigned".into(), 1)
        ]
    );
}

#[gpui::test]
async fn action_controls_persist_edits_and_merge(cx: &mut gpui::TestAppContext) {
    let store = std::sync::Arc::new(Store::open(":memory:").unwrap());
    let meeting = store
        .create_meeting(Some("guild"), Some("voice"), Some("Planning"), None)
        .unwrap();
    store
        .add_attendee(meeting, Some("nova"), Some("Nova"))
        .unwrap();
    store
        .add_attendee(meeting, Some("rita"), Some("Rita"))
        .unwrap();
    store
        .seed_todos(
            meeting,
            "guild",
            &[
                store::ActionItem {
                    assignee: Some("Rita".into()),
                    task: "Run the test build".into(),
                },
                store::ActionItem {
                    assignee: Some("Rita".into()),
                    task: "Start a test build".into(),
                },
            ],
            None,
        )
        .unwrap();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let mut data = AppData::detached(
        store.clone(),
        std::env::temp_dir(),
        runtime.handle().clone(),
    )
    .unwrap();
    data.guild_id = Some("guild".into());
    cx.update(|cx| {
        crate::bind_keys(cx);
        theme::install_components(cx);
    });
    let window = cx
        .update(|cx| {
            cx.open_window(Default::default(), |window, cx| {
                let shell =
                    cx.new(|cx| crate::AppShell::new(data, Screen::ActionItems, window, cx));
                cx.new(|cx| gpui_component::Root::new(shell, window, cx))
            })
        })
        .await
        .unwrap();

    let mut visual = gpui::VisualTestContext::from_window(window.into(), cx);
    let redraw = |visual: &mut gpui::VisualTestContext| {
        visual.run_until_parked();
        visual.update(|window, cx| window.draw(cx).clear(cx));
    };
    let click = |visual: &mut gpui::VisualTestContext, selector| {
        redraw(visual);
        let bounds = visual
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("Missing control: {selector}"));
        visual.simulate_mouse_move(bounds.center(), None, Default::default());
        redraw(visual);
        visual.simulate_click(bounds.center(), Default::default());
        redraw(visual);
    };
    let get = |id| store.get_todo(id).unwrap().unwrap();
    click(&mut visual, "check-2");
    assert_eq!(get(2).done, 1);
    assert!(visual.debug_bounds("Start a test build").is_none());
    click(&mut visual, "Show completed");
    assert!(visual.debug_bounds("Start a test build").is_some());

    click(&mut visual, "edit-2");
    visual.simulate_keystrokes(if cfg!(target_os = "macos") {
        "cmd-a"
    } else {
        "ctrl-a"
    });
    visual.simulate_input("Run a clean test build");
    visual.simulate_keystrokes("enter");
    redraw(&mut visual);
    assert_eq!(get(2).task, "Run a clean test build");

    click(&mut visual, "reassign-2");
    click(&mut visual, "assign-2-0");
    click(&mut visual, "assign-2-1");
    click(&mut visual, "Save assignees");
    let reassigned = get(2);
    assert_eq!(reassigned.assignees.len(), 1);
    assert_eq!(reassigned.assignees[0].user_id.as_deref(), Some("nova"));

    visual.simulate_keystrokes("up backspace");
    redraw(&mut visual);
    assert!(visual.update(|window, cx| window.has_active_dialog(cx)));
    assert!(get(2).deleted_at.is_none());
    visual.simulate_keystrokes("escape");
    redraw(&mut visual);
    click(&mut visual, "delete-2");
    assert!(get(2).deleted_at.is_some());
    assert!(visual.debug_bounds("Run a clean test build").is_none());
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(400));
    click(&mut visual, "Undo");
    assert!(get(2).deleted_at.is_none());
    assert!(visual.debug_bounds("Run a clean test build").is_some());

    click(&mut visual, "Merge duplicates");
    click(&mut visual, "check-2");
    click(&mut visual, "check-1");
    click(&mut visual, "Merge selected");
    assert!(get(2).deleted_at.is_none());
    visual.simulate_keystrokes("enter");
    redraw(&mut visual);
    assert!(get(2).deleted_at.is_some());
    let kept = get(1);
    assert_eq!(kept.task, "Run the test build");
    assert_eq!(kept.meeting_id, Some(meeting));
    assert_eq!(kept.done, 0);
    let mut owners: Vec<_> = kept
        .assignees
        .iter()
        .filter_map(|owner| owner.user_id.as_deref())
        .collect();
    owners.sort_unstable();
    assert_eq!(owners, ["nova", "rita"]);
}

#[gpui::test]
async fn failed_edit_refreshes_action_items_and_keeps_the_error(cx: &mut gpui::TestAppContext) {
    let store = std::sync::Arc::new(Store::open(":memory:").unwrap());
    let meeting = store
        .create_meeting(Some("guild"), None, None, None)
        .unwrap();
    store
        .seed_todos(
            meeting,
            "guild",
            &[store::ActionItem {
                assignee: None,
                task: "Old task".into(),
            }],
            None,
        )
        .unwrap();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let mut data = AppData::detached(
        store.clone(),
        std::env::temp_dir(),
        runtime.handle().clone(),
    )
    .unwrap();
    data.guild_id = Some("guild".into());
    let view = cx.update(|cx| {
        crate::bind_keys(cx);
        theme::install_components(cx);
        cx.new(|cx| ActionItems::new(data, Screen::ActionItems, cx))
    });
    let root = view.clone();
    let window = cx
        .update(|cx| {
            cx.open_window(Default::default(), move |window, cx| {
                cx.new(|cx| gpui_component::Root::new(root, window, cx))
            })
        })
        .await
        .unwrap();

    let mut visual = gpui::VisualTestContext::from_window(window.into(), cx);
    visual.run_until_parked();
    visual.update(|window, cx| window.draw(cx).clear(cx));
    let edit = visual.debug_bounds("edit-1").unwrap();
    visual.simulate_click(edit.center(), Default::default());
    visual.run_until_parked();
    visual.update(|window, cx| {
        assert!(matches!(view.read(cx).mode, Mode::Edit { .. }));
        window.draw(cx).clear(cx);
    });

    store
        .replace_auto_todos(meeting, "guild", &[], None)
        .unwrap();
    visual.simulate_keystrokes("enter");
    visual.run_until_parked();
    visual.update(|window, cx| {
        let view = view.read(cx);
        assert!(matches!(view.mode, Mode::Browse));
        assert_eq!(view.error.as_deref(), Some("action item not found"));
        window.draw(cx).clear(cx);
    });
    assert!(visual.debug_bounds("Old task").is_none());
}

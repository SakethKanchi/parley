use std::sync::LazyLock;

use super::*;
use gpui::{TestAppContext, VisualTestContext, WindowHandle};

static TOKIO: LazyLock<tokio::runtime::Runtime> =
    LazyLock::new(|| tokio::runtime::Runtime::new().unwrap());

fn test_data(store: Arc<Store>) -> AppData {
    let mut data = AppData::detached(store, std::env::temp_dir(), TOKIO.handle().clone()).unwrap();
    data.guild_id = Some("guild".into());
    data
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

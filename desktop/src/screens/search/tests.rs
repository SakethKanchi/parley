use std::{cell::Cell, rc::Rc, sync::Arc};

use gpui::{TestAppContext, VisualTestContext};
use store::{Store, UtteranceContent};

use super::*;

#[gpui::test]
async fn searches_real_transcripts_and_activates_a_matching_line(cx: &mut TestAppContext) {
    let store = Arc::new(Store::open(":memory:").unwrap());
    for guild in ["other", "guild"] {
        let meeting = store
            .create_meeting(Some(guild), None, Some("voice"), None)
            .unwrap();
        store
            .replace_utterances(
                meeting,
                &[UtteranceContent {
                    display_name: Some("Rita".into()),
                    start_ms: Some(91_000),
                    text: Some("🎮 Co-op works. co-op ships.".into()),
                    ..Default::default()
                }],
                true,
            )
            .unwrap();
    }
    let expected = store.list_recent("guild", None).unwrap()[0].meeting.id;
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let mut data =
        AppData::detached(store, std::env::temp_dir(), runtime.handle().clone()).unwrap();
    data.guild_id = Some("guild".into());
    cx.background_executor.allow_parking();
    let search = cx.update(|cx| {
        theme::install_components(cx);
        cx.new(|cx| Search::new(data, Screen::Search, cx))
    });
    let destination = Rc::new(Cell::new(None));
    let _navigation = cx.update(|cx| {
        let destination = destination.clone();
        cx.subscribe(&search, move |_, event: &Navigate, _| {
            destination.set(Some(event.0))
        })
    });
    let root = search.clone();
    let window = cx
        .update(|cx| {
            cx.open_window(Default::default(), move |window, cx| {
                cx.new(|cx| gpui_component::Root::new(root, window, cx))
            })
        })
        .await
        .unwrap();

    let mut visual = VisualTestContext::from_window(window.into(), cx);
    visual.update(|window, cx| window.draw(cx).clear(cx));
    visual.simulate_input("co-op");
    visual.simulate_keystrokes("enter");
    visual
        .update(|_, cx| search.update(cx, |view, _| view.pending.take().unwrap()))
        .await;

    visual.update(|_, cx| {
        let State::Results(groups) = &search.read(cx).state else {
            panic!("expected search results")
        };
        let [group] = &groups[..] else {
            panic!("expected one matching meeting")
        };
        let [line] = &group.lines[..] else {
            panic!("expected one matching line")
        };
        assert_eq!(line.timestamp.as_deref(), Some("01:31"));
        assert_eq!(line.speaker.as_str(), "Rita");
        assert_eq!(line.text.as_str(), "🎮 Co-op works. co-op ships.");
        assert_eq!(
            line.matches
                .iter()
                .map(|range| &line.text[range.clone()])
                .collect::<Vec<_>>(),
            ["Co-op", "co-op"]
        );
    });

    visual.update(|window, cx| window.draw(cx).clear(cx));
    let result = visual.debug_bounds("search-result").unwrap();
    visual.simulate_click(result.center(), Default::default());
    assert_eq!(destination.take(), Some(Screen::Meeting(expected)));
    visual.update(|window, cx| window.draw(cx).clear(cx));
    visual.simulate_keystrokes("enter");
    visual.simulate_event(gpui::KeyUpEvent {
        keystroke: gpui::Keystroke::parse("enter").unwrap(),
    });
    assert_eq!(destination.get(), Some(Screen::Meeting(expected)));
}

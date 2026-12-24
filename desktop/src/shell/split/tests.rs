use super::*;

#[test]
fn splits_use_the_space_left_for_their_panes() {
    assert!(!meetings_visible(px(1000.)));
    assert!(!meetings_visible(px(theme::RAIL_WIDTH
        + theme::MEETINGS_SPLIT
        - 1.)));
    assert!(meetings_visible(px(
        theme::RAIL_WIDTH + theme::MEETINGS_SPLIT
    )));
    assert!(meetings_visible(px(1440.)));
    assert!(!reading_visible(px(theme::READING_SPLIT - 1.)));
    assert!(reading_visible(px(theme::READING_SPLIT)));
}

#[test]
fn restored_widths_respect_both_panes_and_the_window() {
    let available = content_width(px(1280.));
    assert_eq!(
        Pane::Meetings.clamp(px(20.), available),
        px(theme::MEETINGS_PANE_MIN)
    );
    assert_eq!(
        Pane::Meetings.clamp(px(999.), available),
        available - px(theme::DETAIL_PANE_MIN)
    );
    assert_eq!(
        Pane::Meetings.clamp(px(999.), content_width(px(1440.))),
        px(theme::MEETINGS_PANE_MAX)
    );
    let available = px(theme::READING_SPLIT);
    assert_eq!(
        Pane::Notes.clamp(px(-15.), available),
        px(theme::NOTES_PANE_MIN)
    );
    assert_eq!(
        Pane::Notes.clamp(px(999.), available),
        available - px(theme::TRANSCRIPT_PANE_MIN)
    );
    assert_eq!(
        Pane::Notes.clamp(px(999.), px(1700.)),
        px(theme::NOTES_PANE_MAX)
    );
}

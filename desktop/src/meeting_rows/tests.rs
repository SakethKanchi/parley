use super::*;

fn day(value: &str) -> NaiveDate {
    NaiveDate::parse_from_str(value, "%Y-%m-%d").unwrap()
}

#[test]
fn groups_by_local_calendar_day_with_a_rolling_week() {
    let today = day("2026-12-19");
    assert_eq!(DayGroup::for_date(today, Some(today)), DayGroup::Today);
    assert_eq!(
        DayGroup::for_date(today, Some(day("2026-12-18"))),
        DayGroup::Yesterday
    );
    assert_eq!(
        DayGroup::for_date(today, Some(day("2026-12-13"))),
        DayGroup::ThisWeek
    );
    assert_eq!(
        DayGroup::for_date(today, Some(day("2026-12-12"))),
        DayGroup::Earlier
    );
    assert_eq!(DayGroup::for_date(today, None), DayGroup::Earlier);
}

#[test]
fn formats_row_duration_and_local_time_like_the_dashboard() {
    let time = DateTime::parse_from_rfc3339("2026-12-17T15:42:00+05:30").unwrap();
    assert_eq!(short_time(&time, day("2026-12-17")), "3:42 PM");
    assert_eq!(short_time(&time, day("2026-12-19")), "Thu 3:42 PM");
    assert_eq!(short_time(&time, day("2027-01-01")), "Dec 17, 2026");
    assert_eq!(duration(43_000), "43s");
    assert_eq!(duration(720_000), "12m");
    assert_eq!(duration(4_320_000), "1h 12m");
    assert_eq!(duration(-1), "0s");
}

#[test]
fn filters_by_channel_id_even_if_the_names_match() {
    let store = Store::open(":memory:").unwrap();
    store
        .create_meeting(Some("guild"), Some("voice-a"), Some("Planning"), None)
        .unwrap();
    store
        .create_meeting(Some("guild"), Some("voice-b"), Some("Planning"), None)
        .unwrap();
    let meetings = MeetingHistory::load(&store, Some("guild")).unwrap();
    let all = meetings.groups(None);
    assert_eq!(all[0].rows.len(), 2);
    let filtered = meetings.groups(Some("voice-a"));
    assert_eq!(filtered[0].rows.len(), 1);
    assert_eq!(
        meetings.rows[filtered[0].rows[0]].channel_id.as_deref(),
        Some("voice-a")
    );
    assert!(meetings.groups(Some("missing")).is_empty());
}

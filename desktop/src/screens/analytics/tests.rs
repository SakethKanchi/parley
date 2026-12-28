use chrono::{Local, NaiveDate, TimeZone};
use store::Store;

use super::model::Report;

#[test]
fn active_days_include_older_meetings_and_participation_includes_silent_attendees() {
    let store = Store::open(":memory:").unwrap();
    let today = NaiveDate::from_ymd_opt(2026, 12, 19).unwrap();
    for (month, day, name) in [
        (11, 1, "Old name"),
        (12, 18, "New name"),
        (12, 18, "New name"),
    ] {
        let time = Local
            .with_ymd_and_hms(2026, month, day, 12, 0, 0)
            .unwrap()
            .to_rfc3339();
        let meeting = store
            .create_meeting(Some("guild"), None, None, Some(&time))
            .unwrap();
        store
            .add_attendee(meeting, Some("same-id"), Some(name))
            .unwrap();
        store.add_attendee(meeting, None, Some("Guest")).unwrap();
        store.add_attendee(meeting, None, Some("Guest")).unwrap();
    }

    let report = Report::load(&store, "guild", today).unwrap();
    assert_eq!(report.active_days, 2);
    assert_eq!(report.days.last().unwrap().count, 0);
    assert_eq!(report.days[28].count, 2);
    assert_eq!(
        report
            .people
            .iter()
            .map(|p| (p.name.as_str(), p.meetings))
            .collect::<Vec<_>>(),
        [("Guest", 3), ("New name", 3)]
    );
}

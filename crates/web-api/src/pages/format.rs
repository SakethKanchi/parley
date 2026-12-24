//! Display formatting shared by every page: durations, transcript offsets, people, and
//! dates in the viewer's time zone (from the `parley_tz` cookie that `head.html` sets).

use std::borrow::Cow;

use chrono::{DateTime, Datelike, Days, NaiveDate, TimeZone, Utc};
use chrono_tz::Tz;
use serde_json::Value;

/// "45s", "11m", "1h 12m".
pub fn duration(ms: i64) -> String {
    let seconds = ms.max(0) / 1000;
    let (hours, minutes) = (seconds / 3600, seconds % 3600 / 60);
    match (hours, minutes) {
        (0, 0) => format!("{seconds}s"),
        (0, _) => format!("{minutes}m"),
        (_, 0) => format!("{hours}h"),
        _ => format!("{hours}h {minutes}m"),
    }
}

/// A transcript offset: "04:12", or "1:04:12" past an hour.
pub fn offset(ms: i64) -> String {
    let seconds = ms.max(0) / 1000;
    let (hours, minutes, seconds) = (seconds / 3600, seconds % 3600 / 60, seconds % 60);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes:02}:{seconds:02}")
    }
}

/// Two-letter initials: "Red Widow" → "RW", "Thor" → "TH".
pub fn initials(name: &str) -> String {
    let mut words = name.split_whitespace();
    let letters: String = match (words.next(), words.next()) {
        (Some(first), Some(second)) => first
            .chars()
            .take(1)
            .chain(second.chars().take(1))
            .collect(),
        (Some(only), None) => only.chars().take(2).collect(),
        _ => "?".into(),
    };
    letters.to_uppercase()
}

const PERSON_COLORS: [&str; 6] = [
    "var(--color-person-1)",
    "var(--color-person-2)",
    "var(--color-person-3)",
    "var(--color-person-4)",
    "var(--color-person-5)",
    "var(--color-person-6)",
];

/// A stable slot in the six-color identity palette.
pub fn person_index(name: &str) -> usize {
    let hash = name.bytes().fold(0x811c_9dc5_u32, |h, b| {
        (h ^ u32::from(b)).wrapping_mul(0x0100_0193)
    });
    hash as usize % PERSON_COLORS.len()
}

pub(crate) fn person_color(name: &str) -> &'static str {
    PERSON_COLORS[person_index(name)]
}

/// Each speaker's percent of a summary's talk time, longest first; empty without usable numbers.
pub fn talk_share(talktime: &Value) -> Vec<(String, f64)> {
    let mut speakers: Vec<_> = talktime
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|row| Some((row["displayName"].as_str()?, row["ms"].as_i64()?)))
        .filter(|(_, ms)| *ms > 0)
        .collect();
    speakers.sort_by_key(|(_, ms)| std::cmp::Reverse(*ms));
    let total: f64 = speakers.iter().map(|(_, ms)| *ms as f64).sum();
    speakers
        .into_iter()
        .map(|(name, ms)| (name.to_owned(), ms as f64 * 100.0 / total))
        .collect()
}

/// RFC 3339, or SQLite's zone-less `YYYY-MM-DD HH:MM:SS[.fff]` (older rows and demo data), read as UTC.
pub fn parse_utc(value: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(value)
        .map(|t| t.with_timezone(&Utc))
        .ok()
        .or_else(|| {
            chrono::NaiveDateTime::parse_from_str(value, "%Y-%m-%d %H:%M:%S%.f")
                .ok()
                .map(|t| t.and_utc())
        })
}

pub(super) fn named_meeting_title(title: Option<&str>) -> Option<&str> {
    title.filter(|title| !title.trim().is_empty())
}

pub(super) fn meeting_title<'a>(
    title: Option<&'a str>,
    started_at: &str,
    clock: &Clock,
) -> Cow<'a, str> {
    if let Some(title) = named_meeting_title(title) {
        return title.into();
    }
    let date = clock.date_time(started_at);
    if date.is_empty() {
        "Untitled meeting".into()
    } else {
        date.into()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DayGroup {
    Today,
    Yesterday,
    ThisWeek,
    Earlier,
}

impl DayGroup {
    pub fn for_date(date: NaiveDate, today: NaiveDate) -> Self {
        match (today - date).num_days() {
            ..=0 => Self::Today,
            1 => Self::Yesterday,
            2..=6 => Self::ThisWeek,
            _ => Self::Earlier,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Today => "Today",
            Self::Yesterday => "Yesterday",
            Self::ThisWeek => "This week",
            Self::Earlier => "Earlier",
        }
    }
}

/// "Dec 11", or "Dec 11, 2025" outside the current year.
pub fn date_label<T: TimeZone>(time: &DateTime<T>, today: NaiveDate) -> String
where
    T::Offset: std::fmt::Display,
{
    let format = if time.year() == today.year() {
        "%b %-d"
    } else {
        "%b %-d, %Y"
    };
    time.format(format).to_string()
}

/// A short row label: "3:42 PM" today, "Mon 2:00 PM" this week, or "Dec 3".
pub fn short_time<T: TimeZone>(time: &DateTime<T>, today: NaiveDate) -> String
where
    T::Offset: std::fmt::Display,
{
    match DayGroup::for_date(time.date_naive(), today) {
        DayGroup::Today | DayGroup::Yesterday => time.format("%-I:%M %p").to_string(),
        DayGroup::ThisWeek => time.format("%a %-I:%M %p").to_string(),
        DayGroup::Earlier => date_label(time, today),
    }
}

/// The viewer's clock: their time zone and the current instant.
pub(crate) struct Clock {
    pub tz: Tz,
    pub now: DateTime<Utc>,
}

impl Clock {
    pub(crate) fn new(cookie: Option<&str>, now_ms: u64) -> Self {
        let tz = cookie
            .and_then(|value| {
                percent_encoding::percent_decode_str(value)
                    .decode_utf8()
                    .ok()
            })
            .and_then(|name| name.parse().ok())
            .unwrap_or(Tz::UTC);
        let now = Utc
            .timestamp_millis_opt(now_ms as i64)
            .single()
            .unwrap_or_default();
        Self { tz, now }
    }

    fn local(&self, iso: &str) -> Option<DateTime<Tz>> {
        parse_utc(iso).map(|t| t.with_timezone(&self.tz))
    }

    /// "3:42 PM".
    pub(crate) fn time(&self, iso: &str) -> String {
        self.local(iso)
            .map(|t| t.format("%-I:%M %p").to_string())
            .unwrap_or_default()
    }

    /// "Dec 11", or "Dec 11, 2025" outside the current year.
    pub(crate) fn date(&self, iso: &str) -> String {
        let Some(t) = self.local(iso) else {
            return String::new();
        };
        date_label(&t, self.now.with_timezone(&self.tz).date_naive())
    }

    /// "Dec 11, 11:02 AM".
    pub(crate) fn date_time(&self, iso: &str) -> String {
        let date = self.date(iso);
        if date.is_empty() {
            String::new()
        } else {
            format!("{date}, {}", self.time(iso))
        }
    }

    /// "Today", "Yesterday", "This week" (the last seven days) or "Earlier".
    pub(crate) fn day_group(&self, iso: &str) -> &'static str {
        self.local(iso)
            .map_or(DayGroup::Earlier, |t| {
                DayGroup::for_date(
                    t.date_naive(),
                    self.now.with_timezone(&self.tz).date_naive(),
                )
            })
            .label()
    }

    /// A short label that fits a list row: "3:42 PM" today, "Mon 2:00 PM" this week, else "Dec 3".
    pub(crate) fn short(&self, iso: &str) -> String {
        self.local(iso)
            .map(|t| short_time(&t, self.now.with_timezone(&self.tz).date_naive()))
            .unwrap_or_default()
    }

    /// Milliseconds since `iso`, for running timers.
    pub(crate) fn elapsed_ms(&self, iso: &str) -> i64 {
        self.local(iso)
            .map(|t| (self.now - t.with_timezone(&Utc)).num_milliseconds().max(0))
            .unwrap_or(0)
    }

    /// The local date `days` ago, as "YYYY-MM-DD", for charts that bucket by day.
    pub(crate) fn day_key(&self, days_ago: i64) -> String {
        // Calendar days, not 24-hour blocks, so a DST change neither skips nor repeats a day.
        (self.now.with_timezone(&self.tz).date_naive() - Days::new(days_ago.max(0) as u64))
            .format("%Y-%m-%d")
            .to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations_and_offsets_read_like_the_design() {
        assert_eq!(duration(45_000), "45s");
        assert_eq!(duration(11 * 60_000), "11m");
        assert_eq!(duration(72 * 60_000), "1h 12m");
        assert_eq!(duration(2 * 3_600_000), "2h");
        assert_eq!(offset(252_000), "04:12");
        assert_eq!(offset(3_852_000), "1:04:12");
    }

    #[test]
    fn initials_take_two_letters() {
        assert_eq!(initials("Red Widow"), "RW");
        assert_eq!(initials("thor"), "TH");
        assert_eq!(initials("  "), "?");
    }

    #[test]
    fn talk_share_orders_speakers_and_skips_unusable_rows() {
        let talk = serde_json::json!([
            {"displayName": "Ana", "ms": 1_000},
            {"displayName": "Bo", "ms": 3_000},
            {"displayName": "Silent", "ms": 0},
            {"displayName": "Old row"},
        ]);
        assert_eq!(
            talk_share(&talk),
            [("Bo".to_owned(), 75.0), ("Ana".to_owned(), 25.0)]
        );
        assert!(talk_share(&Value::Null).is_empty());
    }

    #[test]
    fn dates_follow_the_viewer_time_zone() {
        // 2026-12-15 03:00 UTC is still Dec 14 in New York.
        let now = Utc.with_ymd_and_hms(2026, 12, 15, 3, 0, 0).unwrap();
        let clock = Clock::new(Some("America%2FNew_York"), now.timestamp_millis() as u64);
        assert_eq!(clock.time("2026-12-15T01:30:00.000Z"), "8:30 PM");
        assert_eq!(clock.day_group("2026-12-15T01:30:00.000Z"), "Today");
        assert_eq!(clock.day_group("2026-12-14T01:30:00.000Z"), "Yesterday");
        assert_eq!(clock.day_group("2026-12-10T12:00:00.000Z"), "This week");
        assert_eq!(clock.day_group("2026-11-01T12:00:00.000Z"), "Earlier");
        assert_eq!(clock.date("2025-03-02T12:00:00.000Z"), "Mar 2, 2025");

        let utc = Clock::new(Some("Not/AZone"), now.timestamp_millis() as u64);
        assert_eq!(utc.time("2026-12-15T01:30:00.000Z"), "1:30 AM");
        assert_eq!(clock.time("2026-12-15 01:30:00"), "8:30 PM");
        assert_eq!(clock.time("2026-12-15 01:30:00.250"), "8:30 PM");
    }

    #[test]
    fn day_keys_step_calendar_days_across_dst() {
        // 00:30 on 2026-03-09 in New York, the day after clocks sprang forward.
        let spring = Utc.with_ymd_and_hms(2026, 3, 9, 4, 30, 0).unwrap();
        let clock = Clock::new(Some("America%2FNew_York"), spring.timestamp_millis() as u64);
        assert_eq!(clock.day_key(0), "2026-03-09");
        assert_eq!(clock.day_key(1), "2026-03-08");
        // 23:30 on 2026-11-01, the day clocks fell back.
        let fall = Utc.with_ymd_and_hms(2026, 11, 2, 4, 30, 0).unwrap();
        let clock = Clock::new(Some("America%2FNew_York"), fall.timestamp_millis() as u64);
        assert_eq!(clock.day_key(0), "2026-11-01");
        assert_eq!(clock.day_key(1), "2026-10-31");
    }
}

//! Display formatting shared by every page: durations, transcript offsets, people, and
//! dates in the viewer's time zone (from the `parley_tz` cookie that `head.html` sets).

use std::borrow::Cow;

use chrono::{DateTime, Datelike, Days, TimeZone, Utc};
use chrono_tz::Tz;

/// "45s", "11m", "1h 12m".
pub(crate) fn duration(ms: i64) -> String {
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
pub(crate) fn offset(ms: i64) -> String {
    let seconds = ms.max(0) / 1000;
    let (hours, minutes, seconds) = (seconds / 3600, seconds % 3600 / 60, seconds % 60);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes:02}:{seconds:02}")
    }
}

/// Two-letter initials: "Red Widow" → "RW", "Thor" → "TH".
pub(crate) fn initials(name: &str) -> String {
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

/// One of the muted identity colors, stable for a given name.
pub(crate) fn person_color(name: &str) -> &'static str {
    const COLORS: [&str; 6] = [
        "var(--color-person-1)",
        "var(--color-person-2)",
        "var(--color-person-3)",
        "var(--color-person-4)",
        "var(--color-person-5)",
        "var(--color-person-6)",
    ];
    let hash = name.bytes().fold(0x811c_9dc5_u32, |h, b| {
        (h ^ u32::from(b)).wrapping_mul(0x0100_0193)
    });
    COLORS[hash as usize % COLORS.len()]
}

/// RFC 3339, or SQLite's zone-less `YYYY-MM-DD HH:MM:SS[.fff]` (older rows and demo data), read as UTC.
pub(crate) fn parse_utc(value: &str) -> Option<DateTime<Utc>> {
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
        if t.year() == self.now.with_timezone(&self.tz).year() {
            t.format("%b %-d").to_string()
        } else {
            t.format("%b %-d, %Y").to_string()
        }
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
        let Some(t) = self.local(iso) else {
            return "Earlier";
        };
        let today = self.now.with_timezone(&self.tz).date_naive();
        match (today - t.date_naive()).num_days() {
            ..=0 => "Today",
            1 => "Yesterday",
            2..=6 => "This week",
            _ => "Earlier",
        }
    }

    /// A short label that fits a list row: "3:42 PM" today, "Mon 2:00 PM" this week, else "Dec 3".
    pub(crate) fn short(&self, iso: &str) -> String {
        match self.day_group(iso) {
            "Today" | "Yesterday" => self.time(iso),
            "This week" => self
                .local(iso)
                .map(|t| t.format("%a %-I:%M %p").to_string())
                .unwrap_or_default(),
            _ => self.date(iso),
        }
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

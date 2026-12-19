use std::collections::HashMap;

use chrono::{Days, Local, NaiveDate};
use serde_json::Value;
use store::{GuildStats, Store};

use crate::meeting_rows::parse_utc;

pub(super) struct Report {
    pub stats: GuildStats,
    pub active_days: usize,
    pub dated_meetings: i64,
    pub total_ms: i64,
    pub days: [Day; 30],
    pub people: Vec<Person>,
}

pub(super) struct Day {
    pub date: NaiveDate,
    pub count: i64,
}

pub(super) struct Person {
    pub name: String,
    pub meetings: usize,
    pub ms: i64,
    pub words: i64,
}

#[derive(Eq, Hash, PartialEq)]
enum PersonKey {
    User(String),
    Name(String),
}

impl PersonKey {
    fn new(id: Option<String>, name: &str) -> Self {
        match id.filter(|id| !id.is_empty()) {
            Some(id) => Self::User(id),
            None => Self::Name(name.to_owned()),
        }
    }
}

impl Report {
    pub fn load(store: &Store, guild: &str, today: NaiveDate) -> store::Result<Self> {
        let analytics = web_api::ops::guild_analytics(store, guild)?;
        let mut counts = HashMap::new();
        let mut attendance = HashMap::new();
        for row in store.list_recent(guild, Some(-1))? {
            let meeting = row.meeting;
            if let Some(time) = meeting.started_at.as_deref().and_then(parse_utc) {
                let day = time.with_timezone(&Local).date_naive();
                *counts.entry(day).or_insert(0) += 1;
            }
            // The newest meeting supplies the name; anonymous rows can repeat within one meeting.
            for attendee in store.list_attendees(meeting.id)? {
                let name = attendee
                    .display_name
                    .filter(|name| !name.is_empty())
                    .unwrap_or_else(|| "Unknown".into());
                let key = PersonKey::new(attendee.user_id, &name);
                let entry = attendance.entry(key).or_insert((name, 0, None));
                if entry.2 != Some(meeting.id) {
                    entry.1 += 1;
                    entry.2 = Some(meeting.id);
                }
            }
        }
        let mut people = Vec::with_capacity(analytics.leaderboard.len().max(attendance.len()));
        for speaker in analytics.leaderboard {
            let key = PersonKey::new(speaker.user_id, &speaker.display_name);
            let (name, meetings, _) =
                attendance
                    .remove(&key)
                    .unwrap_or((speaker.display_name, speaker.meetings, None));
            people.push(Person {
                name,
                meetings,
                ms: metric(&speaker.ms),
                words: metric(&speaker.words),
            });
        }
        people.extend(attendance.into_values().map(|(name, meetings, _)| Person {
            name,
            meetings,
            ms: 0,
            words: 0,
        }));
        people.sort_unstable_by(|a, b| b.ms.cmp(&a.ms).then_with(|| a.name.cmp(&b.name)));
        let days = std::array::from_fn(|index| {
            let date = today - Days::new((29 - index) as u64);
            Day {
                date,
                count: counts.get(&date).copied().unwrap_or_default(),
            }
        });
        Ok(Self {
            total_ms: metric(&analytics.stats.total_talk_ms),
            stats: analytics.stats,
            active_days: counts.len(),
            dated_meetings: counts.values().sum(),
            days,
            people,
        })
    }
}

fn metric(value: &Value) -> i64 {
    value
        .as_f64()
        .or_else(|| value.as_str()?.parse().ok())
        .filter(|value| value.is_finite() && *value > 0.)
        .map_or(0, |value| value as i64)
}

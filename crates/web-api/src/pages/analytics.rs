//! Meeting cadence, conversation volume, and participation for the selected server.

use std::{cmp::Reverse, collections::HashMap};

use askama::Template;
use axum::{Router, extract::State, http::StatusCode, response::Response, routing::get};
use chrono::{Days, NaiveDate};
use chrono_tz::Tz;
use serde_json::Value;
use store::{Store, TalkTime};

use super::{Clock, Shell, duration, format::parse_utc, render};
use crate::{
    AppState, Result,
    meetings::{GuildAnalytics, guild_analytics},
};

pub(super) fn routes() -> Router<AppState> {
    Router::new().route("/analytics", get(page))
}

#[derive(Template)]
#[template(path = "analytics.html")]
struct AnalyticsPage {
    shell: Shell,
    analytics: Option<Analytics>,
    failed: bool,
}

struct Analytics {
    total_meetings: i64,
    active_days: usize,
    talk_time: String,
    utterances: i64,
    meetings_per_day: String,
    tasks_total: i64,
    tasks_open: i64,
    tasks_done_percent: i64,
    bars: [Day; 30],
    people: Vec<Participant>,
    talk_leaders: usize,
    word_leaders: Vec<usize>,
}

struct Day {
    label: String,
    tick: String,
    count: i64,
    height: f64,
}

struct Participant {
    name: String,
    meetings: i64,
    ms: i64,
    words: i64,
    talk_percent: i64,
    tasks_done: i64,
    tasks_total: i64,
}

impl Participant {
    fn talk_time(&self) -> String {
        talk_duration(self.ms)
    }
}

async fn page(State(state): State<AppState>, shell: Shell) -> Result<Response> {
    let Some(guild) = shell.guild() else {
        return render(AnalyticsPage {
            shell,
            analytics: None,
            failed: false,
        });
    };
    let guild = guild.id.clone();
    let clock = Clock {
        tz: shell.clock.tz,
        now: shell.clock.now,
    };
    let loaded = state
        .db(move |db| Ok(load_analytics(db, &guild, &clock)?))
        .await;
    let failed = loaded.is_err();
    let mut response = render(AnalyticsPage {
        shell,
        analytics: loaded.ok(),
        failed,
    })?;
    if failed {
        *response.status_mut() = StatusCode::INTERNAL_SERVER_ERROR;
    }
    Ok(response)
}

fn load_analytics(db: &Store, guild: &str, clock: &Clock) -> store::Result<Analytics> {
    let GuildAnalytics { stats, leaderboard } = guild_analytics(db, guild)?;
    let counts = meeting_days(db, guild, clock.tz)?;
    let active_days = counts.len();
    let meetings_per_day = if active_days == 0 {
        "0".into()
    } else {
        let dated_meetings: i64 = counts.values().sum();
        format!("{:.1}", dated_meetings as f64 / active_days as f64)
    };
    let total_ms = metric(&stats.total_talk_ms);
    let (people, talk_leaders) = participation(db, guild, leaderboard, total_ms)?;
    let mut word_leaders: Vec<_> = (0..people.len()).filter(|&i| people[i].words > 0).collect();
    word_leaders.sort_by_key(|&i| Reverse(people[i].words));
    word_leaders.truncate(8);

    Ok(Analytics {
        total_meetings: stats.total_meetings,
        active_days,
        talk_time: talk_duration(total_ms),
        utterances: stats.total_utterances,
        meetings_per_day,
        tasks_total: stats.todos.total,
        tasks_open: stats.todos.open,
        tasks_done_percent: percent(stats.todos.done, stats.todos.total),
        bars: recent_days(clock, &counts),
        people,
        talk_leaders,
        word_leaders,
    })
}

fn metric(value: &Value) -> i64 {
    value
        .as_f64()
        .or_else(|| value.as_str()?.parse().ok())
        .filter(|value| value.is_finite() && *value > 0.0)
        .map_or(0, |value| value as i64)
}

fn talk_duration(ms: i64) -> String {
    if ms == 0 { "0m".into() } else { duration(ms) }
}

fn percent(part: i64, total: i64) -> i64 {
    if total == 0 {
        0
    } else {
        (100.0 * part as f64 / total as f64).round() as i64
    }
}

fn meeting_days(db: &Store, guild: &str, tz: Tz) -> store::Result<HashMap<NaiveDate, i64>> {
    // A server-local day bucket has lost the times needed to split it at the viewer's midnight.
    db.with_connection(|db| {
        let mut query = db.prepare(
            "SELECT started_at FROM meetings WHERE guild_id = ? AND started_at IS NOT NULL",
        )?;
        let mut rows = query.query([guild])?;
        let mut counts = HashMap::new();
        while let Some(row) = rows.next()? {
            let raw = row.get_ref(0)?;
            if let Some(time) = raw.as_str().ok().and_then(parse_utc) {
                *counts
                    .entry(time.with_timezone(&tz).date_naive())
                    .or_insert(0) += 1;
            }
        }
        Ok(counts)
    })
}

fn recent_days(clock: &Clock, counts: &HashMap<NaiveDate, i64>) -> [Day; 30] {
    let today = NaiveDate::parse_from_str(&clock.day_key(0), "%Y-%m-%d").expect("clock date");
    // Subtract calendar dates so a daylight saving change cannot skip or repeat a label.
    let mut bars = std::array::from_fn(|i| {
        let day = today - Days::new((29 - i) as u64);
        Day {
            label: day.format("%b %-d, %Y").to_string(),
            tick: if i % 6 == 0 || i == 29 {
                day.format("%b %-d").to_string()
            } else {
                String::new()
            },
            count: counts.get(&day).copied().unwrap_or_default(),
            height: 0.0,
        }
    });
    let max = bars.iter().map(|day| day.count).max().unwrap_or(0).max(1);
    for day in &mut bars {
        day.height = (100.0 * day.count as f64 / max as f64).max(2.0);
    }
    bars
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

fn participation(
    db: &Store,
    guild: &str,
    leaderboard: Vec<TalkTime>,
    total_ms: i64,
) -> store::Result<(Vec<Participant>, usize)> {
    db.with_connection(|db| {
        let mut attendance = HashMap::new();
        let mut query = db.prepare(
            "SELECT NULLIF(a.user_id, ''), COALESCE(NULLIF(a.display_name, ''), 'Unknown'),
                    COUNT(DISTINCT a.meeting_id), MAX(a.meeting_id)
             FROM attendees a JOIN meetings m ON m.id = a.meeting_id
             WHERE m.guild_id = ?
             GROUP BY 1, CASE WHEN NULLIF(a.user_id, '') IS NULL
                              THEN COALESCE(NULLIF(a.display_name, ''), 'Unknown') END",
        )?;
        // SQLite takes the display name from the latest meeting via the single MAX aggregate.
        let mut rows = query.query([guild])?;
        while let Some(row) = rows.next()? {
            let name: String = row.get(1)?;
            attendance.insert(PersonKey::new(row.get(0)?, &name), (name, row.get(2)?));
        }

        let mut tasks = HashMap::new();
        let mut query = db.prepare(
            "SELECT NULLIF(a.user_id, ''), MAX(a.display_name),
                    COUNT(DISTINCT CASE WHEN t.done = 1 THEN t.id END), COUNT(DISTINCT t.id)
             FROM todo_assignees a JOIN todos t ON t.id = a.todo_id
             WHERE t.guild_id = ? AND t.deleted_at IS NULL
             GROUP BY 1, CASE WHEN NULLIF(a.user_id, '') IS NULL THEN a.display_name END",
        )?;
        let mut rows = query.query([guild])?;
        while let Some(row) = rows.next()? {
            let name: String = row.get(1)?;
            tasks.insert(
                PersonKey::new(row.get(0)?, &name),
                (name, row.get(2)?, row.get(3)?),
            );
        }

        let mut people = Vec::with_capacity(leaderboard.len().max(attendance.len()));
        for speaker in leaderboard {
            let key = PersonKey::new(speaker.user_id, &speaker.display_name);
            let meetings = attendance
                .remove(&key)
                .map_or(speaker.meetings as i64, |(_, n)| n);
            let (_, tasks_done, tasks_total) = tasks.remove(&key).unwrap_or_default();
            let ms = metric(&speaker.ms);
            people.push(Participant {
                name: speaker.display_name,
                meetings,
                ms,
                words: metric(&speaker.words),
                talk_percent: percent(ms, total_ms).min(100),
                tasks_done,
                tasks_total,
            });
        }
        people.sort_by(|a, b| b.ms.cmp(&a.ms).then_with(|| a.name.cmp(&b.name)));
        let talk_leaders = people.len().min(8);
        let silent_start = people.len();
        let silent = |name, meetings, tasks_done, tasks_total| Participant {
            name,
            meetings,
            ms: 0,
            words: 0,
            talk_percent: 0,
            tasks_done,
            tasks_total,
        };
        people.extend(attendance.into_iter().map(|(key, (name, meetings))| {
            let (_, done, total) = tasks.remove(&key).unwrap_or_default();
            silent(name, meetings, done, total)
        }));
        people.extend(
            tasks
                .into_values()
                .map(|(name, done, total)| silent(name, 0, done, total)),
        );
        people[silent_start..].sort_by(|a, b| a.name.cmp(&b.name));
        Ok((people, talk_leaders))
    })
}

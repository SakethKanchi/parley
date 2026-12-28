use crate::todos::people_names;
use crate::{Meeting, Result, Store, all, timestamp, truthy};
use chrono::{DateTime, Days, Local, NaiveDate, NaiveDateTime};
use rusqlite::params;
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};

#[derive(Debug, Serialize)]
pub struct Guild {
    pub guild_id: String,
}

#[derive(Debug, Serialize)]
pub struct RichMeeting {
    #[serde(flatten)]
    pub meeting: Meeting,
    pub utterance_count: i64,
    pub attendee_count: i64,
    pub action_count: i64,
    pub open_action_count: i64,
    pub title: Value,
    pub tldr: Value,
    pub topic_count: usize,
    pub decision_count: usize,
    pub talktime: Value,
    pub attendee_names: Vec<Option<String>>,
    pub has_summary: bool,
    pub failed: bool,
}

#[derive(Debug, Serialize)]
pub struct TodoCounts {
    pub total: i64,
    pub open: i64,
    pub done: i64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GuildStats {
    pub total_meetings: i64,
    pub done_meetings: i64,
    pub first_meeting: Option<String>,
    pub last_meeting: Option<String>,
    pub total_utterances: i64,
    pub total_talk_ms: Value,
    pub people: i64,
    pub todos: TodoCounts,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TalkTime {
    pub user_id: Option<String>,
    pub display_name: String,
    pub ms: Value,
    pub words: Value,
    pub meetings: usize,
}

#[derive(Debug, Serialize)]
pub struct TimelineDay {
    pub date: String,
    pub count: i64,
}

fn parsed_json(raw: Option<&str>) -> Value {
    raw.and_then(|value| serde_json::from_str(value).ok())
        .unwrap_or(Value::Null)
}

fn add_metric(total: &mut Value, value: &Value) {
    if !truthy(value) {
        return;
    }
    if total.is_string() || value.is_string() {
        let to_string = |value: &Value| {
            value
                .as_str()
                .map_or_else(|| value.to_string(), str::to_owned)
        };
        *total = format!("{}{}", to_string(total), to_string(value)).into();
    } else if let Some(sum) = total
        .as_i64()
        .zip(value.as_i64())
        .and_then(|(a, b)| a.checked_add(b))
    {
        *total = sum.into();
    } else {
        let number = |value: &Value| {
            value
                .as_f64()
                .or_else(|| value.as_bool().map(|b| f64::from(u8::from(b))))
                .unwrap_or(f64::NAN)
        };
        *total = (number(total) + number(value)).into();
    }
}

fn meeting_day(raw: &str) -> Option<NaiveDate> {
    let date = raw.replacen(' ', "T", 1);
    if let Ok(date) = DateTime::parse_from_rfc3339(&date)
        .or_else(|_| DateTime::parse_from_str(&date, "%Y-%m-%dT%H:%M:%S%.f%z"))
    {
        return Some(date.with_timezone(&Local).date_naive());
    }
    for format in ["%Y-%m-%dT%H:%M:%S%.f", "%Y-%m-%dT%H:%M"] {
        if let Ok(date) = NaiveDateTime::parse_from_str(&date, format) {
            return Some(date.date());
        }
    }
    NaiveDate::parse_from_str(&date, "%Y-%m-%d")
        .ok()
        .map(|date| {
            date.and_hms_opt(0, 0, 0)
                .unwrap()
                .and_utc()
                .with_timezone(&Local)
                .date_naive()
        })
}

impl Store {
    pub fn list_guilds(&self) -> Result<Vec<Guild>> {
        self.with_connection(|db| {
            all(
                db,
                "SELECT guild_id FROM meetings WHERE guild_id IS NOT NULL
             UNION SELECT guild_id FROM guild_config WHERE guild_id IS NOT NULL
             UNION SELECT guild_id FROM guilds WHERE guild_id IS NOT NULL",
                [],
                |r| {
                    Ok(Guild {
                        guild_id: r.get(0)?,
                    })
                },
            )
        })
    }

    pub fn upsert_guild(&self, guild_id: &str, name: Option<&str>) -> Result<()> {
        if guild_id.is_empty() {
            return Ok(());
        }
        self.with_connection(|db| {
            db.execute(
                "INSERT INTO guilds (guild_id, name, updated_at) VALUES (?, ?, ?)
                 ON CONFLICT(guild_id) DO UPDATE SET name = excluded.name, updated_at = excluded.updated_at",
                params![guild_id, name, timestamp()],
            )?;
            Ok(())
        })
    }

    pub fn get_guild_names(&self) -> Result<BTreeMap<String, String>> {
        self.with_connection(|db| {
            let rows = all(
                db,
                "SELECT guild_id, name FROM guilds WHERE name IS NOT NULL",
                [],
                |r| {
                    Ok((
                        r.get::<_, Option<String>>(0)?
                            .unwrap_or_else(|| "null".into()),
                        r.get(1)?,
                    ))
                },
            )?;
            Ok(rows.into_iter().collect())
        })
    }

    pub fn list_recent_rich(&self, guild_id: &str, limit: Option<i64>) -> Result<Vec<RichMeeting>> {
        let limit = limit.unwrap_or(50);
        self.with_connection(|db| {
            let mut rows = all(db,
                "SELECT m.*,
                    (SELECT COUNT(*) FROM utterances u WHERE u.meeting_id = m.id) AS utterance_count,
                    (SELECT COUNT(*) FROM attendees a WHERE a.meeting_id = m.id) AS attendee_count,
                    (SELECT COUNT(*) FROM todos t WHERE t.meeting_id = m.id AND t.deleted_at IS NULL) AS action_count,
                    (SELECT COUNT(*) FROM todos t WHERE t.meeting_id = m.id AND t.done = 0 AND t.deleted_at IS NULL) AS open_action_count,
                    s.notes_json, s.talktime_json
                 FROM meetings m
                 LEFT JOIN summaries s ON s.meeting_id = m.id
                 WHERE m.guild_id = ? ORDER BY m.id DESC LIMIT ?",
                params![guild_id, limit], |r| {
                    let meeting = Meeting::row(r)?;
                    let failed = matches!(meeting.status.as_str(), "transcription_failed" | "summary_failed" | "processing");
                    let notes: Option<String> = r.get("notes_json")?;
                    let talktime: Option<String> = r.get("talktime_json")?;
                    let parsed = parsed_json(notes.as_deref());
                    let talktime = parsed_json(talktime.as_deref());
                    Ok(RichMeeting {
                        meeting, failed, utterance_count: r.get("utterance_count")?,
                        attendee_count: r.get("attendee_count")?, action_count: r.get("action_count")?,
                        open_action_count: r.get("open_action_count")?,
                        title: if truthy(&parsed["title"]) { parsed["title"].clone() } else { Value::Null },
                        tldr: parsed["tldr"].clone(),
                        topic_count: parsed["topics"].as_array().map_or(0, Vec::len),
                        decision_count: parsed["decisions"].as_array().map_or(0, Vec::len),
                        talktime: if truthy(&talktime) { talktime } else { json!([]) },
                        attendee_names: Vec::new(), has_summary: notes.is_some(),
                    })
                },
            )?;
            let mut attendees = HashMap::<_, Vec<_>>::new();
            for (meeting_id, name) in all(db,
                "SELECT meeting_id, display_name FROM attendees
                 WHERE meeting_id IN (SELECT id FROM meetings WHERE guild_id = ? ORDER BY id DESC LIMIT ?)
                 ORDER BY meeting_id, display_name",
                params![guild_id, limit],
                |r| Ok((r.get::<_, i64>(0)?, r.get::<_, Option<String>>(1)?)),
            )? {
                attendees.entry(meeting_id).or_default().push(name);
            }
            for row in &mut rows {
                row.attendee_names = attendees.remove(&row.meeting.id).unwrap_or_default();
            }
            Ok(rows)
        })
    }

    pub fn guild_stats(&self, guild_id: &str) -> Result<GuildStats> {
        self.with_connection(|db| {
            let (total_meetings, done_meetings, first_meeting, last_meeting) = db.query_row(
                "SELECT
                   COUNT(*) AS total_meetings,
                   SUM(CASE WHEN status = 'done' THEN 1 ELSE 0 END) AS done_meetings,
                   MIN(started_at) AS first_meeting,
                   MAX(started_at) AS last_meeting
                 FROM meetings WHERE guild_id = ?",
                [guild_id], |r| Ok((r.get(0)?, r.get::<_, Option<i64>>(1)?.unwrap_or_default(),
                    r.get::<_, Option<String>>(2)?.filter(|s| !s.is_empty()),
                    r.get::<_, Option<String>>(3)?.filter(|s| !s.is_empty()))),
            )?;
            let total_utterances = db.query_row(
                "SELECT COUNT(*) AS c FROM utterances u JOIN meetings m ON m.id = u.meeting_id WHERE m.guild_id = ?",
                [guild_id], |r| r.get(0),
            )?;
            let todos = db.query_row(
                "SELECT
                   COUNT(*) AS total,
                   SUM(CASE WHEN done = 0 THEN 1 ELSE 0 END) AS open,
                   SUM(CASE WHEN done = 1 THEN 1 ELSE 0 END) AS done
                 FROM todos WHERE guild_id = ? AND deleted_at IS NULL",
                [guild_id], |r| Ok(TodoCounts {
                    total: r.get(0)?, open: r.get::<_, Option<i64>>(1)?.unwrap_or_default(),
                    done: r.get::<_, Option<i64>>(2)?.unwrap_or_default(),
                }),
            )?;
            let people = db.query_row(
                "SELECT COUNT(DISTINCT user_id) AS c FROM attendees a JOIN meetings m ON m.id = a.meeting_id WHERE m.guild_id = ?",
                [guild_id], |r| r.get(0),
            )?;
            let mut total_talk_ms = 0.into();
            for row in all(db,
                "SELECT s.talktime_json FROM summaries s JOIN meetings m ON m.id = s.meeting_id WHERE m.guild_id = ?",
                [guild_id], |r| r.get::<_, Option<String>>(0),
            )? {
                if let Some(items) = parsed_json(row.as_deref()).as_array() {
                    for person in items {
                        if person.is_null() { break; }
                        add_metric(&mut total_talk_ms, &person["ms"]);
                    }
                }
            }
            Ok(GuildStats { total_meetings, done_meetings, first_meeting, last_meeting, total_utterances, total_talk_ms, people, todos })
        })
    }

    pub fn talk_time_leaderboard(&self, guild_id: &str) -> Result<Vec<TalkTime>> {
        self.with_connection(|db| {
            let rows = all(db,
                "SELECT s.meeting_id, s.talktime_json FROM summaries s JOIN meetings m ON m.id = s.meeting_id WHERE m.guild_id = ?",
                [guild_id], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, Option<String>>(1)?)),
            )?;
            let latest = people_names(db, guild_id)?;
            let mut attendee_ids = HashMap::<_, HashMap<_, _>>::new();
            // Iterate in the attendee index order so duplicate display names keep the same user ID.
            for (meeting_id, name, user_id) in all(db,
                "SELECT a.meeting_id, a.display_name, a.user_id
                 FROM meetings m
                 JOIN summaries s ON s.meeting_id = m.id
                 JOIN attendees a ON a.meeting_id = m.id
                 WHERE m.guild_id = ?
                 ORDER BY a.meeting_id, a.user_id",
                [guild_id],
                |r| Ok((r.get::<_, i64>(0)?, r.get::<_, Option<String>>(1)?, r.get::<_, Option<String>>(2)?)),
            )? {
                attendee_ids.entry(meeting_id).or_default().insert(name, user_id);
            }
            let mut indices = HashMap::new();
            let mut people = Vec::new();
            for (meeting, raw) in rows {
                let parsed = parsed_json(raw.as_deref());
                let string_items;
                let items = match &parsed {
                    Value::Array(items) => items,
                    Value::String(value) => {
                        string_items = value.chars().map(|c| Value::String(c.to_string())).collect();
                        &string_items
                    }
                    other if !truthy(other) => continue,
                    _ => return Err(crate::Error::Invalid("Stored talk time is not iterable.")),
                };
                let ids = attendee_ids.get(&meeting);
                for p in items {
                    if p.is_null() { return Err(crate::Error::Invalid("Stored talk time contains a null row.")); }
                    let name = p["displayName"].as_str().filter(|name| !name.is_empty()).unwrap_or("Unknown").to_owned();
                    let user_id = ids.and_then(|ids| ids.get(&Some(name.clone()))).cloned().flatten();
                    let key = user_id.clone().unwrap_or_else(|| format!("name:{name}"));
                    let next = people.len();
                    let index = *indices.entry(key).or_insert(next);
                    if index == next {
                        let display_name = user_id.as_ref().filter(|id| !id.is_empty()).and_then(|id| latest.get(id)).cloned().unwrap_or(name);
                        people.push(TalkTime { user_id, display_name, ms: 0.into(), words: 0.into(), meetings: 0 });
                    }
                    let entry = &mut people[index];
                    add_metric(&mut entry.ms, &p["ms"]);
                    add_metric(&mut entry.words, &p["words"]);
                    entry.meetings += 1;
                }
            }
            let ms = |row: &TalkTime| row.ms.as_f64().or_else(|| row.ms.as_str()?.parse().ok()).unwrap_or(f64::NAN);
            people.sort_by(|a, b| ms(b).partial_cmp(&ms(a)).unwrap_or(std::cmp::Ordering::Equal));
            Ok(people)
        })
    }

    pub fn meetings_timeline(&self, guild_id: &str, days: Option<u32>) -> Result<Vec<TimelineDay>> {
        self.with_connection(|db| {
            let rows = all(
                db,
                "SELECT started_at FROM meetings WHERE guild_id = ? AND started_at IS NOT NULL",
                [guild_id],
                |r| r.get::<_, String>(0),
            )?;
            let mut counts = HashMap::new();
            for date in rows.iter().filter_map(|raw| meeting_day(raw)) {
                *counts.entry(date).or_insert(0) += 1;
            }
            let today = Local::now().date_naive();
            Ok((0..days.unwrap_or(30))
                .rev()
                .filter_map(|i| today.checked_sub_days(Days::new(i.into())))
                .map(|day| TimelineDay {
                    date: day.format("%Y-%m-%d").to_string(),
                    count: counts.get(&day).copied().unwrap_or(0),
                })
                .collect())
        })
    }
}

use crate::{
    ActionItem, Error, Result, Store, all, one, placeholders, sql_json, timestamp,
    todos::replace_auto_todos, transaction, truthy,
};
use rusqlite::{Connection, Row, params, params_from_iter};
use serde::Serialize;
use serde_json::Value;

#[derive(Debug, Serialize)]
pub struct Meeting {
    pub id: i64,
    pub guild_id: Option<String>,
    pub channel_id: Option<String>,
    pub channel_name: Option<String>,
    pub started_at: Option<String>,
    pub ended_at: Option<String>,
    pub status: String,
    pub transcription_complete: Option<i64>,
}

impl Meeting {
    pub fn is_active(&self) -> bool {
        matches!(self.status.as_str(), "recording" | "processing")
    }

    pub(crate) fn row(r: &Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            id: r.get("id")?,
            guild_id: r.get("guild_id")?,
            channel_id: r.get("channel_id")?,
            channel_name: r.get("channel_name")?,
            started_at: r.get("started_at")?,
            ended_at: r.get("ended_at")?,
            status: r.get("status")?,
            transcription_complete: r.get("transcription_complete")?,
        })
    }
}

fn claim_meeting_retry(db: &Connection, meeting: &Meeting) -> Result<bool> {
    Ok(db.execute(
        "UPDATE meetings SET status = 'processing'
         WHERE id = ? AND status = ? AND transcription_complete IS ?",
        params![meeting.id, meeting.status, meeting.transcription_complete],
    )? == 1)
}

#[derive(Debug, Serialize)]
pub struct RecentMeeting {
    #[serde(flatten)]
    pub meeting: Meeting,
    pub utterance_count: i64,
}

#[derive(Debug, Serialize)]
pub struct Attendee {
    pub meeting_id: Option<i64>,
    pub user_id: Option<String>,
    pub display_name: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct Utterance {
    pub id: i64,
    pub meeting_id: Option<i64>,
    #[serde(flatten)]
    pub content: UtteranceContent,
}

#[derive(Debug, Default, Serialize)]
pub struct UtteranceContent {
    pub user_id: Option<String>,
    pub display_name: Option<String>,
    pub start_ms: Option<i64>,
    pub end_ms: Option<i64>,
    pub text: Option<String>,
}

impl Utterance {
    fn row(r: &Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            id: r.get("id")?,
            meeting_id: r.get("meeting_id")?,
            content: UtteranceContent {
                user_id: r.get("user_id")?,
                display_name: r.get("display_name")?,
                start_ms: r.get("start_ms")?,
                end_ms: r.get("end_ms")?,
                text: r.get("text")?,
            },
        })
    }
}

/// Maximum number of transcript lines returned per search.
pub const SEARCH_LIMIT: usize = 50;

/// Start and end markers in search hits returned with highlights.
pub const SEARCH_HIGHLIGHT_MARKERS: [char; 2] = ['\u{e000}', '\u{e001}'];

#[derive(Debug, Serialize)]
pub struct SearchHit {
    #[serde(flatten)]
    pub utterance: Utterance,
    pub meeting_started_at: Option<String>,
    pub meeting_channel: Option<String>,
    pub meeting_title: Value,
}

#[derive(Debug, Serialize)]
pub struct Summary {
    pub meeting_id: i64,
    pub model_used: Option<String>,
    pub created_at: Option<String>,
    pub notes: Value,
    pub talktime: Value,
    pub timings: Value,
}

pub(crate) fn list_attendees(db: &Connection, meeting_id: i64) -> Result<Vec<Attendee>> {
    all(
        db,
        "SELECT * FROM attendees WHERE meeting_id = ?",
        [meeting_id],
        |r| {
            Ok(Attendee {
                meeting_id: r.get("meeting_id")?,
                user_id: r.get("user_id")?,
                display_name: r.get("display_name")?,
            })
        },
    )
}

pub(crate) fn get_meeting(db: &Connection, id: i64) -> Result<Option<Meeting>> {
    one(
        db,
        "SELECT * FROM meetings WHERE id = ?",
        [id],
        Meeting::row,
    )
}

fn require_inactive_meeting(db: &Connection, id: i64) -> Result<()> {
    if get_meeting(db, id)?.is_some_and(|meeting| meeting.is_active()) {
        return Err(Error::MeetingBusy);
    }
    Ok(())
}

fn insert_summary(
    db: &Connection,
    meeting_id: i64,
    notes: &Value,
    talktime: &Value,
    model_used: Option<&str>,
    created_at: Option<&str>,
    timings: Option<&Value>,
) -> Result<()> {
    db.execute(
        "INSERT OR REPLACE INTO summaries (meeting_id, notes_json, talktime_json, model_used, timings_json, created_at)
         VALUES (?, ?, ?, ?, ?, ?)",
        params![meeting_id, notes.to_string(), talktime.to_string(), model_used,
            timings.filter(|value| truthy(value)).map(Value::to_string),
            created_at.map_or_else(timestamp, str::to_owned)],
    )?;
    Ok(())
}

impl Store {
    pub fn create_meeting(
        &self,
        guild_id: Option<&str>,
        channel_id: Option<&str>,
        channel_name: Option<&str>,
        started_at: Option<&str>,
    ) -> Result<i64> {
        self.with_connection(|db| {
            db.execute(
                "INSERT INTO meetings (guild_id, channel_id, channel_name, started_at, status)
                 VALUES (?, ?, ?, ?, 'recording')",
                params![guild_id, channel_id, channel_name, started_at],
            )?;
            Ok(db.last_insert_rowid())
        })
    }

    pub fn get_meeting(&self, id: i64) -> Result<Option<Meeting>> {
        self.with_connection(|db| get_meeting(db, id))
    }

    pub fn delete_meeting(&self, id: i64) -> Result<()> {
        self.with_connection(|db| transaction(db, |db| {
            require_inactive_meeting(db, id)?;
            for sql in [
                "DELETE FROM utterances WHERE meeting_id = ?",
                "DELETE FROM attendees WHERE meeting_id = ?",
                "DELETE FROM summaries WHERE meeting_id = ?",
                "DELETE FROM todo_assignees WHERE todo_id IN (SELECT id FROM todos WHERE meeting_id = ?)",
                "DELETE FROM todos WHERE meeting_id = ?",
                "DELETE FROM meetings WHERE id = ?",
            ] {
                db.execute(sql, [id])?;
            }
            Ok(())
        }))
    }

    pub fn merge_meetings(&self, target_id: i64, source_ids: &[i64]) -> Result<Vec<i64>> {
        self.merge_meetings_inner(target_id, source_ids, None)
    }

    /// Claim the target for regeneration in the same transaction that moves the transcript.
    pub fn merge_meetings_and_claim(
        &self,
        target: &Meeting,
        source_ids: &[i64],
    ) -> Result<Vec<i64>> {
        self.merge_meetings_inner(target.id, source_ids, Some(target))
    }

    fn merge_meetings_inner(
        &self,
        target_id: i64,
        source_ids: &[i64],
        claim: Option<&Meeting>,
    ) -> Result<Vec<i64>> {
        let sources: Vec<_> = source_ids
            .iter()
            .copied()
            .filter(|id| *id != 0 && *id != target_id)
            .collect();
        if sources.is_empty() {
            return Ok(sources);
        }
        let slots = placeholders(sources.len());
        self.with_connection(|db| transaction(db, |db| {
            for &id in std::iter::once(&target_id).chain(&sources) {
                if get_meeting(db, id)?.is_none() {
                    return Err(Error::NotFound("meeting not found"));
                }
                require_inactive_meeting(db, id)?;
            }
            if let Some(target) = claim
                && !claim_meeting_retry(db, target)?
            {
                return Err(Error::MeetingBusy);
            }
            let target_and_sources = || params_from_iter(std::iter::once(&target_id).chain(&sources));
            db.execute(&format!("UPDATE utterances SET meeting_id = ? WHERE meeting_id IN ({slots})"), target_and_sources())?;
            db.execute(&format!(
                "INSERT OR IGNORE INTO attendees (meeting_id, user_id, display_name)
                 SELECT ?, user_id, display_name FROM attendees WHERE meeting_id IN ({slots})"
            ), target_and_sources())?;
            for table in ["attendees", "summaries"] {
                db.execute(&format!("DELETE FROM {table} WHERE meeting_id IN ({slots})"), params_from_iter(&sources))?;
            }
            db.execute(
                &format!("UPDATE OR IGNORE todos SET meeting_id = ? WHERE touched = 1 AND meeting_id IN ({slots})"),
                target_and_sources(),
            )?;
            for sql in [
                format!("DELETE FROM todo_assignees WHERE todo_id IN (SELECT id FROM todos WHERE meeting_id IN ({slots}))"),
                format!("DELETE FROM todos WHERE meeting_id IN ({slots})"),
                format!("DELETE FROM meetings WHERE id IN ({slots})"),
            ] {
                db.execute(&sql, params_from_iter(&sources))?;
            }
            Ok(())
        }))?;
        Ok(sources)
    }

    pub fn set_meeting_status(&self, id: i64, status: &str, ended_at: Option<&str>) -> Result<()> {
        self.with_connection(|db| {
            db.execute(
                "UPDATE meetings SET status = ?, ended_at = COALESCE(ended_at, ?) WHERE id = ?",
                params![status, ended_at, id],
            )?;
            Ok(())
        })
    }

    /// Claim a retry only if the meeting still matches the eligible snapshot.
    pub fn claim_meeting_retry(&self, meeting: &Meeting) -> Result<bool> {
        if meeting.is_active() {
            return Ok(false);
        }
        self.with_connection(|db| claim_meeting_retry(db, meeting))
    }

    pub fn list_recent(&self, guild_id: &str, limit: Option<i64>) -> Result<Vec<RecentMeeting>> {
        self.with_connection(|db| all(db,
            "SELECT m.*, (SELECT COUNT(*) FROM utterances u WHERE u.meeting_id = m.id) AS utterance_count
             FROM meetings m WHERE m.guild_id = ? ORDER BY m.id DESC LIMIT ?",
            params![guild_id, limit.unwrap_or(10)],
            |r| Ok(RecentMeeting { meeting: Meeting::row(r)?, utterance_count: r.get("utterance_count")? }),
        ))
    }

    pub fn find_orphaned_meetings(&self) -> Result<Vec<Meeting>> {
        self.with_connection(|db| {
            all(
                db,
                "SELECT * FROM meetings WHERE status IN ('recording','processing') ORDER BY id",
                [],
                Meeting::row,
            )
        })
    }

    pub fn add_attendee(
        &self,
        meeting_id: i64,
        user_id: Option<&str>,
        display_name: Option<&str>,
    ) -> Result<()> {
        self.with_connection(|db| {
            db.execute("INSERT OR IGNORE INTO attendees (meeting_id, user_id, display_name) VALUES (?, ?, ?)",
                params![meeting_id, user_id, display_name])?;
            Ok(())
        })
    }

    pub fn list_attendees(&self, meeting_id: i64) -> Result<Vec<Attendee>> {
        self.with_connection(|db| list_attendees(db, meeting_id))
    }

    pub fn set_transcription_complete(
        &self,
        meeting_id: i64,
        complete: Option<bool>,
    ) -> Result<()> {
        self.with_connection(|db| {
            db.execute(
                "UPDATE meetings SET transcription_complete = ? WHERE id = ?",
                params![complete, meeting_id],
            )?;
            Ok(())
        })
    }

    pub fn replace_utterances(
        &self,
        meeting_id: i64,
        utterances: &[UtteranceContent],
        complete: bool,
    ) -> Result<()> {
        self.with_connection(|db| {
            let mut insert = db.prepare(
                "INSERT INTO utterances (meeting_id, user_id, display_name, start_ms, end_ms, text)
                 VALUES (?, ?, ?, ?, ?, ?)",
            )?;
            transaction(db, |db| {
                db.execute("DELETE FROM utterances WHERE meeting_id = ?", [meeting_id])?;
                for u in utterances {
                    insert.execute(params![
                        meeting_id,
                        u.user_id,
                        u.display_name,
                        u.start_ms,
                        u.end_ms,
                        u.text
                    ])?;
                }
                db.execute(
                    "UPDATE meetings SET transcription_complete = ? WHERE id = ?",
                    params![complete, meeting_id],
                )?;
                Ok(())
            })
        })
    }

    pub fn list_utterances(&self, meeting_id: i64) -> Result<Vec<Utterance>> {
        self.with_connection(|db| {
            all(
                db,
                "SELECT * FROM utterances WHERE meeting_id = ? ORDER BY start_ms",
                [meeting_id],
                Utterance::row,
            )
        })
    }

    pub fn search_utterances(&self, guild_id: &str, keyword: &str) -> Result<Vec<SearchHit>> {
        self.search_hits(guild_id, keyword, false)
    }

    /// Add match delimiters to the utterance text. The result is still plain text.
    pub fn search_utterances_with_highlights(
        &self,
        guild_id: &str,
        keyword: &str,
    ) -> Result<Vec<SearchHit>> {
        self.search_hits(guild_id, keyword, true)
    }

    fn search_hits(
        &self,
        guild_id: &str,
        keyword: &str,
        highlight: bool,
    ) -> Result<Vec<SearchHit>> {
        let safe = format!("\"{}\"", keyword.replace('"', "\"\""));
        let [start, end] = SEARCH_HIGHLIGHT_MARKERS.map(u32::from);
        let limit = SEARCH_LIMIT as i64;
        let highlighted_params = params![guild_id, safe, start, end, limit];
        let plain_params = params![guild_id, safe, limit];
        let (sql, bindings) = if highlight {
            // shortcut: omit highlights on marker collisions; use per-row delimiters if collisions become common.
            // Drive highlighting from the limited IDs; FTS needs MATCH again to locate the spans.
            (
                "WITH hits AS MATERIALIZED (
                    SELECT u.id, julianday(m.started_at) AS meeting_day
                    FROM utterances_fts f
                    JOIN utterances u ON u.id = f.rowid
                    JOIN meetings m ON m.id = u.meeting_id
                    WHERE m.guild_id = ?1 AND utterances_fts MATCH ?2
                    ORDER BY meeting_day DESC, u.meeting_id DESC, u.start_ms, u.id
                    LIMIT ?5
                )
                SELECT u.id, u.meeting_id, u.user_id, u.display_name, u.start_ms, u.end_ms,
                    CASE
                        WHEN instr(u.text, char(?3)) OR instr(u.text, char(?4))
                        THEN replace(replace(u.text, char(?3), ''), char(?4), '')
                        ELSE highlight(utterances_fts, 0, char(?3), char(?4))
                    END AS text,
                    m.started_at AS meeting_started_at, m.channel_name AS meeting_channel,
                    json_extract(s.notes_json, '$.title') AS meeting_title
                FROM hits
                CROSS JOIN utterances_fts f ON f.rowid = hits.id AND utterances_fts MATCH ?2
                JOIN utterances u ON u.id = hits.id
                JOIN meetings m ON m.id = u.meeting_id
                LEFT JOIN summaries s ON s.meeting_id = m.id
                ORDER BY hits.meeting_day DESC, u.meeting_id DESC, u.start_ms, u.id",
                highlighted_params,
            )
        } else {
            (
                "SELECT u.id, u.meeting_id, u.user_id, u.display_name, u.start_ms, u.end_ms, u.text,
                    m.started_at AS meeting_started_at, m.channel_name AS meeting_channel,
                    json_extract(s.notes_json, '$.title') AS meeting_title
                FROM utterances_fts f
                JOIN utterances u ON u.id = f.rowid
                JOIN meetings m ON m.id = u.meeting_id
                LEFT JOIN summaries s ON s.meeting_id = m.id
                WHERE m.guild_id = ?1 AND utterances_fts MATCH ?2
                ORDER BY u.meeting_id DESC
                LIMIT ?3",
                plain_params,
            )
        };
        self.with_connection(|db| {
            all(db, sql, bindings, |r| {
                Ok(SearchHit {
                    utterance: Utterance::row(r)?,
                    meeting_started_at: r.get("meeting_started_at")?,
                    meeting_channel: r.get("meeting_channel")?,
                    meeting_title: sql_json(r.get_ref("meeting_title")?),
                })
            })
        })
    }

    pub fn save_summary(
        &self,
        meeting_id: i64,
        notes: &Value,
        talktime: &Value,
        model_used: Option<&str>,
        created_at: Option<&str>,
        timings: Option<&Value>,
    ) -> Result<()> {
        // REPLACE deletes the old row first; the transaction restores it if the insert fails.
        self.with_connection(|db| {
            transaction(db, |db| {
                insert_summary(
                    db, meeting_id, notes, talktime, model_used, created_at, timings,
                )
            })
        })
    }

    pub fn save_summary_with_auto_todos(
        &self,
        meeting: &Meeting,
        notes: &Value,
        talktime: &Value,
        model_used: Option<&str>,
        timings: Option<&Value>,
        items: &[ActionItem],
    ) -> Result<()> {
        self.with_connection(|db| {
            transaction(db, |db| {
                insert_summary(db, meeting.id, notes, talktime, model_used, None, timings)?;
                replace_auto_todos(
                    db,
                    meeting.id,
                    meeting.guild_id.as_deref().unwrap_or_default(),
                    items,
                    meeting.started_at.as_deref(),
                )?;
                Ok(())
            })
        })
    }

    pub fn get_summary(&self, meeting_id: i64) -> Result<Option<Summary>> {
        self.with_connection(|db| {
            let raw = one(
                db,
                "SELECT * FROM summaries WHERE meeting_id = ?",
                [meeting_id],
                |r| {
                    Ok((
                        r.get("meeting_id")?,
                        r.get("model_used")?,
                        r.get("created_at")?,
                        r.get::<_, Option<String>>("notes_json")?,
                        r.get::<_, Option<String>>("talktime_json")?,
                        r.get::<_, Option<String>>("timings_json")?,
                    ))
                },
            )?;
            raw.map(
                |(meeting_id, model_used, created_at, notes, talktime, timings)| {
                    Ok(Summary {
                        meeting_id,
                        model_used,
                        created_at,
                        notes: serde_json::from_str(notes.as_deref().unwrap_or("null"))?,
                        talktime: serde_json::from_str(talktime.as_deref().unwrap_or("null"))?,
                        timings: timings
                            .and_then(|value| serde_json::from_str(&value).ok())
                            .unwrap_or(Value::Null),
                    })
                },
            )
            .transpose()
        })
    }
}

#[cfg(test)]
#[test]
fn highlighted_search_marks_the_fts_phrase_without_changing_plain_hits() {
    let store = Store::open(":memory:").unwrap();
    let id = store.create_meeting(Some("g"), None, None, None).unwrap();
    let text = "Check the Café-sensor and café sensor.";
    let with_markers = "Use the café sensor. \u{e000}Unrelated\u{e001}";
    store
        .replace_utterances(
            id,
            &[text, with_markers].map(|text| UtteranceContent {
                text: Some(text.into()),
                ..UtteranceContent::default()
            }),
            true,
        )
        .unwrap();
    let hits = store
        .search_utterances_with_highlights("g", "cafe sensor")
        .unwrap();
    assert_eq!(
        hits[0].utterance.content.text.as_deref(),
        Some("Check the \u{e000}Café-sensor\u{e001} and \u{e000}café sensor\u{e001}.")
    );
    assert_eq!(
        hits[1].utterance.content.text.as_deref(),
        Some("Use the café sensor. Unrelated")
    );
    let plain = store.search_utterances("g", "cafe sensor").unwrap();
    assert_eq!(plain[0].utterance.content.text.as_deref(), Some(text));
    assert_eq!(
        plain[1].utterance.content.text.as_deref(),
        Some(with_markers)
    );
}

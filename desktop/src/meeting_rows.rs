use std::{cmp::Reverse, collections::BTreeMap};

use chrono::{DateTime, Datelike, Local, NaiveDate, NaiveDateTime, TimeZone, Utc};
use gpui::SharedString;
use store::{RichMeeting, Store};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DayGroup {
    Today,
    Yesterday,
    ThisWeek,
    Earlier,
}

impl DayGroup {
    fn for_date(today: NaiveDate, date: Option<NaiveDate>) -> Self {
        match date.map(|date| (today - date).num_days()) {
            Some(..=0) => Self::Today,
            Some(1) => Self::Yesterday,
            Some(2..=6) => Self::ThisWeek,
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

pub struct Group {
    pub day: DayGroup,
    pub rows: Vec<usize>,
}

#[derive(Default, PartialEq, Eq)]
pub struct MeetingHistory {
    pub rows: Vec<MeetingRow>,
    pub channels: Vec<Channel>,
}

#[derive(PartialEq, Eq)]
pub struct Channel {
    pub id: SharedString,
    pub label: SharedString,
}

#[derive(PartialEq, Eq)]
pub struct MeetingRow {
    pub id: i64,
    pub channel_id: Option<SharedString>,
    pub channel: Option<SharedString>,
    pub title: SharedString,
    pub summary: Option<SharedString>,
    pub attendees: Vec<SharedString>,
    pub actions: SharedString,
    pub duration: SharedString,
    pub time: SharedString,
    pub status: Option<(&'static str, bool)>,
    pub day: DayGroup,
}

impl MeetingHistory {
    pub fn load(store: &Store, guild_id: Option<&str>) -> store::Result<Self> {
        let Some(guild_id) = guild_id else {
            return Ok(Self::default());
        };

        let now = Local::now();
        // The dashboard uses a negative SQLite LIMIT to read the whole guild history.
        let records = store.list_recent_rich(guild_id, Some(-1))?;
        let mut records: Vec<_> = records
            .into_iter()
            .map(|record| {
                let start = record.meeting.started_at.as_deref().and_then(parse_utc);
                (start, record)
            })
            .collect();
        records.sort_unstable_by_key(|(start, record)| Reverse((*start, record.meeting.id)));

        let rows: Vec<_> = records
            .into_iter()
            .map(|(start, record)| MeetingRow::from_record(record, start, now))
            .collect();

        let mut channels = BTreeMap::new();
        for row in &rows {
            if let Some(id) = &row.channel_id {
                channels.entry(id).or_insert_with(|| {
                    row.channel
                        .clone()
                        .unwrap_or_else(|| format!("#{id}").into())
                });
            }
        }
        let mut channels: Vec<_> = channels
            .into_iter()
            .map(|(id, label)| Channel {
                id: id.clone(),
                label,
            })
            .collect();
        channels.sort_unstable_by(|a, b| (&a.label, &a.id).cmp(&(&b.label, &b.id)));
        Ok(Self { rows, channels })
    }

    pub fn groups(&self, channel: Option<&str>) -> Vec<Group> {
        let mut groups: Vec<Group> = Vec::new();
        for (index, row) in self.rows.iter().enumerate() {
            if channel.is_some_and(|id| row.channel_id.as_deref() != Some(id)) {
                continue;
            }
            match groups.last_mut() {
                Some(group) if group.day == row.day => group.rows.push(index),
                _ => groups.push(Group {
                    day: row.day,
                    rows: vec![index],
                }),
            }
        }
        groups
    }
}

impl MeetingRow {
    fn from_record(
        record: RichMeeting,
        start: Option<DateTime<Utc>>,
        now: DateTime<Local>,
    ) -> Self {
        let meeting = record.meeting;
        let end = meeting.ended_at.as_deref().and_then(parse_utc);
        let local = start.map(|start| start.with_timezone(&Local));
        let today = now.date_naive();
        let status = match meeting.status.as_str() {
            "recording" => Some(("Recording", true)),
            "processing"
                if end
                    .or(start)
                    .is_some_and(|time| (now.to_utc() - time).num_hours() >= 1) =>
            {
                Some(("Stuck processing", true))
            }
            "processing" => Some(("Processing", false)),
            "transcription_failed" => Some(("Transcription failed", true)),
            "summary_failed" => Some(("Summary failed", true)),
            "done" if meeting.transcription_complete == Some(0) => {
                Some(("Transcription incomplete", true))
            }
            "empty" => Some(("No speech recorded", false)),
            _ => None,
        };
        let title = nonblank(record.title.as_str())
            .filter(|_| !record.failed)
            .map_or_else(
                || {
                    local.as_ref().map_or_else(
                        || "Untitled meeting".into(),
                        |time| {
                            format!("{}, {}", date_label(time, today), time.format("%-I:%M %p"))
                                .into()
                        },
                    )
                },
                |title| title.to_owned().into(),
            );
        let summary = nonblank(record.tldr.as_str())
            .filter(|_| !record.failed)
            .map(|summary| summary.to_owned().into());
        let attendees = record
            .attendee_names
            .into_iter()
            .flatten()
            .filter(|name| !name.trim().is_empty())
            .map(SharedString::from)
            .collect();
        Self {
            id: meeting.id,
            channel_id: meeting.channel_id.map(Into::into),
            channel: nonblank(meeting.channel_name.as_deref())
                .map(|name| format!("#{name}").into()),
            title,
            summary,
            attendees,
            actions: if record.failed {
                "—".into()
            } else {
                format!("{}/{}", record.open_action_count, record.action_count).into()
            },
            duration: start.zip(end).map_or_else(
                || "—".into(),
                |(start, end)| duration((end - start).num_milliseconds()).into(),
            ),
            time: local
                .as_ref()
                .map_or_else(|| "—".into(), |time| short_time(time, today).into()),
            status,
            day: DayGroup::for_date(today, local.map(|time| time.date_naive())),
        }
    }
}

fn nonblank(value: Option<&str>) -> Option<&str> {
    value.filter(|text| !text.trim().is_empty())
}

pub(crate) fn parse_utc(value: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(value)
        .map(|time| time.to_utc())
        .or_else(|_| {
            NaiveDateTime::parse_from_str(value, "%Y-%m-%d %H:%M:%S%.f").map(|time| time.and_utc())
        })
        .ok()
}

fn date_label<T: TimeZone>(time: &DateTime<T>, today: NaiveDate) -> String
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

fn short_time<T: TimeZone>(time: &DateTime<T>, today: NaiveDate) -> String
where
    T::Offset: std::fmt::Display,
{
    match DayGroup::for_date(today, Some(time.date_naive())) {
        DayGroup::Today | DayGroup::Yesterday => time.format("%-I:%M %p").to_string(),
        DayGroup::ThisWeek => time.format("%a %-I:%M %p").to_string(),
        DayGroup::Earlier => date_label(time, today),
    }
}

pub(crate) fn duration(ms: i64) -> String {
    let seconds = ms.max(0) / 1000;
    match (seconds / 3600, seconds % 3600 / 60) {
        (0, 0) => format!("{seconds}s"),
        (0, minutes) => format!("{minutes}m"),
        (hours, 0) => format!("{hours}h"),
        (hours, minutes) => format!("{hours}h {minutes}m"),
    }
}

#[cfg(test)]
mod tests;

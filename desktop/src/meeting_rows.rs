use std::{
    cmp::Reverse,
    collections::{BTreeMap, HashMap},
};

use chrono::{DateTime, Local, Utc};
use gpui::SharedString;
use store::{RichMeeting, Store};
use web_api::{
    LiveMeeting,
    ops::{
        DayGroup, MeetingStatus, date_label, duration, meeting_status, parse_utc, person_index,
        short_time, talk_share,
    },
};

use crate::theme;

pub struct Group {
    pub day: DayGroup,
    pub rows: Vec<usize>,
}

#[derive(Default, PartialEq)]
pub struct MeetingHistory {
    pub rows: Vec<MeetingRow>,
    pub channels: Vec<Channel>,
}

#[derive(PartialEq, Eq)]
pub struct Channel {
    pub id: SharedString,
    pub label: SharedString,
}

#[derive(PartialEq)]
pub struct MeetingRow {
    pub id: i64,
    pub channel_id: Option<SharedString>,
    pub channel: Option<SharedString>,
    pub title: SharedString,
    pub summary: Option<SharedString>,
    pub attendees: Vec<SharedString>,
    pub talk_share: Vec<(String, f64)>,
    pub actions: SharedString,
    pub duration: SharedString,
    pub time: SharedString,
    pub status: MeetingStatus,
    pub day: DayGroup,
}

impl MeetingHistory {
    pub fn load(
        store: &Store,
        guild_id: &str,
        live: &[LiveMeeting],
        is_reprocessing: impl Fn(i64) -> bool,
    ) -> store::Result<Self> {
        let now = Local::now();
        let live: HashMap<_, _> = live
            .iter()
            .filter(|meeting| meeting.guild_id == guild_id)
            .map(|meeting| (meeting.meeting_id, meeting.phase == "recording"))
            .collect();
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
            .map(|(start, record)| {
                let id = record.meeting.id;
                let live = live.get(&id).copied();
                let status = meeting_status(
                    &record.meeting,
                    now.to_utc(),
                    live,
                    live.is_none() && is_reprocessing(id),
                );
                MeetingRow::from_record(record, start, now, status)
            })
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
        status: MeetingStatus,
    ) -> Self {
        let local = start.map(|start| start.with_timezone(&Local));
        let today = now.date_naive();
        let title = meeting_title_at(&record, local, today);
        let meeting = record.meeting;
        let end = meeting.ended_at.as_deref().and_then(parse_utc);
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
            talk_share: talk_share(&record.talktime),
            actions: if record.failed || record.action_count == 0 {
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
            day: local.map_or(DayGroup::Earlier, |time| {
                DayGroup::for_date(time.date_naive(), today)
            }),
        }
    }
}

pub(crate) fn meeting_title(record: &RichMeeting, today: chrono::NaiveDate) -> SharedString {
    let local = record
        .meeting
        .started_at
        .as_deref()
        .and_then(parse_utc)
        .map(|start| start.with_timezone(&Local));
    meeting_title_at(record, local, today)
}

fn meeting_title_at(
    record: &RichMeeting,
    local: Option<DateTime<Local>>,
    today: chrono::NaiveDate,
) -> SharedString {
    nonblank(record.title.as_str())
        .filter(|_| !record.failed)
        .map_or_else(
            || {
                local.as_ref().map_or_else(
                    || "Untitled meeting".into(),
                    |time| {
                        format!("{}, {}", date_label(time, today), time.format("%-I:%M %p")).into()
                    },
                )
            },
            |title| title.to_owned().into(),
        )
}

fn nonblank(value: Option<&str>) -> Option<&str> {
    value.filter(|text| !text.trim().is_empty())
}

pub(crate) fn person_color(name: &str) -> u32 {
    theme::active().pencil[person_index(name)]
}

#[cfg(test)]
mod tests;

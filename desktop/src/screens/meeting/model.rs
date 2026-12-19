use std::collections::HashSet;

use chrono::Local;
use gpui::SharedString;
use serde_json::Value;
use store::{Meeting, RichMeeting, Todo, Utterance};
use web_api::{
    AppState,
    ops::{self, MeetingDetail, MeetingRetry},
};

use crate::meeting_rows::{duration, parse_utc};

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum Status {
    Recording,
    Processing,
    SummaryFailed,
    TranscriptionFailed,
    Incomplete,
    Empty,
    Finished,
}

impl Status {
    fn read(state: &AppState, meeting: &Meeting) -> Self {
        if ops::is_reprocessing(state, meeting.id) {
            return Self::Processing;
        }
        match meeting.status.as_str() {
            "recording" => Self::Recording,
            "processing" => Self::Processing,
            "summary_failed" => Self::SummaryFailed,
            "transcription_failed" => Self::TranscriptionFailed,
            "empty" => Self::Empty,
            "done" if meeting.transcription_complete == Some(0) => Self::Incomplete,
            _ => Self::Finished,
        }
    }

    pub(super) fn pending(self) -> bool {
        matches!(self, Self::Recording | Self::Processing)
    }
}

pub(super) struct Detail {
    pub title: SharedString,
    pub channel: SharedString,
    pub date: SharedString,
    pub length: Option<SharedString>,
    pub attendees: Vec<SharedString>,
    pub status: Status,
    pub retry: MeetingRetry,
    pub retry_failure: Option<&'static str>,
    pub notes: Notes,
    pub timeline: Timeline,
    pub lines: Vec<Line>,
    pub todos: Vec<Todo>,
    pub links: Links,
}

impl Detail {
    pub(super) async fn load(
        state: AppState,
        id: i64,
        previous: Option<Status>,
    ) -> anyhow::Result<Option<Self>> {
        let detail = ops::meeting_detail(&state, id).await.map_err(message)?;
        let status = Status::read(&state, &detail.meeting);
        if previous == Some(status) {
            return Ok(None);
        }
        let guild = detail.meeting.guild_id.clone();
        let history = match &guild {
            Some(guild) => ops::recent_meetings(&state, guild.clone(), None)
                .await
                .map_err(message)?,
            None => Vec::new(),
        };
        let failure = ops::retry_failure(&state, id);
        tokio::task::spawn_blocking(move || {
            let todos = match guild.filter(|_| !status.pending()) {
                Some(guild) => {
                    ops::meeting_action_items(&state.store, &guild, id).map_err(message)?
                }
                None => Vec::new(),
            };
            Ok(Some(Self::from_detail(
                detail, status, failure, history, todos,
            )))
        })
        .await?
    }

    fn from_detail(
        detail: MeetingDetail,
        status: Status,
        retry_failure: Option<&'static str>,
        history: Vec<RichMeeting>,
        todos: Vec<Todo>,
    ) -> Self {
        let meeting = &detail.meeting;
        let started = meeting.started_at.as_deref().and_then(parse_utc);
        let ended = meeting.ended_at.as_deref().and_then(parse_utc);
        let span = started
            .zip(ended)
            .map(|(start, end)| (end - start).num_milliseconds());
        let summary = detail.summary.as_ref();
        let date = date_label(meeting);
        let title = title(
            summary.and_then(|summary| summary.notes["title"].as_str()),
            &date,
        );
        let links = Links::new(meeting, history);
        let (notes, timeline, lines) = if status.pending() {
            (Notes::default(), Timeline::default(), Vec::new())
        } else {
            let notes = summary.map_or_else(Notes::default, |summary| {
                Notes::new(&summary.notes, &detail.utterances)
            });
            let timeline = Timeline::new(
                &detail.utterances,
                span.unwrap_or_default(),
                summary.map(|summary| &summary.talktime),
            );
            (notes, timeline, transcript(detail.utterances))
        };
        Self {
            title,
            channel: meeting
                .channel_name
                .as_deref()
                .filter(|name| !name.is_empty())
                .map_or_else(
                    || "Unknown channel".into(),
                    |name| format!("#{name}").into(),
                ),
            date,
            length: span.map(|ms| duration(ms).into()),
            status,
            retry: detail.retry,
            retry_failure,
            notes,
            timeline,
            lines,
            todos,
            links,
            attendees: detail
                .attendees
                .into_iter()
                .map(|person| {
                    person
                        .display_name
                        .filter(|name| !name.trim().is_empty())
                        .map_or_else(|| "Unknown attendee".into(), Into::into)
                })
                .collect(),
        }
    }
}

pub(super) fn message(error: ops::Error) -> anyhow::Error {
    anyhow::anyhow!(error.message().to_owned())
}

fn date_label(meeting: &Meeting) -> SharedString {
    meeting
        .started_at
        .as_deref()
        .and_then(parse_utc)
        .map_or_else(
            || "Unknown date".into(),
            |date| {
                date.with_timezone(&Local)
                    .format("%b %-d, %Y at %-I:%M %p")
                    .to_string()
                    .into()
            },
        )
}

fn title(name: Option<&str>, date: &SharedString) -> SharedString {
    name.filter(|title| !title.trim().is_empty())
        .map_or_else(|| date.clone(), |title| title.to_owned().into())
}

#[derive(Clone)]
pub(super) struct Link {
    pub id: i64,
    pub title: SharedString,
    pub date: SharedString,
}

pub(super) struct Links {
    pub newer: Option<Link>,
    pub older: Option<Link>,
    pub sources: Vec<Link>,
}

impl Links {
    fn new(meeting: &Meeting, mut history: Vec<RichMeeting>) -> Self {
        history.sort_by_cached_key(|row| {
            (
                row.meeting.started_at.as_deref().and_then(parse_utc),
                row.meeting.id,
            )
        });
        let index = history.iter().position(|row| row.meeting.id == meeting.id);
        let mut links = Self {
            newer: None,
            older: None,
            sources: Vec::new(),
        };
        for (position, row) in history.into_iter().enumerate().rev() {
            let id = row.meeting.id;
            if id == meeting.id {
                continue;
            }
            let date = date_label(&row.meeting);
            let title = title(row.title.as_str(), &date);
            let link = Link { id, title, date };
            if let Some(index) = index {
                if position == index + 1 {
                    links.newer = Some(link.clone());
                } else if position + 1 == index {
                    links.older = Some(link.clone());
                }
            }
            if !row.meeting.is_active() {
                links.sources.push(link);
            }
        }
        links
    }
}

fn values(value: &Value) -> impl Iterator<Item = &Value> {
    value.as_array().into_iter().flatten()
}

#[derive(Default)]
pub(super) struct Notes {
    pub summary: SharedString,
    pub topics: Vec<Topic>,
    pub decisions: Vec<SharedString>,
    pub questions: Vec<SharedString>,
}

pub(super) struct Topic {
    pub title: SharedString,
    pub points: Vec<Point>,
}

pub(super) struct Point {
    pub text: SharedString,
    pub jump: Option<(usize, bool)>,
}

impl Notes {
    fn new(notes: &Value, utterances: &[Utterance]) -> Self {
        let strings = |key: &'static str| {
            values(&notes[key])
                .filter_map(Value::as_str)
                .map(|text| text.to_owned().into())
                .collect()
        };
        let mut indexed_words = None;
        let topics = values(&notes["topics"])
            .filter_map(|topic| {
                Some(Topic {
                    title: topic["title"].as_str()?.to_owned().into(),
                    points: values(&topic["points"])
                        .filter_map(Value::as_str)
                        .map(|text| {
                            let (text, jump) = point(text, utterances, &mut indexed_words);
                            Point {
                                text: text.to_owned().into(),
                                jump,
                            }
                        })
                        .collect(),
                })
            })
            .collect();
        Self {
            summary: notes["tldr"].as_str().unwrap_or_default().to_owned().into(),
            topics,
            decisions: strings("decisions"),
            questions: strings("openQuestions"),
        }
    }

    pub(super) fn is_empty(&self) -> bool {
        self.summary.is_empty()
            && self.topics.is_empty()
            && self.decisions.is_empty()
            && self.questions.is_empty()
    }
}

fn point<'a>(
    text: &'a str,
    utterances: &[Utterance],
    indexed_words: &mut Option<Vec<(usize, HashSet<String>)>>,
) -> (&'a str, Option<(usize, bool)>) {
    if let Some((body, ms)) = topic_timestamp(text) {
        let nearest = utterances
            .iter()
            .enumerate()
            .filter_map(|(index, line)| Some((line.content.start_ms?.abs_diff(ms), index)))
            .min();
        if let Some((0..=5_000, index)) = nearest {
            return (body, Some((index, false)));
        }
    }
    // Older notes lack timestamps. Label only a unique match of two or more words as related.
    let terms = words(text);
    let mut score = 1;
    let mut closest = None;
    let indexed_words = indexed_words.get_or_insert_with(|| {
        utterances
            .iter()
            .enumerate()
            .filter_map(|(index, line)| {
                line.content.start_ms?;
                Some((index, words(line.content.text.as_deref()?)))
            })
            .collect()
    });
    for (index, line_terms) in indexed_words {
        let matches = terms.intersection(line_terms).count();
        if matches > score {
            score = matches;
            closest = Some((*index, true));
        } else if matches == score {
            closest = None;
        }
    }
    (text, closest)
}

fn words(text: &str) -> HashSet<String> {
    text.split(|ch: char| !ch.is_alphanumeric())
        .filter(|word| word.chars().take(4).count() == 4)
        .map(str::to_lowercase)
        .collect()
}

pub(super) fn topic_timestamp(text: &str) -> Option<(&str, i64)> {
    let (body, time) = text.trim_end().strip_suffix(']')?.rsplit_once('[')?;
    let (minutes, seconds) = time.rsplit_once(':')?;
    let seconds = seconds.parse::<u32>().ok()?;
    if seconds >= 60 {
        return None;
    }
    let minutes = match minutes.split_once(':') {
        Some((hours, minutes)) => hours
            .parse::<u32>()
            .ok()?
            .checked_mul(60)?
            .checked_add(minutes.parse().ok()?)?,
        None => minutes.parse().ok()?,
    };
    Some((
        body.trim_end(),
        (i64::from(minutes) * 60 + i64::from(seconds)) * 1_000,
    ))
}

#[derive(Default)]
pub(super) struct Timeline {
    pub span: i64,
    pub lanes: Vec<Lane>,
}

pub(super) struct Lane {
    pub name: SharedString,
    pub time: i64,
    pub share: u32,
    pub blocks: Vec<(i64, i64)>,
}

impl Timeline {
    fn new(lines: &[Utterance], duration: i64, talktime: Option<&Value>) -> Self {
        let span = lines
            .iter()
            .filter_map(|line| line.content.end_ms.or(line.content.start_ms))
            .max()
            .unwrap_or(0)
            .max(duration);
        if span <= 0 || lines.iter().all(|line| line.content.start_ms.is_none()) {
            return Self::default();
        }
        let mut lanes: Vec<_> = talktime
            .into_iter()
            .flat_map(values)
            .filter_map(|entry| {
                Some(Lane {
                    name: entry["displayName"].as_str()?.to_owned().into(),
                    time: entry["ms"].as_i64()?.max(0),
                    share: entry["pct"].as_f64()?.clamp(0., 100.).round() as u32,
                    blocks: Vec::new(),
                })
            })
            .collect();
        let summarized = lanes.len();
        let gap = (span / 300).max(1_000);
        let mut total = 0;
        for line in lines {
            let Some(start) = line.content.start_ms else {
                continue;
            };
            let start = start.clamp(0, span);
            let end = line.content.end_ms.unwrap_or(start).clamp(start, span);
            total += end - start;
            let name = speaker_name(line);
            let index = lanes
                .iter()
                .position(|lane| lane.name.as_ref() == name)
                .unwrap_or_else(|| {
                    lanes.push(Lane {
                        name: name.to_owned().into(),
                        time: 0,
                        share: 0,
                        blocks: Vec::new(),
                    });
                    lanes.len() - 1
                });
            let lane = &mut lanes[index];
            if index >= summarized {
                lane.time += end - start;
            }
            if let Some(last) = lane.blocks.last_mut().filter(|last| start - last.1 <= gap) {
                last.1 = last.1.max(end);
            } else {
                lane.blocks.push((start, end));
            }
        }
        if total > 0 {
            for lane in &mut lanes[summarized..] {
                lane.share = (lane.time as f64 * 100. / total as f64).round() as u32;
            }
        }
        Self { span, lanes }
    }
}

pub(super) fn bar_extent(start: i64, end: i64, span: i64) -> (f32, f32) {
    let start = start.clamp(0, span);
    let end = end.clamp(start, span);
    (
        start as f32 / span as f32,
        (end - start) as f32 / span as f32,
    )
}

pub(super) struct Line {
    pub speaker: SharedString,
    pub text: SharedString,
    pub time: Option<i64>,
    pub starts_turn: bool,
}

fn speaker_name(line: &Utterance) -> &str {
    line.content
        .display_name
        .as_deref()
        .filter(|name| !name.trim().is_empty())
        .unwrap_or("Unknown speaker")
}

pub(super) fn starts_turn(lines: &[Utterance], position: usize) -> bool {
    let Some(previous) = position.checked_sub(1).map(|index| &lines[index]) else {
        return true;
    };
    let line = &lines[position];
    match (&previous.content.user_id, &line.content.user_id) {
        (Some(previous), Some(current)) => previous != current,
        _ => speaker_name(previous) != speaker_name(line),
    }
}

fn transcript(lines: Vec<Utterance>) -> Vec<Line> {
    let starts: Vec<_> = (0..lines.len())
        .map(|index| starts_turn(&lines, index))
        .collect();
    let mut speaker = SharedString::default();
    lines
        .into_iter()
        .zip(starts)
        .map(|(line, starts_turn)| {
            if starts_turn {
                speaker = speaker_name(&line).to_owned().into();
            }
            Line {
                speaker: speaker.clone(),
                text: line.content.text.unwrap_or_default().into(),
                time: line.content.start_ms,
                starts_turn,
            }
        })
        .collect()
}

pub(super) fn timecode(ms: i64) -> String {
    let seconds = ms.max(0) / 1_000;
    let (hours, minutes, seconds) = (seconds / 3_600, seconds % 3_600 / 60, seconds % 60);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes:02}:{seconds:02}")
    }
}

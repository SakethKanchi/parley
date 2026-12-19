use askama::Template;
use axum::{
    Router,
    extract::{Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::get,
};
use setup::javascript::js_trim;
use store::{SEARCH_HIGHLIGHT_MARKERS, SEARCH_LIMIT, SearchHit, Utterance};

use crate::{AppState, Result, meetings::search_transcripts};

use super::{
    Clock, Shell,
    format::{meeting_title, named_meeting_title},
    offset, render,
};

pub(super) fn routes() -> Router<AppState> {
    Router::new().route("/search", get(search))
}

#[derive(serde::Deserialize)]
struct SearchQuery {
    #[serde(default)]
    q: String,
}

#[derive(Template)]
#[template(path = "search.html")]
struct SearchPage {
    shell: Shell,
    query: String,
    groups: Vec<MeetingMatches>,
    count: usize,
    capped: bool,
    error: Option<&'static str>,
    invalid: bool,
}

struct MeetingMatches {
    id: i64,
    title: String,
    channel: Option<String>,
    date: String,
    lines: Vec<SearchLine>,
}

impl MeetingMatches {
    fn new(group: SearchGroup, clock: &Clock) -> Self {
        let started = group.started_at.as_deref().unwrap_or_default();
        let (title, date) = match group.title {
            Some(title) => (title, clock.date(started)),
            None => (
                meeting_title(None, started, clock).into_owned(),
                String::new(),
            ),
        };
        Self {
            id: group.id,
            title,
            channel: group.channel,
            date,
            lines: group
                .lines
                .into_iter()
                .map(|line| SearchLine {
                    id: line.id,
                    speaker: line
                        .content
                        .display_name
                        .unwrap_or_else(|| "Unknown speaker".into()),
                    timestamp: line.content.start_ms.map(offset),
                    text: line.content.text.unwrap_or_default(),
                })
                .collect(),
        }
    }
}

struct SearchLine {
    id: i64,
    speaker: String,
    timestamp: Option<String>,
    text: String,
}

impl SearchLine {
    fn parts(&self) -> impl Iterator<Item = (bool, &str)> {
        self.text
            .split(SEARCH_HIGHLIGHT_MARKERS)
            .enumerate()
            .map(|(index, text)| (index % 2 == 1, text))
    }
}

async fn search(
    shell: Shell,
    State(state): State<AppState>,
    Query(query): Query<SearchQuery>,
) -> Result<Response> {
    let query = js_trim(&query.q).to_owned();
    let mut page = SearchPage {
        shell,
        query,
        groups: Vec::new(),
        count: 0,
        capped: false,
        error: None,
        invalid: false,
    };
    let mut status = StatusCode::OK;
    if let Some(guild) = page.shell.guild()
        && !page.query.is_empty()
    {
        page.invalid = !valid_search_query(&page.query);
        if page.invalid {
            page.error = Some("Enter a word or number to search this server’s transcripts.");
        } else {
            match search_transcripts(&state, guild.id.clone(), page.query.clone(), true).await {
                Ok(hits) => {
                    page.count = hits.len();
                    page.capped = page.count >= SEARCH_LIMIT;
                    page.groups = group_search_hits(hits)
                        .into_iter()
                        .map(|group| MeetingMatches::new(group, &page.shell.clock))
                        .collect();
                }
                Err(error) => {
                    status = error.status;
                    page.error = Some("Search is unavailable. Try again.");
                }
            }
        }
    }

    Ok((status, render(page)?).into_response())
}

/// Whether a trimmed query can be sent to transcript search.
pub fn valid_search_query(query: &str) -> bool {
    // Store searches a quoted phrase; FTS handles Unicode tokenization.
    !query.contains('\0')
        && query
            .chars()
            .any(|c| !c.is_ascii() || c.is_ascii_alphanumeric())
}

pub struct SearchGroup {
    pub id: i64,
    pub title: Option<String>,
    pub channel: Option<String>,
    pub started_at: Option<String>,
    pub lines: Vec<Utterance>,
}

/// Group the consecutive hits for each meeting in FTS order.
pub fn group_search_hits(hits: Vec<SearchHit>) -> Vec<SearchGroup> {
    let mut groups: Vec<SearchGroup> = Vec::new();
    for hit in hits {
        let Some(id) = hit.utterance.meeting_id else {
            continue;
        };
        if groups.last().is_none_or(|group| group.id != id) {
            let title = match hit.meeting_title {
                serde_json::Value::String(title) if named_meeting_title(Some(&title)).is_some() => {
                    Some(title)
                }
                _ => None,
            };
            groups.push(SearchGroup {
                id,
                title,
                channel: hit.meeting_channel,
                started_at: hit.meeting_started_at,
                lines: Vec::new(),
            });
        }
        groups.last_mut().unwrap().lines.push(hit.utterance);
    }
    groups
}

use askama::Template;
use axum::{
    Router,
    extract::{Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::get,
};
use setup::javascript::js_trim;
use store::{SEARCH_HIGHLIGHT_MARKERS, SEARCH_LIMIT, SearchHit};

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
        // Store searches a quoted phrase, so punctuation cannot become an FTS operator.
        // Leave Unicode tokenization to FTS. ASCII punctuation alone supplies no tokens.
        page.invalid = page.query.contains('\0')
            || !page
                .query
                .chars()
                .any(|c| !c.is_ascii() || c.is_ascii_alphanumeric());
        if page.invalid {
            page.error = Some("Enter a word or number to search this server’s transcripts.");
        } else {
            match search_transcripts(&state, guild.id.clone(), page.query.clone(), true).await {
                Ok(hits) => {
                    page.count = hits.len();
                    page.capped = page.count >= SEARCH_LIMIT;
                    page.groups = group_hits(hits, &page.shell.clock);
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

fn group_hits(hits: Vec<SearchHit>, clock: &Clock) -> Vec<MeetingMatches> {
    let mut groups: Vec<MeetingMatches> = Vec::new();
    for hit in hits {
        let Some(id) = hit.utterance.meeting_id else {
            continue;
        };
        // FTS returns the lines of each meeting together.
        if groups.last().is_none_or(|group| group.id != id) {
            let started = hit.meeting_started_at.as_deref().unwrap_or_default();
            let (title, date) = match hit.meeting_title {
                serde_json::Value::String(title) if named_meeting_title(Some(&title)).is_some() => {
                    (title, clock.date(started))
                }
                _ => (
                    meeting_title(None, started, clock).into_owned(),
                    String::new(),
                ),
            };
            groups.push(MeetingMatches {
                id,
                title,
                channel: hit.meeting_channel,
                date,
                lines: Vec::new(),
            });
        }
        let content = hit.utterance.content;
        groups.last_mut().unwrap().lines.push(SearchLine {
            id: hit.utterance.id,
            speaker: content
                .display_name
                .unwrap_or_else(|| "Unknown speaker".into()),
            timestamp: content.start_ms.map(offset),
            text: content.text.unwrap_or_default(),
        });
    }
    groups
}

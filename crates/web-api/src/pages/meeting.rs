//! Meeting reader and transcript, backed by the same operations as the JSON API.

use std::{
    borrow::Cow,
    collections::{BTreeSet, HashSet},
};

use askama::Template;
use axum::{
    Form, Router,
    extract::{
        FromRequestParts, Path, Query, State,
        rejection::{FormRejection, QueryRejection},
    },
    http::{HeaderMap, HeaderValue, StatusCode, header, request::Parts},
    response::{IntoResponse, Redirect, Response},
    routing::{get, post},
};
use serde::Deserialize;
use serde_json::Value;
use store::{Meeting, Todo, Utterance};

use super::{
    Clock, Shell, duration,
    format::{meeting_title, named_meeting_title, parse_utc},
    is_htmx, local_path,
    meetings::{MeetingStatus, current_meeting_status},
    render,
};
use crate::{
    AppState, Error, Result,
    meetings::{self, MeetingDetail, meeting_id},
};

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/meetings/{id}", get(notes))
        .route("/meetings/{id}/transcript", get(transcript))
        .route("/meetings/{id}/ask", post(ask))
        .route("/meetings/{id}/retry", post(retry))
        .route("/meetings/{id}/merge", post(merge))
        .route("/meetings/{id}/delete", post(delete))
        .route("/meetings/{id}/export", get(export))
}

#[derive(Default, Deserialize)]
struct View {
    #[serde(default)]
    q: String,
    #[serde(default)]
    speaker: String,
    #[serde(default)]
    manage: Manage,
    #[serde(default)]
    poll: bool,
    #[serde(default)]
    merged: bool,
    #[serde(skip)]
    transcript: bool,
}

#[derive(Clone, Copy, Default, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Manage {
    Merge,
    Delete,
    #[default]
    #[serde(other)]
    None,
}

fn manages_panel(headers: &HeaderMap) -> bool {
    is_htmx(headers)
        && headers
            .get("hx-target")
            .is_some_and(|target| target == "div#meeting-tools")
}

impl View {
    fn tab(&self) -> &'static str {
        if self.transcript {
            "transcript"
        } else {
            "notes"
        }
    }

    fn path(&self, id: &i64) -> String {
        if self.transcript {
            format!("/meetings/{id}/transcript")
        } else {
            format!("/meetings/{id}")
        }
    }
}

async fn notes(
    State(state): State<AppState>,
    shell: Shell,
    Path(id): Path<String>,
    view: std::result::Result<Query<View>, QueryRejection>,
    headers: HeaderMap,
) -> Result<Response> {
    let Query(view) = match view {
        Ok(query) => query,
        Err(error) => return page_error(shell, query_error(error), &headers),
    };
    display(
        &state,
        shell,
        meeting_id(&id),
        view,
        Feedback::default(),
        &headers,
    )
    .await
}

async fn transcript(
    State(state): State<AppState>,
    shell: Shell,
    Path(id): Path<String>,
    view: std::result::Result<Query<View>, QueryRejection>,
    headers: HeaderMap,
) -> Result<Response> {
    let Query(mut view) = match view {
        Ok(query) => query,
        Err(error) => return transcript_error(shell, query_error(error), &headers),
    };
    view.transcript = true;
    if is_htmx(&headers) && !view.poll && !manages_panel(&headers) {
        let loaded = async {
            let id = meeting_id(&id)?;
            let (meeting, lines) = state
                .db(move |db| {
                    let meeting = db
                        .get_meeting(id)?
                        .ok_or_else(|| Error::missing("meeting not found"))?;
                    Ok((meeting, db.list_utterances(id)?))
                })
                .await?;
            let pending = lines.is_empty()
                && current_meeting_status(&state, &meeting, shell.clock.now).pending();
            render(Transcript::new(id, &view, &lines, pending))
        }
        .await;
        let mut response = match loaded {
            Ok(response) => response,
            Err(error) => transcript_error(shell, error, &headers)?,
        };
        response.headers_mut().append(
            header::VARY,
            HeaderValue::from_static("HX-Request, HX-Target"),
        );
        return Ok(response);
    }
    let mut response = display(
        &state,
        shell,
        meeting_id(&id),
        view,
        Feedback::default(),
        &headers,
    )
    .await?;
    response.headers_mut().append(
        header::VARY,
        HeaderValue::from_static("HX-Request, HX-Target"),
    );
    Ok(response)
}

fn query_error(error: QueryRejection) -> Error {
    Error::new(error.status(), "Could not read the meeting filters.")
}

fn transcript_error(shell: Shell, error: Error, headers: &HeaderMap) -> Result<Response> {
    let mut response = page_error(shell, error, headers)?;
    if is_htmx(headers) {
        response.headers_mut().insert(
            "hx-retarget",
            HeaderValue::from_static("#transcript-feedback"),
        );
        response
            .headers_mut()
            .insert("hx-reswap", HeaderValue::from_static("innerHTML"));
        response
            .headers_mut()
            .insert("hx-replace-url", HeaderValue::from_static("false"));
    }
    Ok(response)
}

struct Neighbor {
    id: i64,
    started: String,
    title: Option<String>,
}

#[derive(Default)]
struct Related {
    older: Option<Neighbor>,
    newer: Option<Neighbor>,
    sources: Vec<Neighbor>,
    todos: Vec<Todo>,
}

impl Related {
    fn done_count(&self) -> usize {
        self.todos.iter().filter(|todo| todo.done != 0).count()
    }
}

async fn related(state: &AppState, meeting: &Meeting, pick: bool) -> Result<Related> {
    let Some(guild) = meeting.guild_id.clone() else {
        return Ok(Related::default());
    };
    let id = meeting.id;
    let started = meeting.started_at.clone();
    state.db(move |db| {
        let mut related = db.with_connection(|conn| {
            let mut stmt = conn.prepare(
                "WITH same_server AS (
                    SELECT id, COALESCE(julianday(started_at), 0) AS time FROM meetings WHERE guild_id = ?1
                 ), neighbors AS (
                    SELECT (SELECT id FROM same_server WHERE (time, id) < (COALESCE(julianday(?4), 0), ?2)
                            ORDER BY time DESC, id DESC LIMIT 1) AS older,
                           (SELECT id FROM same_server WHERE (time, id) > (COALESCE(julianday(?4), 0), ?2)
                            ORDER BY time, id LIMIT 1) AS newer
                 )
                 SELECT m.id, COALESCE(m.started_at, ''),
                        CASE WHEN json_type(s.notes_json, '$.title') = 'text' THEN json_extract(s.notes_json, '$.title') END,
                        COALESCE(m.id = neighbors.older, 0)
                 FROM meetings m LEFT JOIN summaries s ON s.meeting_id = m.id CROSS JOIN neighbors
                 WHERE m.guild_id = ?1 AND (
                    (NOT ?3 AND m.id IN (neighbors.older, neighbors.newer))
                    OR (?3 AND m.id != ?2 AND m.status NOT IN ('recording', 'processing'))
                 )
                 ORDER BY julianday(m.started_at) DESC, m.id DESC",
            )?;
            let rows = stmt.query_map((&guild, id, pick, started.as_deref()), |row| Ok((
                Neighbor { id: row.get(0)?, started: row.get(1)?, title: row.get::<_, Option<String>>(2)?.filter(|title| named_meeting_title(Some(title)).is_some()) },
                row.get::<_, bool>(3)?,
            )))?;
            let mut related = Related::default();
            for row in rows {
                let (meeting, older) = row?;
                if pick { related.sources.push(meeting); }
                else if older { related.older = Some(meeting); }
                else { related.newer = Some(meeting); }
            }
            Ok(related)
        })?;
        related.todos = meetings::meeting_action_items(db, &guild, id)?;
        Ok(related)
    }).await
}

#[derive(Default)]
struct Feedback {
    ask: AskAnswer,
    error: Option<Error>,
}

#[derive(Template)]
#[template(path = "meeting.html")]
struct MeetingPage<'a> {
    shell: Shell,
    detail: &'a MeetingDetail,
    view: View,
    related: Related,
    title: Cow<'a, str>,
    channel: &'a str,
    date: String,
    length: String,
    status: MeetingStatus,
    pending: bool,
    can_manage: bool,
    focus_manage: bool,
    focus_cancel: Manage,
    retry_label: &'static str,
    retry_failure: Option<&'static str>,
    document: Document<'a>,
    transcript: Option<Transcript<'a>>,
    feedback: Feedback,
}

impl MeetingPage<'_> {
    /// Attendees the talk-time strip does not name because they never spoke.
    fn silent_attendees(&self) -> Vec<&str> {
        let lanes = &self.document.stems.lanes;
        self.detail
            .attendees
            .iter()
            .filter_map(|person| person.display_name.as_deref())
            .filter(|name| lanes.iter().all(|lane| lane.name != *name))
            .collect()
    }
}

async fn display(
    state: &AppState,
    mut shell: Shell,
    id: Result<i64>,
    mut view: View,
    mut feedback: Feedback,
    headers: &HeaderMap,
) -> Result<Response> {
    let id = match id {
        Ok(id) => id,
        Err(error) => return page_error(shell, error, headers),
    };
    if is_htmx(headers)
        && let Some(error) = feedback.error.take()
    {
        return inline_error(error);
    }
    if view.poll && is_htmx(headers) {
        let response = match state.db(move |db| Ok(db.get_meeting(id)?)).await {
            Ok(Some(meeting))
                if current_meeting_status(state, &meeting, shell.clock.now).active =>
            {
                StatusCode::NO_CONTENT.into_response()
            }
            Ok(Some(_)) => ([("HX-Refresh", "true")], "").into_response(),
            missing => {
                let error = missing
                    .err()
                    .unwrap_or_else(|| Error::missing("Meeting not found"));
                let mut response = inline_error(error)?;
                response
                    .headers_mut()
                    .insert("hx-retarget", HeaderValue::from_static("#meeting-feedback"));
                response
                    .headers_mut()
                    .insert("hx-reswap", HeaderValue::from_static("innerHTML"));
                response
            }
        };
        return Ok(([(header::CACHE_CONTROL, "no-store")], response).into_response());
    }
    let detail = match meetings::meeting_detail(state, id).await {
        Ok(detail) => detail,
        Err(error) => return page_error(shell, error, headers),
    };
    let meeting = &detail.meeting;
    let status = current_meeting_status(state, meeting, shell.clock.now);
    let pending = status.pending();
    let can_manage = shell.user.is_admin && !status.active && !meeting.is_active();
    let focus_manage = manages_panel(headers);
    let focus_cancel = if focus_manage && view.manage == Manage::None {
        match headers
            .get("hx-source")
            .and_then(|value| value.to_str().ok())
        {
            Some("a#cancel-merge") => Manage::Merge,
            Some("a#cancel-delete") => Manage::Delete,
            _ => Manage::None,
        }
    } else {
        Manage::None
    };
    if let Some(guild) = meeting.guild_id.as_deref() {
        shell.select_guild(guild, state);
    }
    if !can_manage {
        view.manage = Manage::None;
    }
    // Switching servers leaves the reader and opens the newly selected meeting list.
    shell.path = "/".into();
    let related = match related(state, meeting, view.manage == Manage::Merge).await {
        Ok(related) => related,
        Err(error) => return page_error(shell, error, headers),
    };
    let compute_notes = !view.transcript && detail.summary.is_some();
    let retry_failure = (!status.active)
        .then(|| meetings::retry_failure(state, id))
        .flatten();
    let render_page = move || {
        let meeting = &detail.meeting;
        let started = meeting.started_at.as_deref().unwrap_or_default();
        let named = named_meeting_title(
            detail
                .summary
                .as_ref()
                .and_then(|s| s.notes["title"].as_str()),
        );
        let title = meeting_title(named, started, &shell.clock);
        let length = meeting
            .ended_at
            .as_deref()
            .and_then(|end| Some((parse_utc(end)? - parse_utc(started)?).num_milliseconds()))
            .map_or_else(String::new, duration);
        let date = named.map_or_else(String::new, |_| shell.clock.date_time(started));
        let status_code = feedback
            .error
            .as_ref()
            .map_or(StatusCode::OK, |err| err.status);
        let transcript = view
            .transcript
            .then(|| Transcript::new(meeting.id, &view, &detail.utterances, pending));
        let document = Document::new(&detail, !view.transcript);
        let response = render(MeetingPage {
            shell,
            detail: &detail,
            view,
            related,
            title,
            channel: meeting.channel_name.as_deref().unwrap_or("Unknown channel"),
            date,
            length,
            status,
            pending,
            can_manage,
            focus_manage,
            focus_cancel,
            retry_label: match detail.retry.action {
                pipeline::RetryAction::Retranscribe => "Retry transcription",
                _ => "Retry summary",
            },
            retry_failure,
            document,
            transcript,
            feedback,
        })?;
        Ok((status_code, response).into_response())
    };
    if compute_notes {
        crate::pipeline_task(render_page).await
    } else {
        render_page()
    }
}

#[derive(Template)]
#[template(path = "meeting/error.html")]
struct MeetingError<'a> {
    shell: Shell,
    status: StatusCode,
    message: &'a str,
}

#[derive(Template)]
#[template(path = "meeting/_error.html")]
struct InlineError<'a> {
    message: &'a str,
}

fn error_message(error: &Error) -> &str {
    if error.status == StatusCode::NOT_FOUND {
        "Meeting not found"
    } else {
        error.message()
    }
}

pub(super) fn inline_error(error: Error) -> Result<Response> {
    let message = error_message(&error);
    Ok((error.status, render(InlineError { message })?).into_response())
}

fn page_error(shell: Shell, error: Error, headers: &HeaderMap) -> Result<Response> {
    if is_htmx(headers) {
        let mut response = inline_error(error)?;
        if manages_panel(headers) {
            let headers = response.headers_mut();
            headers.insert("hx-retarget", HeaderValue::from_static("#meeting-feedback"));
            headers.insert("hx-reswap", HeaderValue::from_static("innerHTML"));
            headers.insert("hx-reselect", HeaderValue::from_static(".alert"));
        }
        return Ok(response);
    }
    let status = error.status;
    let message = error_message(&error);
    Ok((
        status,
        render(MeetingError {
            shell,
            status,
            message,
        })?,
    )
        .into_response())
}

fn form_error(error: FormRejection) -> Error {
    Error::new(error.status(), "Could not read the meeting form.")
}

pub(super) struct Admin(pub(super) Shell);

impl FromRequestParts<AppState> for Admin {
    type Rejection = Response;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> std::result::Result<Self, Response> {
        let shell = Shell::from_request_parts(parts, state).await?;
        if shell.user.is_admin {
            Ok(Self(shell))
        } else {
            let error = Error::new(StatusCode::FORBIDDEN, "Admin access required.");
            if is_htmx(&parts.headers) {
                Err(inline_error(error).unwrap_or_else(IntoResponse::into_response))
            } else {
                Err(error.into_response())
            }
        }
    }
}

#[derive(Default, Deserialize)]
struct ReturnTo {
    #[serde(default)]
    next: String,
}

async fn retry(
    State(state): State<AppState>,
    Admin(shell): Admin,
    Path(id): Path<String>,
    headers: HeaderMap,
    form: std::result::Result<Form<ReturnTo>, FormRejection>,
) -> Result<Response> {
    let Form(form) = match form {
        Ok(form) => form,
        Err(error) => return page_error(shell, form_error(error), &headers),
    };
    let id = match meeting_id(&id) {
        Ok(id) => id,
        Err(error) => return page_error(shell, error, &headers),
    };
    let view = View {
        transcript: form.next == format!("/meetings/{id}/transcript"),
        ..View::default()
    };
    let error = match meetings::start_retry(state.clone(), id).await {
        Ok(()) => {
            let path = view.path(&id);
            let next = if !form.next.is_empty() {
                local_path(&form.next)
            } else {
                &path
            };
            return Ok(redirect(next, &headers));
        }
        Err(error) => error,
    };
    display(
        &state,
        shell,
        Ok(id),
        view,
        Feedback {
            error: Some(error),
            ..Feedback::default()
        },
        &headers,
    )
    .await
}

async fn merge(
    State(state): State<AppState>,
    Admin(shell): Admin,
    Path(id): Path<String>,
    headers: HeaderMap,
    form: std::result::Result<Form<Vec<(String, String)>>, FormRejection>,
) -> Result<Response> {
    let Form(fields) = match form {
        Ok(form) => form,
        Err(error) => return page_error(shell, form_error(error), &headers),
    };
    let id = match meeting_id(&id) {
        Ok(id) => id,
        Err(error) => return page_error(shell, error, &headers),
    };
    let sources: Vec<_> = fields
        .iter()
        .filter(|(name, _)| name == "source")
        .map(|(_, value)| meeting_id(value))
        .filter(|source| source.as_ref().ok() != Some(&id))
        .collect();
    let view = View {
        transcript: fields
            .iter()
            .any(|(key, value)| key == "tab" && value == "transcript"),
        manage: Manage::Merge,
        ..View::default()
    };
    let error = if sources.is_empty() {
        Error::bad("Select at least one meeting to merge.")
    } else {
        match meetings::start_merge(state.clone(), id, sources).await {
            Ok(()) => {
                return Ok(redirect(
                    &format!("{}?merged=true", view.path(&id)),
                    &headers,
                ));
            }
            Err(error) => error,
        }
    };
    display(
        &state,
        shell,
        Ok(id),
        view,
        Feedback {
            error: Some(error),
            ..Feedback::default()
        },
        &headers,
    )
    .await
}

#[derive(Deserialize)]
struct DeleteForm {
    #[serde(default)]
    confirm: String,
    #[serde(default)]
    tab: String,
}

async fn delete(
    State(state): State<AppState>,
    Admin(shell): Admin,
    Path(id): Path<String>,
    headers: HeaderMap,
    form: std::result::Result<Form<DeleteForm>, FormRejection>,
) -> Result<Response> {
    let Form(form) = match form {
        Ok(form) => form,
        Err(error) => return page_error(shell, form_error(error), &headers),
    };
    let id = match meeting_id(&id) {
        Ok(id) => id,
        Err(error) => return page_error(shell, error, &headers),
    };
    let error = if form.confirm == "yes" {
        match meetings::remove_dashboard_meeting(&state, id).await {
            Ok(()) => return Ok(redirect("/", &headers)),
            Err(error) => error,
        }
    } else {
        Error::bad("Confirm before deleting this meeting.")
    };
    let view = View {
        transcript: form.tab == "transcript",
        manage: Manage::Delete,
        ..View::default()
    };
    display(
        &state,
        shell,
        Ok(id),
        view,
        Feedback {
            error: Some(error),
            ..Feedback::default()
        },
        &headers,
    )
    .await
}

fn redirect(next: &str, headers: &HeaderMap) -> Response {
    if is_htmx(headers) {
        (StatusCode::OK, [("HX-Redirect", next)]).into_response()
    } else {
        Redirect::to(next).into_response()
    }
}

async fn export(
    State(state): State<AppState>,
    shell: Shell,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Result<Response> {
    match meeting_id(&id) {
        Ok(id) => match meetings::download(&state, id, true).await {
            Ok(response) => Ok(response),
            Err(error) => page_error(shell, error, &headers),
        },
        Err(error) => page_error(shell, error, &headers),
    }
}

#[derive(Deserialize)]
struct AskForm {
    #[serde(default)]
    question: String,
    suggestion: Option<String>,
    #[serde(default)]
    tab: String,
}

#[derive(Default, Template)]
#[template(path = "meeting/_answer.html")]
struct AskAnswer {
    question: String,
    result: Option<String>,
    error: Option<Error>,
    focus: bool,
}

async fn ask(
    State(state): State<AppState>,
    shell: Shell,
    Path(id): Path<String>,
    headers: HeaderMap,
    form: std::result::Result<Form<AskForm>, FormRejection>,
) -> Result<Response> {
    let Form(form) = match form {
        Ok(form) => form,
        Err(error) => return page_error(shell, form_error(error), &headers),
    };
    let id = match meeting_id(&id) {
        Ok(id) => id,
        Err(error) => return page_error(shell, error, &headers),
    };
    let question = form.suggestion.unwrap_or(form.question);
    let answer = meetings::ask_recording(&state, id, Ok(question.clone())).await;
    let (result, error) = match answer {
        Ok(answer) => (Some(answer), None),
        Err(error) if error.status == StatusCode::NOT_FOUND => {
            return page_error(shell, error, &headers);
        }
        Err(error) if error.message() == "question required" => {
            (None, Some(Error::bad("Type a question first.")))
        }
        Err(error) => (None, Some(error)),
    };
    let status = error.as_ref().map_or(StatusCode::OK, |error| error.status);
    let focus = is_htmx(&headers);
    let ask = AskAnswer {
        question,
        result,
        error,
        focus,
    };
    let response = if focus {
        render(ask)?
    } else {
        let view = View {
            transcript: form.tab == "transcript",
            ..View::default()
        };
        display(
            &state,
            shell,
            Ok(id),
            view,
            Feedback { ask, error: None },
            &headers,
        )
        .await?
    };
    Ok((status, response).into_response())
}

#[derive(Clone, Copy, PartialEq)]
enum MarkdownKind {
    Text,
    Heading,
    Bullets,
    Numbered,
}

struct MarkdownBlock<'a> {
    kind: MarkdownKind,
    lines: Vec<&'a str>,
}

fn markdown(text: &str) -> Vec<MarkdownBlock<'_>> {
    use MarkdownKind::*;
    let mut blocks: Vec<MarkdownBlock<'_>> = Vec::new();
    let mut join_list = false;
    for line in text.lines().map(str::trim) {
        if line.is_empty() {
            join_list = false;
            continue;
        }
        let (kind, content) =
            if let Some(rest) = line.strip_prefix("- ").or_else(|| line.strip_prefix("* ")) {
                (Bullets, rest)
            } else if let Some((_, rest)) = line
                .split_once(". ")
                .filter(|(n, _)| n.parse::<u32>().is_ok())
            {
                (Numbered, rest)
            } else if let Some((_, rest)) = line
                .split_once(' ')
                .filter(|(prefix, _)| matches!(*prefix, "#" | "##" | "###"))
            {
                (Heading, rest)
            } else {
                (Text, line)
            };
        if join_list && let Some(previous) = blocks.last_mut().filter(|b| b.kind == kind) {
            previous.lines.push(content);
        } else {
            blocks.push(MarkdownBlock {
                kind,
                lines: vec![content],
            });
        }
        join_list = matches!(kind, Bullets | Numbered);
    }
    blocks
}

fn inline_markdown(mut text: &str) -> Vec<(&str, &str)> {
    let mut parts = Vec::new();
    while let Some(index) = text.find(['*', '`']) {
        let (before, marked) = text.split_at(index);
        if !before.is_empty() {
            parts.push(("", before));
        }
        let marker = if marked.starts_with("**") {
            "**"
        } else {
            &marked[..1]
        };
        text = &marked[marker.len()..];
        if let Some((content, rest)) = text
            .split_once(marker)
            .filter(|(content, _)| !content.is_empty())
        {
            parts.push((marker, content));
            text = rest;
        } else {
            parts.push(("", marker));
        }
    }
    if !text.is_empty() {
        parts.push(("", text));
    }
    parts
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ask_formats_basic_markdown_and_escapes_provider_html() {
        let html = AskAnswer {
            result: Some("## Owners\n- **Alice**\n- `QA`\n\n<script>bad</script>".into()),
            ..AskAnswer::default()
        }
        .render()
        .unwrap();
        assert!(html.contains("<strong>Alice</strong>"));
        assert!(html.contains("<ul ") && html.contains("<li><code"));
        assert!(
            html.contains("&#60;script&#62;bad&#60;/script&#62;")
                || html.contains("&lt;script&gt;bad&lt;/script&gt;")
        );
        assert!(!html.contains("<script>"));
    }
}

fn neighbor_title<'a>(neighbor: &'a Neighbor, clock: &Clock) -> Cow<'a, str> {
    meeting_title(neighbor.title.as_deref(), &neighbor.started, clock)
}

#[derive(Default)]
struct Document<'a> {
    summary: &'a str,
    topics: Vec<Topic<'a>>,
    decisions: Vec<&'a str>,
    questions: Vec<&'a str>,
    stems: Stems<'a>,
}

struct Topic<'a> {
    title: &'a str,
    points: Vec<Point<'a>>,
}

struct Point<'a> {
    text: &'a str,
    line: Option<&'a Utterance>,
    related: bool,
}

/// One lane per speaker on a shared time ruler: who spoke when, and for how long overall.
#[derive(Default)]
struct Stems<'a> {
    ticks: Vec<Tick>,
    lanes: Vec<Lane<'a>>,
}

struct Tick {
    left: f64,
    label: String,
}

struct Lane<'a> {
    name: &'a str,
    ms: i64,
    pct: f64,
    blocks: Vec<Block>,
}

/// A run of one speaker's lines; `left` and `width` are percent of the meeting's length.
struct Block {
    line: i64,
    start: i64,
    end: i64,
    left: f64,
    width: f64,
    time: String,
}

impl Lane<'_> {
    fn duration(&self) -> String {
        duration(self.ms)
    }
}

fn percent(part: i64, whole: i64) -> f64 {
    (part as f64 * 10_000.0 / whole as f64).round() / 100.0
}

impl<'a> Stems<'a> {
    /// `talk` is the summary's talk time (name, ms, percent); speakers it misses get theirs from the lines.
    fn new(detail: &'a MeetingDetail, talk: Vec<(&'a str, i64, f64)>) -> Self {
        let mut lines: Vec<_> = detail
            .utterances
            .iter()
            .filter_map(|line| {
                let start = line.content.start_ms?.max(0);
                Some((line, start, line.content.end_ms.unwrap_or(start).max(start)))
            })
            .collect();
        lines.sort_by_key(|(_, start, _)| *start);
        let meeting = &detail.meeting;
        let length = meeting
            .ended_at
            .as_deref()
            .zip(meeting.started_at.as_deref())
            .and_then(|(end, start)| {
                Some((parse_utc(end)? - parse_utc(start)?).num_milliseconds())
            });
        let span = lines
            .iter()
            .map(|(_, _, end)| *end)
            .chain(length)
            .max()
            .unwrap_or_default();
        if lines.is_empty() || span <= 0 {
            return Self::default();
        }

        let spoken: i64 = lines.iter().map(|(_, start, end)| end - start).sum();
        let mut lanes: Vec<Lane> = talk
            .into_iter()
            .map(|(name, ms, pct)| Lane {
                name,
                ms,
                pct,
                blocks: Vec::new(),
            })
            .collect();
        // Runs closer than this merge into one block, so a long meeting stays a few hundred elements.
        let gap = (span / 300).max(1_000);
        for (line, start, end) in lines {
            let name = speaker_name(line);
            let lane = match lanes.iter().position(|lane| lane.name == name) {
                Some(index) => &mut lanes[index],
                None => {
                    lanes.push(Lane {
                        name,
                        ms: 0,
                        pct: -1.0,
                        blocks: Vec::new(),
                    });
                    lanes.last_mut().unwrap()
                }
            };
            if lane.pct < 0.0 {
                lane.ms += end - start;
            }
            match lane.blocks.last_mut() {
                Some(block) if start - block.end <= gap => block.end = block.end.max(end),
                _ => lane.blocks.push(Block {
                    line: line.id,
                    start,
                    end,
                    left: 0.0,
                    width: 0.0,
                    time: super::offset(start),
                }),
            }
        }
        for lane in &mut lanes {
            if lane.pct < 0.0 {
                lane.pct = if spoken > 0 {
                    (lane.ms as f64 * 100.0 / spoken as f64).round()
                } else {
                    0.0
                };
            }
            for block in &mut lane.blocks {
                block.left = percent(block.start, span);
                block.width = percent(block.end, span) - block.left;
            }
        }

        const STEPS: [i64; 12] = [
            5_000, 10_000, 15_000, 30_000, 60_000, 120_000, 300_000, 600_000, 900_000, 1_800_000,
            3_600_000, 7_200_000,
        ];
        let step = STEPS
            .into_iter()
            .find(|step| span / step <= 7)
            .unwrap_or(span.max(1));
        let ticks = (0..=span / step)
            .map(|index| Tick {
                left: percent(index * step, span),
                label: super::offset(index * step),
            })
            .collect();
        Self { ticks, lanes }
    }
}

fn items(value: &Value) -> impl Iterator<Item = &Value> {
    value.as_array().into_iter().flatten()
}

impl<'a> Document<'a> {
    fn new(detail: &'a MeetingDetail, notes_tab: bool) -> Self {
        let talk = detail
            .summary
            .iter()
            .flat_map(|summary| items(&summary.talktime))
            .filter_map(|row| {
                Some((
                    row["displayName"].as_str()?,
                    row["ms"].as_i64()?,
                    row["pct"].as_f64()?.clamp(0.0, 100.0),
                ))
            })
            .collect();
        let stems = Stems::new(detail, talk);
        let Some(summary) = detail.summary.as_ref().filter(|_| notes_tab) else {
            return Self {
                stems,
                ..Self::default()
            };
        };
        let mut matcher = TopicMatcher::new(&detail.utterances);
        Self {
            summary: summary.notes["tldr"].as_str().unwrap_or_default(),
            topics: items(&summary.notes["topics"])
                .filter_map(|topic| {
                    Some(Topic {
                        title: topic["title"].as_str()?,
                        points: items(&topic["points"])
                            .filter_map(Value::as_str)
                            .map(|text| {
                                let (text, jump) = matcher.point(text);
                                Point {
                                    text,
                                    line: jump.map(|(index, _)| &detail.utterances[index]),
                                    related: jump.is_none_or(|(_, related)| related),
                                }
                            })
                            .collect(),
                    })
                })
                .collect(),
            decisions: items(&summary.notes["decisions"])
                .filter_map(Value::as_str)
                .collect(),
            questions: items(&summary.notes["openQuestions"])
                .filter_map(Value::as_str)
                .collect(),
            stems,
        }
    }

    fn is_empty(&self) -> bool {
        self.summary.is_empty()
            && self.topics.is_empty()
            && self.decisions.is_empty()
            && self.questions.is_empty()
    }
}

fn words(text: &str) -> HashSet<String> {
    text.split(|ch: char| !ch.is_alphanumeric())
        .filter(|word| word.chars().take(4).count() >= 4)
        .map(str::to_lowercase)
        .collect()
}

pub struct TopicMatcher<'a> {
    lines: &'a [Utterance],
    normalized: Option<Vec<(usize, HashSet<String>)>>,
}

impl<'a> TopicMatcher<'a> {
    pub fn new(lines: &'a [Utterance]) -> Self {
        Self {
            lines,
            normalized: None,
        }
    }

    /// The displayed text and optional (utterance index, related rather than cited).
    pub fn point<'text>(&mut self, text: &'text str) -> (&'text str, Option<(usize, bool)>) {
        if let Some((body, ms)) = timestamp(text) {
            let nearest = self
                .lines
                .iter()
                .enumerate()
                .filter_map(|(index, line)| Some((line.content.start_ms?.abs_diff(ms), index)))
                .min();
            if let Some((0..=5_000, index)) = nearest {
                return (body, Some((index, false)));
            }
        }
        // Legacy points carry no provenance. Link only a uniquely strong match and label it as related.
        let terms = words(text);
        let normalized = self.normalized.get_or_insert_with(|| {
            self.lines
                .iter()
                .enumerate()
                .filter_map(|(index, line)| {
                    line.content.start_ms?;
                    Some((index, words(line.content.text.as_deref()?)))
                })
                .collect()
        });
        let mut score = 1;
        let mut best = None;
        for (index, line_terms) in normalized {
            let matches = terms.intersection(line_terms).count();
            if matches > score {
                score = matches;
                best = Some((*index, true));
            } else if matches == score {
                best = None;
            }
        }
        (text, best)
    }
}

fn timestamp(text: &str) -> Option<(&str, i64)> {
    let (body, time) = text.trim_end().strip_suffix(']')?.rsplit_once('[')?;
    let (minutes, seconds) = time.rsplit_once(':')?;
    let seconds = seconds.parse::<u32>().ok()?;
    if seconds >= 60 {
        return None;
    }
    let minutes = match minutes.split_once(':') {
        Some((h, m)) => h
            .parse::<u32>()
            .ok()?
            .checked_mul(60)?
            .checked_add(m.parse().ok()?)?,
        None => minutes.parse::<u32>().ok()?,
    };
    Some((
        body.trim_end(),
        (i64::from(minutes) * 60 + i64::from(seconds)) * 1000,
    ))
}

#[cfg(test)]
mod topic_matching_tests {
    use super::*;
    use store::UtteranceContent;

    #[test]
    fn topic_matching_rejects_word_ties_and_falls_back_after_five_seconds() {
        let line = |id, start_ms, text: &str| Utterance {
            id,
            meeting_id: Some(1),
            content: UtteranceContent {
                start_ms: Some(start_ms),
                text: Some(text.into()),
                ..Default::default()
            },
        };
        let lines = [
            line(1, 4_999, "Launch review before Friday"),
            line(2, 20_000, "Launch review covers billing"),
        ];
        let mut matcher = TopicMatcher::new(&lines);
        for (text, stripped, expected) in [
            ("Launch review", "Launch review", None),
            (
                "Billing review [00:10]",
                "Billing review [00:10]",
                Some((1, true)),
            ),
            ("Billing review [00:09]", "Billing review", Some((0, false))),
        ] {
            assert_eq!(matcher.point(text), (stripped, expected));
        }
    }
}

#[derive(Template)]
#[template(path = "meeting/_transcript.html")]
struct Transcript<'a> {
    id: i64,
    q: String,
    speaker: String,
    speakers: BTreeSet<&'a str>,
    total: usize,
    lines: Vec<&'a Utterance>,
    pending: bool,
}

impl<'a> Transcript<'a> {
    fn new(id: i64, view: &View, lines: &'a [Utterance], pending: bool) -> Self {
        let q = view.q.trim();
        let folded = q.to_lowercase();
        let speakers = lines.iter().map(speaker_name).collect();
        let filtered = lines
            .iter()
            .filter(|line| {
                (view.speaker.is_empty() || speaker_name(line) == view.speaker)
                    && (folded.is_empty()
                        || line
                            .content
                            .text
                            .as_deref()
                            .unwrap_or_default()
                            .to_lowercase()
                            .contains(&folded))
            })
            .collect();
        Self {
            id,
            q: q.to_owned(),
            speaker: view.speaker.clone(),
            speakers,
            total: lines.len(),
            lines: filtered,
            pending,
        }
    }
}

fn line_time(line: &Utterance) -> String {
    super::offset(line.content.start_ms.unwrap_or_default())
}

fn speaker_name(line: &Utterance) -> &str {
    line.content
        .display_name
        .as_deref()
        .filter(|name| !name.is_empty())
        .unwrap_or("Unknown speaker")
}

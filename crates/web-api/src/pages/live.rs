//! Live recordings, processing, and the dashboard's live updates.

use std::{borrow::Cow, collections::HashSet, convert::Infallible, time::Duration};

use askama::Template;
use axum::{
    Extension, Form, Router,
    extract::{Query, State},
    http::{HeaderMap, StatusCode, Uri, header},
    response::{
        IntoResponse, Redirect, Response, Sse,
        sse::{Event, KeepAlive},
    },
    routing::{get, post},
};
use futures_util::stream;

use super::{
    Clock, Shell, duration, format::parse_utc, htmx_current_url, is_htmx, local_path,
    meeting::Admin, meetings::render_stop_error, render,
};
use crate::{
    AppState, Error, Result,
    auth::SessionUser,
    meetings::{LiveSession, is_recording, live_sessions, retrying, stop_recording},
};

const STREAM_ID: &str = "dashboard";

const POLL_INTERVAL: Duration = if cfg!(test) {
    Duration::from_millis(20)
} else {
    Duration::from_secs(2)
};

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/live", get(page))
        .route("/live/stop", post(stop))
        .route("/live/stream", get(subscribe))
}

pub(super) fn started_ms(iso: &str) -> i64 {
    parse_utc(iso).map_or(0, |time| time.timestamp_millis())
}

fn recorded_for(session: &LiveSession) -> String {
    let meeting = &session.meeting;
    let ms = parse_utc(&meeting.started_at)
        .zip(meeting.stopped_at.as_deref().and_then(parse_utc))
        .map_or(0, |(start, end)| (end - start).num_milliseconds());
    duration(ms)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum View {
    Live,
    Meetings,
    Sidebar,
}

impl View {
    fn for_path(path: &str) -> Self {
        match path {
            "/live" => Self::Live,
            "/" => Self::Meetings,
            _ => Self::Sidebar,
        }
    }
}

pub(super) async fn ordered_sessions(state: &AppState, guild: &str) -> Result<Vec<LiveSession>> {
    let mut sessions = live_sessions(state, guild).await?;
    sessions.sort_unstable_by_key(|session| session.meeting.meeting_id);
    for session in &mut sessions {
        session
            .attendees
            .sort_unstable_by(|a, b| (&a.display_name, &a.id).cmp(&(&b.display_name, &b.id)));
    }
    Ok(sessions)
}

#[derive(Default, PartialEq)]
struct Snapshot {
    recording: bool,
    unavailable: bool,
    sessions: Vec<LiveSession>,
    summarizing: HashSet<i64>,
    retrying: HashSet<i64>,
}

impl Snapshot {
    async fn load(state: &AppState, guild: Option<&str>, view: View) -> Result<Self> {
        let Some(guild) = guild else {
            return Ok(Self::default());
        };
        if view == View::Sidebar {
            return Ok(Self {
                recording: is_recording(state, guild),
                ..Self::default()
            });
        }
        let sessions = ordered_sessions(state, guild).await?;
        let mut snapshot = Self {
            recording: sessions.iter().any(LiveSession::is_recording),
            sessions,
            ..Self::default()
        };
        if view == View::Meetings {
            snapshot.retrying = retrying(state);
        } else {
            let processing = snapshot
                .processing()
                .map(|session| session.meeting.meeting_id)
                .collect::<Vec<_>>();
            if !processing.is_empty() {
                snapshot.summarizing = state
                    .db(move |db| {
                        let mut summarizing = HashSet::new();
                        for id in processing {
                            if db
                                .get_meeting(id)?
                                .is_some_and(|meeting| meeting.transcription_complete.is_some())
                            {
                                summarizing.insert(id);
                            }
                        }
                        Ok(summarizing)
                    })
                    .await?;
            }
        }
        Ok(snapshot)
    }

    fn recordings(&self) -> impl Iterator<Item = &LiveSession> {
        self.sessions
            .iter()
            .filter(|session| session.is_recording())
    }

    fn recordings_in<'a>(
        &'a self,
        channel: Option<&'a str>,
    ) -> impl Iterator<Item = &'a LiveSession> {
        self.recordings()
            .filter(move |session| channel.is_none_or(|id| session.meeting.channel_id == id))
    }

    fn processing(&self) -> impl Iterator<Item = &LiveSession> {
        self.sessions
            .iter()
            .filter(|session| session.meeting.phase == "processing")
    }

    fn phases(&self) -> impl Iterator<Item = (i64, &str)> {
        self.sessions
            .iter()
            .map(|session| (session.meeting.meeting_id, session.meeting.phase.as_str()))
    }
}

#[derive(Template)]
#[template(path = "live.html")]
struct LivePage<'a> {
    shell: Shell,
    snapshot: Snapshot,
    error: Option<&'a str>,
}

async fn render_page(state: &AppState, shell: Shell, error: Option<&str>) -> Result<Response> {
    let snapshot = Snapshot::load(
        state,
        shell.guild().map(|guild| guild.id.as_str()),
        View::Live,
    )
    .await
    .unwrap_or(Snapshot {
        unavailable: true,
        ..Snapshot::default()
    });
    let unavailable = snapshot.unavailable;
    let mut response = render(LivePage {
        shell,
        snapshot,
        error,
    })?;
    if unavailable {
        *response.status_mut() = StatusCode::INTERNAL_SERVER_ERROR;
    }
    Ok(response)
}

async fn page(State(state): State<AppState>, shell: Shell) -> Result<Response> {
    render_page(&state, shell, None).await
}

#[derive(serde::Deserialize)]
struct Stop {
    guild: String,
    channel: String,
    meeting: Option<i64>,
    #[serde(default = "live_path")]
    next: String,
}

fn live_path() -> String {
    "/live".into()
}

#[derive(Template)]
#[template(path = "live/_update.html")]
struct Update<'a> {
    recording: Option<bool>,
    snapshot: Option<&'a Snapshot>,
    clock: &'a Clock,
    next: &'a str,
    channel: Option<&'a str>,
    view: View,
    can_stop: bool,
    stopped: bool,
    error: Option<&'a str>,
}

impl Update<'_> {
    fn live(&self) -> bool {
        self.view == View::Live
    }

    fn meetings(&self) -> bool {
        self.view == View::Meetings
    }

    fn meeting_recordings(&self) -> impl Iterator<Item = &LiveSession> {
        self.snapshot
            .into_iter()
            .flat_map(|snapshot| snapshot.recordings_in(self.channel))
    }
}

async fn stop(
    State(state): State<AppState>,
    Admin(mut shell): Admin,
    headers: HeaderMap,
    Form(form): Form<Stop>,
) -> Result<Response> {
    let next = local_path(&form.next);
    let path_query = next.split_once('#').map_or(next, |(path, _)| path);
    let (path, query) = path_query
        .split_once('?')
        .map_or((path_query, None), |(path, query)| (path, Some(query)));
    let view = if path == "/" {
        View::Meetings
    } else {
        View::Live
    };
    let channel = if view == View::Meetings {
        recording_channel(query)
    } else {
        None
    };
    let stale = shell.guild().is_none_or(|guild| guild.id != form.guild);
    let halted = if stale {
        Err(Error::new(
            StatusCode::FORBIDDEN,
            "This page is for another server. Reload to continue.",
        ))
    } else {
        stop_recording(&state, &form.guild, &form.channel, form.meeting).await
    };
    if !is_htmx(&headers) {
        return match halted {
            Ok(()) => Ok(Redirect::to(next).into_response()),
            Err(error) if view == View::Meetings => {
                render_stop_error(&state, shell, path_query, channel.as_deref(), &error).await
            }
            Err(error) => {
                "/live".clone_into(&mut shell.path);
                let mut response = render_page(&state, shell, Some(error.message())).await?;
                *response.status_mut() = error.status;
                Ok(response)
            }
        };
    }
    let snapshot = if halted.is_ok() {
        Snapshot::load(&state, Some(&form.guild), view).await.ok()
    } else {
        None
    };
    let mut response = render(Update {
        recording: snapshot.as_ref().map(|snapshot| snapshot.recording),
        snapshot: snapshot.as_ref(),
        clock: &shell.clock,
        next,
        channel: channel.as_deref(),
        view,
        can_stop: true,
        stopped: halted.is_ok(),
        error: halted.as_ref().err().map(|error| error.message()),
    })?;
    if stale {
        *response.status_mut() = StatusCode::FORBIDDEN;
    }
    // The live update removes an ended recording's form, so its message goes to the page.
    if halted
        .as_ref()
        .map_or_else(|error| error.status == StatusCode::NOT_FOUND, |()| true)
    {
        response.headers_mut().insert(
            "hx-retarget",
            header::HeaderValue::from_static("#live-stop-feedback"),
        );
    }
    Ok(response)
}

fn recording_channel(query: Option<&str>) -> Option<Cow<'_, str>> {
    url::form_urlencoded::parse(query?.as_bytes())
        .find_map(|(key, value)| (key == "channel").then_some(value))
        .filter(|channel| !channel.is_empty())
}

#[derive(serde::Deserialize)]
struct Subscription {
    guild: Option<String>,
}

struct SubscriptionState {
    app: AppState,
    guild: Option<String>,
    clock: Clock,
    token: String,
    next: String,
    channel: Option<String>,
    view: View,
    interval: tokio::time::Interval,
    previous: Option<Snapshot>,
    can_stop: bool,
    resumed: bool,
    refresh: bool,
    signed_out: bool,
}

impl SubscriptionState {
    async fn next_event(&mut self) -> Option<Event> {
        if self.signed_out {
            return None;
        }
        if std::mem::take(&mut self.refresh) {
            return Some(refresh_event());
        }
        loop {
            self.interval.tick().await;
            // Check even when the snapshot is unchanged so idle tabs also stop reconnecting.
            let token = self.token.clone();
            let Some(can_stop) = self
                .app
                .db(move |db| {
                    Ok(db
                        .get_session_user(&token)?
                        .filter(|user| !user.must_change_password)
                        .map(|user| user.is_admin))
                })
                .await
                .ok()?
            else {
                self.signed_out = true;
                return Some(Event::default().event("signed-out"));
            };
            let snapshot = match Snapshot::load(&self.app, self.guild.as_deref(), self.view).await {
                Ok(snapshot) => snapshot,
                Err(_) if self.view == View::Live => Snapshot {
                    unavailable: true,
                    ..Snapshot::default()
                },
                Err(_) => continue,
            };
            let previous = self.previous.as_ref();
            let role_changed = self.can_stop != can_stop;
            self.can_stop = can_stop;
            if previous == Some(&snapshot) && !role_changed {
                continue;
            }
            let dot_changed =
                previous.is_none_or(|previous| previous.recording != snapshot.recording);
            let content_changed = match self.view {
                View::Sidebar => false,
                View::Live => true,
                View::Meetings => {
                    role_changed
                        || previous.is_none_or(|previous| {
                            let channel = self.channel.as_deref();
                            !previous
                                .recordings_in(channel)
                                .eq(snapshot.recordings_in(channel))
                        })
                }
            };
            // A resumed stream may have missed processing changes while it was disconnected.
            let refresh = self.view == View::Meetings
                && (std::mem::take(&mut self.resumed)
                    || role_changed
                    || previous.is_some_and(|previous| {
                        previous.retrying != snapshot.retrying
                            || !previous.phases().eq(snapshot.phases())
                    }));
            if !dot_changed && !content_changed && !refresh {
                self.previous = Some(snapshot);
                continue;
            }
            let event = if dot_changed || content_changed {
                self.clock.now = Clock::new(None, (self.app.clock)()).now;
                let fragment = Update {
                    recording: dot_changed.then_some(snapshot.recording),
                    snapshot: content_changed.then_some(&snapshot),
                    clock: &self.clock,
                    next: &self.next,
                    channel: self.channel.as_deref(),
                    view: self.view,
                    can_stop,
                    stopped: false,
                    error: None,
                }
                .render()
                .ok()?;
                self.refresh = refresh;
                Event::default().id(STREAM_ID).data(fragment)
            } else {
                refresh_event()
            };
            self.previous = Some(snapshot);
            return Some(event);
        }
    }
}

fn refresh_event() -> Event {
    Event::default().event("meetings-refresh")
}

async fn subscribe(
    State(app): State<AppState>,
    shell: std::result::Result<Shell, Response>,
    Extension(session): Extension<SessionUser>,
    Query(query): Query<Subscription>,
    headers: HeaderMap,
) -> Response {
    let (Some(token), Some(user)) = (session.token, session.user) else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    if user.must_change_password {
        return StatusCode::FORBIDDEN.into_response();
    }
    let mut shell = match shell {
        Ok(shell) => shell,
        Err(response) => return response,
    };
    if let Some(guild) = query.guild.as_deref()
        && shell.guild().is_none_or(|current| current.id != guild)
        && !shell.select_guild(guild, &app)
    {
        return StatusCode::FORBIDDEN.into_response();
    }
    let uri = htmx_current_url(&headers);
    let view = uri
        .as_ref()
        .map_or(View::Sidebar, |uri| View::for_path(uri.path()));
    let channel = if view == View::Meetings {
        recording_channel(uri.as_ref().and_then(Uri::query)).map(Cow::into_owned)
    } else {
        None
    };
    let next = uri
        .as_ref()
        .and_then(Uri::path_and_query)
        .map_or("/live", |path| local_path(path.as_str()))
        .to_owned();
    let mut interval = tokio::time::interval(POLL_INTERVAL);
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let subscription = SubscriptionState {
        app,
        guild: shell
            .guilds
            .into_iter()
            .nth(shell.current)
            .map(|guild| guild.id),
        clock: shell.clock,
        token,
        next,
        channel,
        view,
        interval,
        previous: None,
        can_stop: user.is_admin,
        resumed: headers
            .get("last-event-id")
            .is_some_and(|id| id == STREAM_ID),
        refresh: false,
        signed_out: false,
    };
    let updates = stream::unfold(subscription, |mut subscription| async move {
        let event = subscription.next_event().await?;
        Some((Ok::<_, Infallible>(event), subscription))
    });
    let mut response = Sse::new(updates)
        .keep_alive(KeepAlive::default())
        .into_response();
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("private, no-store"),
    );
    response
}

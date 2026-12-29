use std::time::Duration;

use chrono::{DateTime, Local, Utc};
use gpui::{
    Context, Div, EventEmitter, IntoElement, Render, Role, SharedString, Task, Window, div,
    prelude::*, px, rgb,
};
use gpui_component::{
    Disableable, Icon, WindowExt, notification::Notification, scroll::ScrollableElement,
};

use web_api::ops::{offset, parse_utc};

use crate::{AppData, theme, ui};

use super::{Navigate, Screen, meetings::row::avatar};

pub struct Live {
    data: AppData,
    sessions: Vec<Session>,
    loaded: bool,
    load_failed: bool,
    stop_error: Option<SharedString>,
    stopping: Option<i64>,
    _poll: Option<Task<()>>,
}

#[derive(PartialEq)]
struct Session {
    id: i64,
    channel_id: String,
    channel: SharedString,
    started: Option<DateTime<Utc>>,
    ended: Option<DateTime<Utc>>,
    recording: bool,
    transcription_complete: Option<i64>,
    people: Vec<SharedString>,
}

async fn load(state: web_api::AppState, guild: &str) -> Result<Vec<Session>, ()> {
    let mut sessions: Vec<_> = web_api::ops::live_sessions(&state, guild)
        .await
        .map_err(|_| ())?
        .into_iter()
        .filter_map(|session| {
            let m = session.meeting;
            let recording = match m.phase.as_str() {
                "recording" => true,
                "processing" => false,
                _ => return None,
            };
            let mut people: Vec<SharedString> = session
                .attendees
                .into_iter()
                .filter_map(|person| person.display_name.filter(|name| !name.trim().is_empty()))
                .map(Into::into)
                .collect();
            people.sort_unstable();
            Some(Session {
                id: m.meeting_id,
                channel_id: m.channel_id,
                channel: if m.channel_name.trim().is_empty() {
                    "Unknown channel".into()
                } else {
                    format!("#{}", m.channel_name).into()
                },
                started: parse_utc(&m.started_at),
                ended: m.stopped_at.as_deref().and_then(parse_utc),
                recording,
                transcription_complete: None,
                people,
            })
        })
        .collect();
    sessions.sort_unstable_by_key(|session| session.id);
    if sessions.iter().all(|session| session.recording) {
        return Ok(sessions);
    }
    tokio::task::spawn_blocking(move || {
        for session in sessions.iter_mut().filter(|session| !session.recording) {
            session.transcription_complete = state
                .store
                .get_meeting(session.id)
                .map_err(|_| ())?
                .and_then(|meeting| meeting.transcription_complete);
        }
        Ok(sessions)
    })
    .await
    .map_err(|_| ())?
}

#[cfg(test)]
mod tests;

impl Live {
    pub fn new(data: AppData, _route: Screen, cx: &mut Context<Self>) -> Self {
        let poll = data.guild_id.clone().map(|guild| {
            let data = data.clone();
            let executor = cx.background_executor().clone();
            cx.spawn(async move |view, cx| {
                let mut loaded = false;
                loop {
                    // After the first load, poll only while the window is in front; activation
                    // shows fresh data within a second.
                    if loaded && cx.update(|cx| cx.active_window().is_none()) {
                        executor.timer(Duration::from_secs(1)).await;
                        continue;
                    }
                    let state = data.state.clone();
                    let guild = guild.clone();
                    let result = data.spawn(async move { load(state, &guild).await }).await;
                    loaded = true;
                    if view
                        .update(cx, |view, cx| {
                            let failed = !matches!(result, Ok(Ok(_)));
                            let mut redraw = !view.loaded || failed != view.load_failed;
                            view.loaded = true;
                            view.load_failed = failed;
                            if let Ok(Ok(sessions)) = result
                                && sessions != view.sessions
                            {
                                view.sessions = sessions;
                                redraw = true;
                            }
                            if redraw || view.sessions.iter().any(|session| session.recording) {
                                cx.notify();
                            }
                        })
                        .is_err()
                    {
                        break;
                    }
                    executor.timer(Duration::from_secs(1)).await;
                }
            })
        });

        Self {
            data,
            sessions: Vec::new(),
            loaded: false,
            load_failed: false,
            stop_error: None,
            stopping: None,
            _poll: poll,
        }
    }

    fn confirm_stop(&self, id: i64, window: &mut Window, cx: &mut Context<Self>) {
        let view = cx.weak_entity();
        window.open_alert_dialog(cx, move |dialog, _, _| {
            let view = view.clone();
            dialog
                .confirm()
                .title("Stop recording?")
                .description("Parley posts the notes in Discord when they're ready.")
                .footer(ui::confirm_footer("Stop recording", ui::Variant::Danger))
                .on_ok(move |_, window, cx| {
                    let _ = view.update(cx, |view, cx| view.stop(id, window, cx));
                    true
                })
        });
    }

    fn stop(&mut self, id: i64, window: &Window, cx: &mut Context<Self>) {
        if self.stopping.is_some() {
            return;
        }
        let Some(session) = self
            .sessions
            .iter()
            .find(|session| session.recording && session.id == id)
        else {
            self.stop_error = Some("That recording has already ended.".into());
            cx.notify();
            return;
        };
        let Some(guild) = self.data.guild_id.clone() else {
            return;
        };
        let channel = session.channel_id.clone();
        let state = self.data.state.clone();
        let task = self.data.spawn(async move {
            web_api::ops::stop_recording(&state, &guild, &channel, Some(id)).await
        });
        self.stop_error = None;
        self.stopping = Some(id);
        let window = window.window_handle();
        cx.notify();
        cx.spawn(async move |view, cx| {
            let error = match task.await {
                Ok(Ok(())) => None,
                Ok(Err(error)) => Some(error.message().into()),
                Err(_) => Some("Could not stop recording. Try again.".into()),
            };
            let _ = view.update(cx, |view, cx| {
                view.stopping = None;
                if error.is_none() {
                    ui::notify(
                        Some(window),
                        Notification::success("Recording stopped."),
                        cx,
                    );
                }
                view.stop_error = error;
                cx.notify();
            });
        })
        .detach();
    }

    fn recording(&self, session: &Session, now: DateTime<Utc>, cx: &Context<Self>) -> Div {
        let id = session.id;
        let elapsed = session.started.map_or_else(
            || "—".to_owned(),
            |start| offset((now - start).num_milliseconds()),
        );
        theme::panel()
            .child(
                card_line()
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap(px(theme::SPACE_4))
                            .child(
                                theme::SPEAKER
                                    .style(div().id("rec-badge").aria_label("Recording"))
                                    .flex()
                                    .items_center()
                                    .gap(px(theme::SPACE_2))
                                    .px(px(theme::SPACE_2))
                                    .py(px(2.))
                                    .border_1()
                                    .border_color(rgb(theme::active().record_red).opacity(0.5))
                                    .rounded(px(theme::MARK))
                                    .child(dot(theme::active().record_red, 8.))
                                    .child("Rec"),
                            )
                            .child(
                                theme::COUNTER
                                    .style(
                                        div().id("recording-clock").aria_label(format!(
                                            "Recording elapsed time: {elapsed}"
                                        )),
                                    )
                                    .child(elapsed),
                            )
                            .child(channel(
                                session,
                                format!(
                                    "Started {}",
                                    session
                                        .started
                                        .map_or_else(|| "at an unknown time".into(), local_time)
                                ),
                            )),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .items_end()
                            .gap(px(theme::SPACE_1))
                            .child(
                                ui::button(("stop-recording", id as u64), ui::Variant::Danger)
                                    .icon(Icon::empty().path("icons/square.svg"))
                                    .label(if self.stopping == Some(id) {
                                        "Stopping…"
                                    } else {
                                        "Stop recording"
                                    })
                                    .disabled(self.stopping.is_some() || self.load_failed)
                                    .on_click(cx.listener(move |view, _, window, cx| {
                                        view.confirm_stop(id, window, cx)
                                    })),
                            )
                            .child(
                                theme::CAPTION
                                    .style(div())
                                    .text_color(rgb(theme::active().muted))
                                    .child("Parley posts the notes in Discord when they're ready."),
                            ),
                    ),
            )
            .child(people(session))
    }

    fn processing(&self, session: &Session, cx: &Context<Self>) -> Div {
        let id = session.id;
        let duration = session.started.zip(session.ended).map_or_else(
            || "Unknown duration".to_owned(),
            |(start, end)| format!("Recorded {}", offset((end - start).num_milliseconds())),
        );
        let metadata = match session.ended {
            Some(end) => format!("{duration} · Ended {}", local_time(end)),
            None => duration,
        };
        let current = processing_step(session.transcription_complete);
        theme::panel()
            .child(
                card_line()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(theme::SPACE_2))
                            .child(channel(session, metadata))
                            .child(
                                theme::SPEAKER
                                    .style(
                                        div()
                                            .id("processing-progress")
                                            .role(Role::Group)
                                            .aria_label(format!("Processing step: {current}")),
                                    )
                                    .flex()
                                    .flex_wrap()
                                    .items_center()
                                    .gap(px(theme::SPACE_2))
                                    .children(
                                        ["Recorded", "Transcribing", "Writing notes"]
                                            .into_iter()
                                            .enumerate()
                                            .map(|(index, step)| {
                                                let active = current == step;
                                                let complete =
                                                    index == 0 || (index == 1 && !active);
                                                div()
                                                    .flex()
                                                    .items_center()
                                                    .gap(px(theme::SPACE_2))
                                                    .text_color(rgb(if active {
                                                        theme::active().amber
                                                    } else {
                                                        theme::active().muted
                                                    }))
                                                    .when(index != 0, |step| {
                                                        step.child(
                                                            div()
                                                                .w(px(theme::SPACE_4))
                                                                .h(px(1.))
                                                                .bg(rgb(
                                                                    theme::active().control_edge
                                                                )),
                                                        )
                                                    })
                                                    .when(active || complete, |step| {
                                                        step.child(dot(
                                                            if active {
                                                                theme::active().amber
                                                            } else {
                                                                theme::active().secondary
                                                            },
                                                            7.,
                                                        ))
                                                    })
                                                    .child(step)
                                            }),
                                    ),
                            ),
                    )
                    .child(
                        ui::button(("view-session", id as u64), ui::Variant::Default)
                            .label("View meeting")
                            .accessibility_label(format!("View meeting in {}", session.channel))
                            .on_click(cx.listener(move |_, _, _, cx| {
                                cx.emit(Navigate(Screen::Meeting(id)))
                            })),
                    ),
            )
            .child(people(session))
    }
}

impl EventEmitter<Navigate> for Live {}

impl Render for Live {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let recordings = self
            .sessions
            .iter()
            .filter(|session| session.recording)
            .count();
        let processing = self.sessions.len() - recordings;
        let now = Utc::now();
        ui::scroll_page("live-screen")
            .when_some(
                self.stop_error.clone().filter(|_| recordings == 0),
                |screen, error| {
                    screen.child(ui::callout(
                        "stop-recording-error",
                        format!("Could not stop recording: {error}"),
                        ui::Severity::Error,
                    ))
                },
            )
            .when(self.load_failed, |screen| {
                screen.child(ui::empty_state(
                    "live",
                    "Could not load live sessions",
                    "Parley will try again in a moment.",
                    None,
                ))
            })
            .when(self.data.guild_id.is_none(), |screen| {
                screen.child(ui::empty_state(
                    "live",
                    "No Discord server selected",
                    "Choose a server to see its live sessions.",
                    None,
                ))
            })
            .when(self.data.guild_id.is_some() && !self.loaded, |screen| {
                screen.child(ui::loading("live", "Fetching live sessions", 3))
            })
            .when(
                self.loaded && !self.load_failed && self.sessions.is_empty(),
                |screen| {
                    screen.child(ui::empty_state(
                        "live",
                        "Nothing live right now",
                        "Use /join in a Discord voice channel to start recording.",
                        None,
                    ))
                },
            )
            .when(!self.sessions.is_empty(), |screen| {
                let unit = if recordings == 1 {
                    "recording"
                } else {
                    "recordings"
                };
                let summary = match (recordings, processing) {
                    (0, _) => format!("{processing} processing"),
                    (_, 0) => format!("{recordings} {unit} in progress"),
                    _ => format!("{recordings} {unit} in progress · {processing} processing"),
                };
                screen.child(
                    theme::META
                        .style(div().id("live-summary").role(Role::Status))
                        .text_color(rgb(theme::active().muted))
                        .child(summary),
                )
            })
            .when(recordings > 0, |screen| {
                screen.child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_shrink_0()
                        .gap(px(theme::SPACE_3))
                        .child(ui::section("Recording now"))
                        .children(self.stop_error.as_ref().map(|error| {
                            ui::callout(
                                "stop-recording-error",
                                format!("Could not stop recording: {error}"),
                                ui::Severity::Error,
                            )
                        }))
                        .children(
                            self.sessions
                                .iter()
                                .filter(|session| session.recording)
                                .map(|session| self.recording(session, now, cx)),
                        ),
                )
            })
            .when(processing > 0, |screen| {
                screen.child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_shrink_0()
                        .gap(px(theme::SPACE_3))
                        .child(ui::section("Processing"))
                        .children(
                            self.sessions
                                .iter()
                                .filter(|session| !session.recording)
                                .map(|session| self.processing(session, cx)),
                        ),
                )
            })
            .overflow_y_scrollbar()
    }
}

fn card_line() -> Div {
    div()
        .flex()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap(px(theme::SPACE_4))
        .p(px(theme::SPACE_4))
}

fn channel(session: &Session, metadata: String) -> Div {
    div()
        .flex()
        .flex_col()
        .min_w_0()
        .child(theme::TITLE.style(div()).child(session.channel.clone()))
        .child(
            theme::META
                .style(div())
                .text_color(rgb(theme::active().muted))
                .child(metadata),
        )
}

fn people(session: &Session) -> Div {
    if session.people.is_empty() {
        return div();
    }
    let count = session.people.len();
    div()
        .border_t_1()
        .border_color(rgb(theme::active().rule))
        .px(px(theme::SPACE_4))
        .py(px(theme::SPACE_3))
        .child(
            theme::COLUMN_HEAD
                .style(div())
                .text_color(rgb(theme::active().secondary))
                .child(if session.recording {
                    format!(
                        "{count} track{}, one per person in the call",
                        if count == 1 { "" } else { "s" }
                    )
                } else {
                    format!(
                        "{count} {}",
                        if count == 1 {
                            "participant"
                        } else {
                            "participants"
                        }
                    )
                }),
        )
        .child(
            div()
                .mt(px(theme::SPACE_2))
                .flex()
                .flex_wrap()
                .gap(px(theme::SPACE_2))
                .children(session.people.iter().enumerate().map(|(index, name)| {
                    div()
                        .flex()
                        .items_center()
                        .gap(px(theme::SPACE_2))
                        .min_w(px(140.))
                        .child(
                            theme::META
                                .style(div())
                                .w(px(theme::SPACE_4))
                                .text_right()
                                .text_color(rgb(theme::active().muted))
                                .child((index + 1).to_string()),
                        )
                        .child(avatar(name, 24.))
                        .child(theme::SPEAKER.style(div()).child(name.clone()))
                })),
        )
}

pub(super) fn dot(color: u32, size: f32) -> Div {
    div()
        .size(px(size))
        .flex_shrink_0()
        .rounded_full()
        .bg(rgb(color))
}

fn local_time(time: DateTime<Utc>) -> String {
    time.with_timezone(&Local).format("%-I:%M %p").to_string()
}

fn processing_step(transcription_complete: Option<i64>) -> &'static str {
    if transcription_complete.is_some() {
        "Writing notes"
    } else {
        "Transcribing"
    }
}

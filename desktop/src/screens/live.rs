use std::time::Duration;

use chrono::{DateTime, Local, Utc};
use gpui::{
    Context, Div, EventEmitter, IntoElement, Render, Role, SharedString, Task, Window, div,
    prelude::*, px, rgb,
};
use gpui_component::{
    Disableable, Sizable, WindowExt,
    button::{Button, ButtonVariant, ButtonVariants},
    dialog::DialogButtonProps,
};

use crate::{AppData, meeting_rows::parse_utc, theme};

use super::{Navigate, Screen, coming, heading};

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
                .button_props(
                    DialogButtonProps::default()
                        .ok_text("Stop recording")
                        .ok_variant(ButtonVariant::Danger),
                )
                .on_ok(move |_, _, cx| {
                    let _ = view.update(cx, |view, cx| view.stop(id, cx));
                    true
                })
        });
    }

    fn stop(&mut self, id: i64, cx: &mut Context<Self>) {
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
        let task = self
            .data
            .spawn(async move { web_api::ops::stop_recording(&state, &guild, &channel).await });
        self.stop_error = None;
        self.stopping = Some(id);
        cx.notify();
        cx.spawn(async move |view, cx| {
            let error = match task.await {
                Ok(Ok(())) => None,
                Ok(Err(error)) => Some(error.message().into()),
                Err(_) => Some("Could not stop recording. Try again.".into()),
            };
            let _ = view.update(cx, |view, cx| {
                view.stopping = None;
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
            |start| clock((now - start).num_seconds()),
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
                                    .border_color(rgb(theme::RECORD_RED).opacity(0.5))
                                    .rounded(px(theme::MARK))
                                    .child(dot(theme::RECORD_RED, 8.))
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
                                Button::new(("stop-recording", id as u64))
                                    .danger()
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
                                    .text_color(rgb(theme::MUTED))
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
            |(start, end)| format!("Recorded {}", clock((end - start).num_seconds())),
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
                                                        theme::AMBER
                                                    } else {
                                                        theme::MUTED
                                                    }))
                                                    .when(index != 0, |step| {
                                                        step.child(
                                                            div()
                                                                .w(px(theme::SPACE_4))
                                                                .h(px(1.))
                                                                .bg(rgb(theme::CONTROL_EDGE)),
                                                        )
                                                    })
                                                    .when(active || complete, |step| {
                                                        step.child(dot(
                                                            if active {
                                                                theme::AMBER
                                                            } else {
                                                                theme::SECONDARY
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
                        Button::new(("view-session", id as u64))
                            .label("View meeting")
                            .small()
                            .outline()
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
        div()
            .id("live-screen")
            .size_full()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(theme::SPACE_6))
            .child(heading("Live"))
            .when_some(self.stop_error.clone(), |screen, error| {
                screen.child(theme::panel().p(px(theme::SPACE_3))
                    .child(div().id("stop-recording-error").role(Role::Alert)
                        .child(format!("Could not stop recording: {error}"))))
            })
            .when(self.load_failed, |screen| {
                screen.child(coming("Could not load live sessions", "Parley will try again in a moment."))
            })
            .when(self.data.guild_id.is_none(), |screen| {
                screen.child(coming("No Discord server selected", "Choose a server to see its live sessions."))
            })
            .when(self.data.guild_id.is_some() && !self.loaded, |screen| {
                screen.child(coming("Loading live sessions…", ""))
            })
            .when(self.loaded && !self.load_failed && self.sessions.is_empty(), |screen| {
                screen.child(coming("Nothing live right now", "Use /join in a Discord voice channel to start recording. If auto-join is on, Parley joins when at least two people are in the call."))
            })
            .when(!self.sessions.is_empty(), |screen| {
                let unit = if recordings == 1 { "recording" } else { "recordings" };
                let summary = match (recordings, processing) {
                    (0, _) => format!("{processing} processing"),
                    (_, 0) => format!("{recordings} {unit} in progress"),
                    _ => format!("{recordings} {unit} in progress · {processing} processing"),
                };
                screen.child(theme::META.style(div().id("live-summary").role(Role::Status)).text_color(rgb(theme::MUTED)).child(summary))
            })
            .when(recordings > 0, |screen| {
                screen.child(section("Recording now").children(self.sessions.iter()
                    .filter(|session| session.recording)
                    .map(|session| self.recording(session, now, cx))))
            })
            .when(processing > 0, |screen| {
                screen.child(section("Processing").children(self.sessions.iter()
                    .filter(|session| !session.recording)
                    .map(|session| self.processing(session, cx))))
            })
    }
}

fn section(title: &'static str) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(theme::SPACE_3))
        .flex_shrink_0()
        .child(
            theme::TITLE
                .style(div().id(title).role(Role::Heading).aria_level(2))
                .child(title),
        )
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
                .text_color(rgb(theme::MUTED))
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
        .border_color(rgb(theme::RULE))
        .px(px(theme::SPACE_4))
        .py(px(theme::SPACE_3))
        .child(
            theme::COLUMN_HEAD
                .style(div())
                .text_color(rgb(theme::SECONDARY))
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
                    let mut words = name.split_whitespace();
                    let mut initials: String =
                        words.next().unwrap_or_default().chars().take(1).collect();
                    if let Some(next) = words.next().and_then(|word| word.chars().next()) {
                        initials.push(next);
                    }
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
                                .text_color(rgb(theme::MUTED))
                                .child((index + 1).to_string()),
                        )
                        .child(
                            theme::CAPTION
                                .style(div())
                                .size(px(24.))
                                .rounded_full()
                                .flex()
                                .items_center()
                                .justify_center()
                                .flex_shrink_0()
                                .bg(rgb(person_color(name)))
                                .text_color(rgb(theme::GROUND))
                                .child(initials.to_uppercase()),
                        )
                        .child(theme::SPEAKER.style(div()).child(name.clone()))
                })),
        )
}

pub(super) fn person_color(name: &str) -> u32 {
    let hash = name.bytes().fold(0x811c_9dc5_u32, |hash, byte| {
        (hash ^ u32::from(byte)).wrapping_mul(0x0100_0193)
    });
    theme::PENCIL[hash as usize % theme::PENCIL.len()]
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

fn clock(seconds: i64) -> String {
    let seconds = seconds.max(0);
    let (hours, minutes, seconds) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if hours == 0 {
        format!("{minutes:02}:{seconds:02}")
    } else {
        format!("{hours}:{minutes:02}:{seconds:02}")
    }
}

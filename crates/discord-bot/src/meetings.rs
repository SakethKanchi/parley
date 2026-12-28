use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};

use anyhow::{Result, anyhow};
use chrono::{SecondsFormat, Utc};
use futures_util::{FutureExt, future::BoxFuture};
use serde::Serialize;
use serenity::all::{ChannelId, GuildId, UserId};
use store::Store;
use tokio::task::JoinHandle;
use voice_capture::Track;

pub(crate) type Room = (GuildId, ChannelId);
pub(crate) type Attendees = Vec<(UserId, String)>;
pub(crate) type Flush = Box<dyn FnOnce() -> BoxFuture<'static, Vec<Track>> + Send>;
type Finalize = dyn Fn(MeetingSession, Vec<Track>) -> BoxFuture<'static, Result<()>> + Send + Sync;

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct MeetingSession {
    pub(crate) meeting_id: i64,
    pub(crate) guild_id: GuildId,
    pub(crate) channel_id: ChannelId,
    channel_name: String,
    started_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    stopped_at: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LiveMeeting {
    pub meeting_id: i64,
    pub guild_id: GuildId,
    pub channel_id: ChannelId,
    pub channel_name: String,
    pub started_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stopped_at: Option<String>,
    pub phase: &'static str,
}

impl MeetingSession {
    fn live(self, phase: &'static str) -> LiveMeeting {
        LiveMeeting {
            meeting_id: self.meeting_id,
            guild_id: self.guild_id,
            channel_id: self.channel_id,
            channel_name: self.channel_name,
            started_at: self.started_at,
            stopped_at: self.stopped_at,
            phase,
        }
    }
}

struct Recording {
    session: MeetingSession,
    flush: Flush,
}

#[derive(Default)]
struct Sessions {
    active: BTreeMap<Room, Recording>,
    processing: BTreeMap<i64, MeetingSession>,
}

pub(crate) struct MeetingManager {
    store: Arc<Store>,
    sessions: Arc<Mutex<Sessions>>,
    finalize: Arc<Finalize>,
    now: fn() -> String,
}

pub(crate) struct Stopped {
    pub(crate) meeting_id: i64,
    pub(crate) done: JoinHandle<Result<()>>,
}

impl MeetingManager {
    pub(crate) fn new(
        store: Arc<Store>,
        finalize: impl Fn(MeetingSession, Vec<Track>) -> BoxFuture<'static, Result<()>>
        + Send
        + Sync
        + 'static,
    ) -> Self {
        Self {
            store,
            finalize: Arc::new(finalize),
            sessions: Arc::default(),
            now: || Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true),
        }
    }

    pub(crate) fn start(
        &self,
        room: Room,
        name: String,
        attendees: Attendees,
        start_capture: impl FnOnce(i64) -> Result<Flush>,
    ) -> Result<i64> {
        let mut sessions = self.sessions.lock().unwrap();
        if let Some(recording) = sessions.active.get(&room) {
            return Ok(recording.session.meeting_id);
        }

        let started_at = (self.now)();
        let (guild, channel) = room;
        let meeting_id = self.store.create_meeting(
            Some(&guild.to_string()),
            Some(&channel.to_string()),
            Some(&name),
            Some(&started_at),
        )?;
        let started = (|| {
            for (user, display_name) in attendees {
                self.store.add_attendee(
                    meeting_id,
                    Some(&user.to_string()),
                    Some(&display_name),
                )?;
            }
            start_capture(meeting_id)
        })();
        let flush = match started {
            Ok(flush) => flush,
            Err(error) => {
                self.store
                    .set_meeting_status(meeting_id, "transcription_failed", None)?;
                return Err(error);
            }
        };
        sessions.active.insert(
            room,
            Recording {
                session: MeetingSession {
                    meeting_id,
                    guild_id: guild,
                    channel_id: channel,
                    channel_name: name,
                    started_at,
                    stopped_at: None,
                },
                flush,
            },
        );
        Ok(meeting_id)
    }

    pub(crate) fn active_channel(&self, guild: GuildId) -> Option<ChannelId> {
        self.sessions
            .lock()
            .unwrap()
            .active
            .keys()
            .find_map(|&(id, channel)| (id == guild).then_some(channel))
    }

    pub(crate) fn is_active(&self, room: Room) -> bool {
        self.sessions.lock().unwrap().active.contains_key(&room)
    }

    pub(crate) fn list_active(&self) -> Vec<MeetingSession> {
        let mut active: Vec<_> = self
            .sessions
            .lock()
            .unwrap()
            .active
            .values()
            .map(|recording| recording.session.clone())
            .collect();
        active.sort_unstable_by_key(|session| session.meeting_id);
        active
    }

    pub(crate) fn live(&self) -> Vec<LiveMeeting> {
        let sessions = self.sessions.lock().unwrap();
        let mut active: Vec<_> = sessions
            .active
            .values()
            .map(|recording| recording.session.clone())
            .collect();
        active.sort_unstable_by_key(|session| session.meeting_id);
        active
            .into_iter()
            .map(|session| session.live("recording"))
            .chain(
                sessions
                    .processing
                    .values()
                    .cloned()
                    .map(|session| session.live("processing")),
            )
            .collect()
    }

    fn take_recording(&self, room: Room, only_meeting: Option<i64>) -> Option<Recording> {
        let mut sessions = self.sessions.lock().unwrap();
        if let Some(id) = only_meeting
            && sessions
                .active
                .get(&room)
                .is_none_or(|rec| rec.session.meeting_id != id)
        {
            return None;
        }
        sessions.active.remove(&room)
    }

    pub(crate) async fn flush_for_shutdown(&self, room: Room) {
        if let Some(recording) = self.take_recording(room, None) {
            // Boot reconciliation makes the recording retryable and keeps its audio.
            (recording.flush)().await;
        }
    }

    pub(crate) async fn stop(
        &self,
        room: Room,
        only_meeting: Option<i64>,
    ) -> Result<Option<Stopped>> {
        let Some(Recording { mut session, flush }) = self.take_recording(room, only_meeting) else {
            return Ok(None);
        };
        let meeting_id = session.meeting_id;
        let tracks = flush().await;
        let stopped_at = (self.now)();
        self.store
            .set_meeting_status(meeting_id, "processing", Some(&stopped_at))?;
        session.stopped_at = Some(stopped_at);
        self.sessions
            .lock()
            .unwrap()
            .processing
            .insert(meeting_id, session.clone());

        let finalize = Arc::clone(&self.finalize);
        let sessions = Arc::clone(&self.sessions);
        let store = Arc::clone(&self.store);
        let done = tokio::spawn(async move {
            let result =
                std::panic::AssertUnwindSafe(async move { finalize(session, tracks).await })
                    .catch_unwind()
                    .await
                    .unwrap_or_else(|_| Err(anyhow!("Meeting finalizer panicked.")));
            if let Err(error) = &result {
                tracing::error!(meeting_id, %error, "meeting finalizer failed");
            }
            if store
                .get_meeting(meeting_id)
                .is_ok_and(|meeting| meeting.is_some_and(|meeting| meeting.status == "processing"))
            {
                let _ = store.set_meeting_status(meeting_id, "transcription_failed", None);
            }
            sessions.lock().unwrap().processing.remove(&meeting_id);
            result
        });
        Ok(Some(Stopped { meeting_id, done }))
    }
}

#[cfg(test)]
mod tests;

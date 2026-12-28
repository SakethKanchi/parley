//! Receive Discord voice and write Parley's per-speaker PCM tracks.

mod capture;
mod heal;

use std::{
    collections::HashMap,
    fmt, io,
    path::PathBuf,
    sync::{Arc, Mutex, PoisonError},
    time::{Duration, Instant},
};

pub use pcm_track::Track;
use songbird::{
    Call, Config, CoreEvent, Songbird,
    driver::{Channels, DecodeConfig, DecodeMode, SampleRate},
    error::JoinError as SongbirdJoinError,
    id::{ChannelId, GuildId},
};
use tokio::{
    sync::{Mutex as AsyncMutex, mpsc, oneshot},
    task::JoinHandle,
    time::{MissedTickBehavior, interval, sleep, timeout, timeout_at},
};

use capture::Receiver;
use heal::HealLimit;

const JOIN_TIMEOUT: Duration = Duration::from_secs(25);
const JOIN_RETRY_DELAY: Duration = Duration::from_millis(250);
const WATCH_INTERVAL: Duration = Duration::from_millis(100);

/// Configure the voice manager before registering it with the Discord client.
pub fn songbird_config() -> Config {
    Config::default()
        .decode_mode(DecodeMode::Decode(DecodeConfig::new(
            Channels::Mono,
            SampleRate::Hz16000,
        )))
        .gateway_timeout(Some(JOIN_TIMEOUT))
}

/// Resolve an eligible speaker's display name in the given voice channel.
pub type People = Arc<dyn Fn(GuildId, ChannelId, u64) -> Option<String> + Send + Sync>;

#[derive(Debug, PartialEq, Eq)]
pub enum CaptureEvent {
    TrackStarted {
        user_id: u64,
        display_name: String,
        start_ms: u64,
    },
    Healed {
        user_id: u64,
    },
    Lost {
        reason: String,
    },
}

#[derive(Debug)]
pub enum JoinError {
    Timeout,
    AlreadyConnected,
    Failed(anyhow::Error),
}

impl fmt::Display for JoinError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Timeout => f.write_str("voice connection timed out"),
            Self::AlreadyConnected => f.write_str("guild already has a voice connection"),
            Self::Failed(error) => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for JoinError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Failed(error) => Some(error.as_ref()),
            _ => None,
        }
    }
}

impl From<SongbirdJoinError> for JoinError {
    fn from(error: SongbirdJoinError) -> Self {
        match error {
            SongbirdJoinError::TimedOut => Self::Timeout,
            error => Self::Failed(error.into()),
        }
    }
}

type Guilds = Arc<Mutex<HashMap<GuildId, GuildCapture>>>;

#[derive(Default)]
struct GuildCapture {
    active: bool,
    heals: HealLimit,
}

struct GuildLease {
    guild: GuildId,
    guilds: Guilds,
}

impl GuildLease {
    fn acquire(guilds: &Guilds, guild: GuildId) -> Result<Self, JoinError> {
        let mut captures = guilds.lock().unwrap_or_else(PoisonError::into_inner);
        let capture = captures.entry(guild).or_default();
        if capture.active {
            return Err(JoinError::AlreadyConnected);
        }
        capture.active = true;
        Ok(Self {
            guild,
            guilds: Arc::clone(guilds),
        })
    }

    fn take_heal(&self, now: Instant) -> bool {
        self.guilds
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get_mut(&self.guild)
            .expect("leased guild")
            .heals
            .take(now)
    }
}

impl Drop for GuildLease {
    fn drop(&mut self) {
        let mut captures = self.guilds.lock().unwrap_or_else(PoisonError::into_inner);
        let capture = captures.get_mut(&self.guild).expect("leased guild");
        if capture.heals.is_empty(Instant::now()) {
            captures.remove(&self.guild);
        } else {
            capture.active = false;
        }
    }
}

/// Owns capture connections across guilds. Create one recorder per process.
pub struct Recorder {
    voice: Arc<Songbird>,
    audio_root: PathBuf,
    people: People,
    guilds: Guilds,
}

impl Recorder {
    /// `audio_root` is the `audio` directory under the application's data directory.
    pub fn new(voice: Arc<Songbird>, audio_root: PathBuf, people: People) -> Self {
        Self {
            voice,
            audio_root,
            people,
            guilds: Arc::default(),
        }
    }

    /// Connect a muted, undeafened recorder before creating a meeting.
    pub async fn connect(&self, guild: GuildId, channel: ChannelId) -> Result<Session, JoinError> {
        let lease = GuildLease::acquire(&self.guilds, guild)?;
        let (events, incoming) = mpsc::unbounded_channel();
        let receiver = Receiver::new(guild, channel, Arc::clone(&self.people), events.clone());
        let (cancel, stopped) = oneshot::channel();
        let (ready, connected) = oneshot::channel();
        let worker = tokio::spawn(
            Connection {
                voice: Arc::clone(&self.voice),
                lease,
                channel,
                call: None,
                receiver: receiver.clone(),
                events,
            }
            .run(ready, stopped),
        );

        connected
            .await
            .map_err(|error| JoinError::Failed(error.into()))??;
        Ok(Session {
            receiver,
            audio_root: self.audio_root.clone(),
            events: Some(incoming),
            cancel,
            worker,
        })
    }
}

/// A recording connection reserved for one guild until finalization.
pub struct Session {
    receiver: Receiver,
    audio_root: PathBuf,
    events: Option<mpsc::UnboundedReceiver<CaptureEvent>>,
    cancel: oneshot::Sender<()>,
    worker: JoinHandle<()>,
}

impl Session {
    /// Start writing tracks after the caller has created the meeting row.
    pub fn start(&mut self, meeting_id: i64) -> io::Result<()> {
        self.receiver
            .start(meeting_id, self.audio_root.join(meeting_id.to_string()))
    }

    /// Take the session's event stream. Call once.
    pub fn events(&mut self) -> mpsc::UnboundedReceiver<CaptureEvent> {
        self.events.take().expect("session events already taken")
    }

    /// Stop accepting frames, flush open files, and leave the call.
    pub async fn finalize(self) -> Vec<Track> {
        let tracks = self.receiver.finish();
        let _ = self.cancel.send(());
        if let Err(error) = self.worker.await {
            tracing::warn!(%error, "voice capture worker stopped");
        }
        tracks
    }
}

struct Connection {
    voice: Arc<Songbird>,
    lease: GuildLease,
    channel: ChannelId,
    call: Option<Arc<AsyncMutex<Call>>>,
    receiver: Receiver,
    events: mpsc::UnboundedSender<CaptureEvent>,
}

impl Connection {
    async fn run(
        mut self,
        ready: oneshot::Sender<Result<(), JoinError>>,
        mut stopped: oneshot::Receiver<()>,
    ) {
        let joined = tokio::select! {
            biased;
            _ = &mut stopped => {
                self.disconnect().await;
                return;
            }
            result = self.join() => result,
        };
        if let Err(error) = joined {
            self.disconnect().await;
            drop(self);
            let _ = ready.send(Err(error));
            return;
        }
        let lost = if ready.send(Ok(())).is_ok() {
            tokio::select! {
                biased;
                _ = &mut stopped => None,
                reason = self.watch() => Some(reason),
            }
        } else {
            None
        };
        self.receiver.close();
        self.disconnect().await;
        if let Some(reason) = lost {
            tracing::warn!(guild_id = %self.lease.guild, channel_id = %self.channel, %reason, "voice capture stopped");
            let _ = self.events.send(CaptureEvent::Lost { reason });
            let _ = stopped.await;
        }
    }

    async fn join(&mut self) -> Result<(), JoinError> {
        let result = timeout(JOIN_TIMEOUT, async {
            let handle = self.voice.get_or_insert(self.lease.guild);
            {
                let mut call = handle.lock().await;
                if call.current_channel().is_some() {
                    return Err(JoinError::AlreadyConnected);
                }
                self.call = Some(Arc::clone(&handle));
                call.mute(true).await?;
                call.deafen(false).await?;
                call.remove_all_global_events();
                for event in [
                    CoreEvent::SpeakingStateUpdate,
                    CoreEvent::ClientDisconnect,
                    CoreEvent::VoiceTick,
                    CoreEvent::DriverDisconnect,
                    CoreEvent::DriverReconnect,
                    CoreEvent::DriverConnect,
                ] {
                    call.add_global_event(event.into(), self.receiver.clone());
                }
            }
            let channel = self.channel;
            retry_dropped_join(|| async {
                let join = handle.lock().await.join(channel).await?;
                join.await
            })
            .await
            .map_err(JoinError::from)
        })
        .await;
        result.unwrap_or(Err(JoinError::Timeout))
    }

    fn managed_call(&self) -> Option<Arc<AsyncMutex<Call>>> {
        let owned = self.call.as_ref()?;
        self.voice
            .get(self.lease.guild)
            .filter(|call| Arc::ptr_eq(call, owned))
    }

    async fn leave(&mut self) -> Result<(), SongbirdJoinError> {
        if self.managed_call().is_some() {
            self.voice.remove(self.lease.guild).await?;
        }
        self.call = None;
        Ok(())
    }

    async fn disconnect(&mut self) {
        if let Err(error) = self.leave().await
            && !matches!(error, SongbirdJoinError::NoCall)
        {
            tracing::warn!(guild_id = %self.lease.guild, %error, "voice disconnect failed");
        }
    }

    async fn watch(&mut self) -> String {
        let mut watchdog = interval(WATCH_INTERVAL);
        watchdog.set_missed_tick_behavior(MissedTickBehavior::Skip);
        let guild = self.lease.guild;
        loop {
            if let Some(deadline) = self.receiver.reconnect_deadline() {
                let _ = timeout_at(deadline.into(), watchdog.tick()).await;
            } else {
                watchdog.tick().await;
            }
            let Some(call) = self.managed_call() else {
                return "voice call disappeared".into();
            };
            if call.lock().await.current_channel() != Some(self.channel) {
                return "recorder left its voice channel".into();
            }

            let now = Instant::now();
            if self.receiver.driver_lost(now) {
                return "Voice disconnected (no reconnect)".into();
            }
            if let Some((meeting_id, user_id)) = self.receiver.stalled_speaker(now)
                && self.lease.take_heal(now)
            {
                tracing::warn!(
                    "heal: meeting={meeting_id} guild={guild} channel={} user={user_id} reported speaking with no decoded audio for 5 s",
                    self.channel,
                );
                self.receiver = self.receiver.reattach();
                if let Err(error) = self.leave().await {
                    return format!("voice heal could not leave the call: {error}");
                }
                if let Err(error) = self.join().await {
                    return format!("voice heal could not rejoin the call: {error}");
                }
                let _ = self.events.send(CaptureEvent::Healed { user_id });
            }
        }
    }
}

async fn retry_dropped_join<T, F>(mut join: impl FnMut() -> F) -> Result<T, SongbirdJoinError>
where
    F: Future<Output = Result<T, SongbirdJoinError>>,
{
    for _ in 0..3 {
        match join().await {
            // A delayed leave update can clear the pending join on this Call.
            Err(SongbirdJoinError::Dropped) => sleep(JOIN_RETRY_DELAY).await,
            result => return result,
        }
    }
    join().await
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroU64;

    use songbird::{
        id::UserId,
        shards::{Shard, VoiceUpdate},
    };

    use super::*;

    struct TestShard(mpsc::UnboundedSender<Option<ChannelId>>);

    #[async_trait::async_trait]
    impl VoiceUpdate for TestShard {
        async fn update_voice_state(
            &self,
            _: GuildId,
            channel: Option<ChannelId>,
            _: bool,
            _: bool,
        ) -> Result<(), SongbirdJoinError> {
            self.0.send(channel).unwrap();
            Ok(())
        }
    }

    #[tokio::test]
    async fn retries_join_cancelled_by_delayed_leave_update() {
        let channel = ChannelId(NonZeroU64::MIN);
        let (tx, mut requests) = mpsc::unbounded_channel();
        let call = AsyncMutex::new(Call::new(
            GuildId(NonZeroU64::MIN),
            Shard::Generic(Arc::new(TestShard(tx))),
            UserId(NonZeroU64::MIN),
        ));
        {
            let mut call = call.lock().await;
            call.leave().await.unwrap();
            call.mute(true).await.unwrap();
            call.deafen(false).await.unwrap();
        }

        let join = retry_dropped_join(|| async {
            let join = call.lock().await.join_gateway(channel).await?;
            join.await
        });
        let gateway = async {
            for _ in 0..3 {
                assert_eq!(requests.recv().await, Some(None));
            }
            for _ in 0..3 {
                assert_eq!(requests.recv().await, Some(Some(channel)));
                call.lock()
                    .await
                    .update_state::<ChannelId>(String::new(), None);
            }
            assert_eq!(requests.recv().await, Some(Some(channel)));
            let mut call = call.lock().await;
            call.update_state("joined".into(), Some(channel));
            call.update_server("voice.invalid".into(), String::new());
        };
        let (result, ()) = timeout(Duration::from_secs(5), async {
            tokio::join!(join, gateway)
        })
        .await
        .unwrap();
        assert_eq!(result.unwrap().channel_id, channel);
        assert!(requests.try_recv().is_err());
    }

    #[test]
    fn songbird_config_decodes_mono_16_khz() {
        assert_eq!(
            songbird_config().decode_mode,
            DecodeMode::Decode(DecodeConfig::new(Channels::Mono, SampleRate::Hz16000))
        );
        assert_eq!(u32::from(SampleRate::Hz16000), pcm_track::SAMPLE_RATE);
    }

    #[test]
    fn reserves_one_session_per_guild_and_keeps_its_heal_budget() {
        let guilds = Guilds::default();
        let guild = std::num::NonZeroU64::MIN.into();
        let other = std::num::NonZeroU64::new(2).unwrap().into();
        let first = GuildLease::acquire(&guilds, guild).unwrap();
        let second = GuildLease::acquire(&guilds, other).unwrap();
        assert!(matches!(
            GuildLease::acquire(&guilds, guild),
            Err(JoinError::AlreadyConnected)
        ));
        let now = Instant::now();
        assert!(first.take_heal(now));
        assert!(first.take_heal(now));
        assert!(first.take_heal(now));
        drop(first);

        let next = GuildLease::acquire(&guilds, guild).unwrap();
        assert!(!next.take_heal(now));
        assert!(second.take_heal(now));
    }
}

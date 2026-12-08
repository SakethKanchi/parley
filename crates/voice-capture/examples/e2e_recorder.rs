#[path = "support/db.rs"]
mod db;

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    env,
    path::PathBuf,
    sync::{Arc, Mutex, OnceLock, PoisonError},
};

use anyhow::{Context as _, Result};
use serenity::{
    all::{
        ApplicationId, ChannelId, ChannelType, Client, Context, EventHandler, GatewayIntents,
        Guild, GuildId, Member, Ready, UnavailableGuild, UserId, VoiceState,
    },
    async_trait,
    cache::Cache,
};
use songbird::{SerenityInit, Songbird};
use tokio::sync::mpsc;
use tracing_subscriber::{filter::Targets, prelude::*};
use voice_capture::{CaptureEvent, Recorder, Session, songbird_config};

use db::Db;

struct Handler {
    bot: Arc<Harness>,
    guilds: Mutex<HashMap<GuildId, mpsc::Sender<()>>>,
}

impl Handler {
    fn changed(&self, cache: Arc<Cache>, guild: GuildId) {
        let mut guilds = self.guilds.lock().unwrap_or_else(PoisonError::into_inner);
        let sender = guilds.entry(guild).or_insert_with(|| {
            let (sender, receiver) = mpsc::channel(1);
            tokio::spawn(Arc::clone(&self.bot).watch(cache, guild, receiver));
            sender
        });
        let _ = sender.try_send(());
    }
}

#[async_trait]
impl EventHandler for Handler {
    async fn ready(&self, _ctx: Context, ready: Ready) {
        println!("Logged in as {}", ready.user.tag());
    }

    async fn guild_create(&self, ctx: Context, guild: Guild, _is_new: Option<bool>) {
        self.changed(ctx.cache, guild.id);
    }

    async fn guild_delete(&self, _ctx: Context, guild: UnavailableGuild, _full: Option<Guild>) {
        if !guild.unavailable {
            self.guilds
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .remove(&guild.id);
        }
    }

    async fn voice_state_update(&self, ctx: Context, _old: Option<VoiceState>, new: VoiceState) {
        if let Some(guild) = new.guild_id
            && new.user_id != ctx.cache.current_user().id
        {
            self.changed(ctx.cache, guild);
        }
    }
}

struct Harness {
    recorder: Recorder,
    speaker_bots: Arc<HashSet<UserId>>,
    db: Db,
}

struct Meeting {
    id: i64,
    channel: ChannelId,
    session: Session,
    events: mpsc::UnboundedReceiver<CaptureEvent>,
}

struct Room {
    name: String,
    attendees: Vec<(UserId, String)>,
}

impl Harness {
    async fn watch(
        self: Arc<Self>,
        cache: Arc<Cache>,
        guild: GuildId,
        mut changes: mpsc::Receiver<()>,
    ) {
        let mut meeting: Option<Meeting> = None;
        loop {
            tokio::select! {
                change = changes.recv() => {
                    if change.is_none() {
                        break;
                    }
                    if let Err(error) = self.reconcile(&cache, guild, &mut meeting).await {
                        tracing::warn!(guild_id = %guild, %error, "voice state change failed");
                    }
                }
                event = async { meeting.as_mut().unwrap().events.recv().await }, if meeting.is_some() => {
                    let active = meeting.as_ref().unwrap();
                    match event {
                        Some(CaptureEvent::Lost { .. }) => {
                            self.stop(guild, meeting.take().unwrap()).await;
                        }
                        Some(event) => self.capture_event(active.id, event),
                        None => self.stop(guild, meeting.take().unwrap()).await,
                    }
                }
            }
        }
        if let Some(active) = meeting {
            self.stop(guild, active).await;
        }
    }

    fn rooms(&self, cache: &Cache, guild: GuildId) -> Option<BTreeMap<ChannelId, Room>> {
        let guild = cache.guild(guild)?;
        let mut rooms = BTreeMap::new();
        for (&user, state) in &guild.voice_states {
            let Some(channel) = state.channel_id.and_then(|id| guild.channels.get(&id)) else {
                continue;
            };
            if channel.kind == ChannelType::Voice
                && let Some(member) = person(&guild, user, channel.id, &self.speaker_bots)
            {
                rooms
                    .entry(channel.id)
                    .or_insert_with(|| Room {
                        name: channel.name.clone(),
                        attendees: Vec::new(),
                    })
                    .attendees
                    .push((user, member.display_name().to_owned()));
            }
        }
        Some(rooms)
    }

    async fn reconcile(
        &self,
        cache: &Cache,
        guild: GuildId,
        meeting: &mut Option<Meeting>,
    ) -> Result<()> {
        let Some(rooms) = self.rooms(cache, guild) else {
            return Ok(());
        };
        if let Some(active) = meeting.as_ref() {
            let count = rooms
                .get(&active.channel)
                .map_or(0, |room| room.attendees.len());
            if count > 1 {
                return Ok(());
            }
            self.stop(guild, meeting.take().unwrap()).await;
        }

        if self.db.auto_join(guild)?
            && let Some((channel, _)) = rooms.into_iter().find(|(_, room)| room.attendees.len() > 1)
        {
            *meeting = Some(self.start(cache, guild, channel).await?);
        }
        Ok(())
    }

    async fn start(&self, cache: &Cache, guild: GuildId, channel: ChannelId) -> Result<Meeting> {
        let mut session = self.recorder.connect(guild.into(), channel.into()).await?;
        let started = (|| {
            let room = self
                .rooms(cache, guild)
                .and_then(|mut rooms| rooms.remove(&channel))
                .context("voice channel emptied during join")?;
            let id = self.db.start(guild, channel, &room.name, &room.attendees)?;
            if let Err(error) = session.start(id) {
                self.db.capture_failed(id)?;
                return Err(error.into());
            }
            Ok(id)
        })();
        match started {
            Ok(id) => {
                let events = session.events();
                tracing::info!(meeting_id = id, guild_id = %guild, channel_id = %channel, "join");
                Ok(Meeting {
                    id,
                    channel,
                    session,
                    events,
                })
            }
            Err(error) => {
                session.finalize().await;
                Err(error)
            }
        }
    }

    fn capture_event(&self, meeting_id: i64, event: CaptureEvent) {
        if let CaptureEvent::TrackStarted {
            user_id,
            display_name,
            ..
        } = event
            && let Err(error) =
                self.db
                    .add_attendee(meeting_id, UserId::new(user_id), &display_name)
        {
            tracing::warn!(meeting_id, user_id, %error, "attendee write failed");
        }
    }

    async fn stop(&self, guild: GuildId, mut meeting: Meeting) {
        meeting.session.finalize().await;
        while let Ok(event) = meeting.events.try_recv() {
            self.capture_event(meeting.id, event);
        }
        if let Err(error) = self.db.stop(meeting.id) {
            tracing::error!(meeting_id = meeting.id, %error, "meeting finalization failed");
        }
        tracing::info!(meeting_id = meeting.id, guild_id = %guild, channel_id = %meeting.channel, "leave");
    }
}

fn person<'a>(
    guild: &'a Guild,
    user: UserId,
    channel: ChannelId,
    speaker_bots: &HashSet<UserId>,
) -> Option<&'a Member> {
    let state = guild.voice_states.get(&user)?;
    if state.channel_id != Some(channel) {
        return None;
    }
    let member = guild.members.get(&user).or(state.member.as_ref())?;
    (!member.user.bot || speaker_bots.contains(&user)).then_some(member)
}

fn parse_speaker_bots(value: &str) -> HashSet<UserId> {
    value
        .split(',')
        .map(str::trim)
        .filter_map(|text| {
            let id = text.parse::<UserId>().ok()?;
            (id.to_string() == text).then_some(id)
        })
        .collect()
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::registry()
        .with(
            tracing_subscriber::fmt::layer()
                .without_time()
                .with_level(false)
                .with_target(false)
                .with_ansi(false)
                .with_writer(std::io::stderr),
        )
        .with(
            Targets::new()
                .with_default(tracing::Level::INFO)
                .with_target("voice_capture", tracing::Level::DEBUG),
        )
        .init();

    let token = env::var("DISCORD_TOKEN").context("DISCORD_TOKEN is required")?;
    let client_id = env::var("DISCORD_CLIENT_ID")
        .context("DISCORD_CLIENT_ID is required")?
        .parse::<ApplicationId>()
        .context("DISCORD_CLIENT_ID must be a Discord application ID")?;
    let data_dir = PathBuf::from(env::var_os("DATA_DIR").context("DATA_DIR is required")?);
    let speaker_bots = Arc::new(parse_speaker_bots(
        &env::var("E2E_SPEAKER_BOT_IDS").unwrap_or_default(),
    ));
    let db = Db::open(&data_dir.join("meetings.db")).context("open existing meetings.db")?;
    let voice = Songbird::serenity_from_config(songbird_config());
    let cache = Arc::<OnceLock<Arc<Cache>>>::default();
    let people = {
        let cache = Arc::clone(&cache);
        let speaker_bots = Arc::clone(&speaker_bots);
        Arc::new(
            move |guild: songbird::id::GuildId, channel: songbird::id::ChannelId, user| {
                let guild = cache.get()?.guild(GuildId::new(guild.0.get()))?;
                let channel = ChannelId::new(channel.0.get());
                person(&guild, UserId::new(user), channel, &speaker_bots)
                    .map(|member| member.display_name().to_owned())
            },
        )
    };
    let bot = Arc::new(Harness {
        recorder: Recorder::new(Arc::clone(&voice), data_dir.join("audio"), people),
        speaker_bots,
        db,
    });
    let mut client = Client::builder(
        token,
        GatewayIntents::GUILDS | GatewayIntents::GUILD_VOICE_STATES,
    )
    .application_id(client_id)
    .event_handler(Handler {
        bot,
        guilds: Mutex::default(),
    })
    .register_songbird_with(voice)
    .await?;
    cache
        .set(Arc::clone(&client.cache))
        .ok()
        .context("recorder cache already set")?;
    client.start().await?;
    Ok(())
}

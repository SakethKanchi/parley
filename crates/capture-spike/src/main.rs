mod capture;
mod db;
mod heal;
mod pcm;

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    env,
    path::PathBuf,
    sync::{Arc, Mutex, PoisonError},
    time::{Duration, Instant},
};

use anyhow::{Context as _, Result, ensure};
use serenity::{
    all::{
        ApplicationId, ChannelId, ChannelType, Client, Context, EventHandler, GatewayIntents,
        Guild, GuildId, Ready, UnavailableGuild, UserId, VoiceState,
    },
    async_trait,
    cache::Cache,
};
use songbird::{
    Config, CoreEvent, SerenityInit, Songbird,
    driver::{DecodeConfig, DecodeMode},
};
use tokio::{
    sync::mpsc,
    time::{MissedTickBehavior, interval, timeout},
};

use crate::{
    capture::{Receiver, person},
    db::Db,
    heal::HealLimit,
};

const JOIN_TIMEOUT: Duration = Duration::from_secs(25);

struct Handler {
    bot: Arc<Recorder>,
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

struct Recorder {
    voice: Arc<Songbird>,
    speaker_bots: Arc<HashSet<UserId>>,
    db: Arc<Db>,
    audio_root: PathBuf,
}

struct Meeting {
    id: i64,
    channel: ChannelId,
    receiver: Receiver,
}

struct Room {
    name: String,
    attendees: Vec<(UserId, String)>,
}

impl Recorder {
    async fn watch(
        self: Arc<Self>,
        cache: Arc<Cache>,
        guild: GuildId,
        mut changes: mpsc::Receiver<()>,
    ) {
        let mut meeting = None;
        let mut heals = HealLimit::default();
        let mut watchdog = interval(Duration::from_millis(100));
        watchdog.set_missed_tick_behavior(MissedTickBehavior::Skip);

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
                _ = watchdog.tick(), if meeting.is_some() => {
                    if let Some(active) = &mut meeting
                        && let Err(error) = self.heal(&cache, guild, active, &mut heals).await
                    {
                        tracing::warn!(guild_id = %guild, %error, "voice capture stopped");
                        if let Some(active) = meeting.take() {
                            self.stop(guild, active).await;
                        }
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
        cache: &Arc<Cache>,
        guild: GuildId,
        meeting: &mut Option<Meeting>,
    ) -> Result<()> {
        let Some(rooms) = self.rooms(cache, guild) else {
            return Ok(());
        };
        if let Some(active) = meeting {
            let count = rooms
                .get(&active.channel)
                .map_or(0, |room| room.attendees.len());
            if !should_auto_leave(count, true) {
                return Ok(());
            }
            if let Some(active) = meeting.take() {
                self.stop(guild, active).await;
            }
        }

        let auto_join = self.db.auto_join(guild)?;
        if let Some((channel, _)) = rooms
            .into_iter()
            .find(|(_, room)| should_auto_join(room.attendees.len(), auto_join, false))
        {
            match self.start(cache, guild, channel).await {
                Ok(active) => *meeting = Some(active),
                Err(error) => {
                    self.disconnect(guild).await;
                    return Err(error);
                }
            }
        }
        Ok(())
    }

    async fn connect(
        &self,
        cache: &Arc<Cache>,
        guild: GuildId,
        channel: ChannelId,
    ) -> Result<Receiver> {
        let receiver = Receiver::new(
            Arc::clone(&self.db),
            Arc::clone(cache),
            guild,
            channel,
            Arc::clone(&self.speaker_bots),
        );
        {
            let call = self.voice.get_or_insert(guild);
            let mut call = call.lock().await;
            call.mute(true).await?;
            call.remove_all_global_events();
            for event in [
                CoreEvent::SpeakingStateUpdate,
                CoreEvent::ClientDisconnect,
                CoreEvent::VoiceTick,
            ] {
                call.add_global_event(event.into(), receiver.clone());
            }
        }
        timeout(JOIN_TIMEOUT, self.voice.join(guild, channel)).await??;
        Ok(receiver)
    }

    async fn start(
        &self,
        cache: &Arc<Cache>,
        guild: GuildId,
        channel: ChannelId,
    ) -> Result<Meeting> {
        let receiver = self.connect(cache, guild, channel).await?;
        let room = self
            .rooms(cache, guild)
            .and_then(|mut rooms| rooms.remove(&channel))
            .context("voice channel emptied during join")?;
        let id = self.db.start(guild, channel, &room.name, &room.attendees)?;
        if let Err(error) = receiver.start(id, self.audio_root.join(id.to_string())) {
            self.db.capture_failed(id)?;
            return Err(error);
        }
        tracing::info!(meeting_id = id, guild_id = %guild, channel_id = %channel, "join");
        Ok(Meeting {
            id,
            channel,
            receiver,
        })
    }

    async fn disconnect(&self, guild: GuildId) {
        if self.voice.get(guild).is_some()
            && let Err(error) = self.voice.remove(guild).await
        {
            tracing::warn!(guild_id = %guild, %error, "voice disconnect failed");
        }
    }

    async fn stop(&self, guild: GuildId, meeting: Meeting) {
        meeting.receiver.stop();
        if let Err(error) = self.db.stop(meeting.id) {
            tracing::error!(meeting_id = meeting.id, %error, "meeting finalization failed");
        }
        self.disconnect(guild).await;
        tracing::info!(meeting_id = meeting.id, guild_id = %guild, channel_id = %meeting.channel, "leave");
    }

    async fn heal(
        &self,
        cache: &Arc<Cache>,
        guild: GuildId,
        meeting: &mut Meeting,
        heals: &mut HealLimit,
    ) -> Result<()> {
        let call = self.voice.get(guild).context("voice call disappeared")?;
        ensure!(
            call.lock().await.current_channel() == Some(meeting.channel.into()),
            "recorder left its voice channel"
        );
        let now = Instant::now();
        if let Some(user) = meeting.receiver.stalled_speaker(now)
            && heals.take(now)
        {
            tracing::warn!(
                "heal: meeting={} guild={} channel={} user={} reported speaking with no decoded audio for 5 s",
                meeting.id,
                guild,
                meeting.channel,
                user,
            );
            meeting.receiver.stop();
            self.voice.remove(guild).await?;
            let receiver = self.connect(cache, guild, meeting.channel).await?;
            receiver.start(meeting.id, self.audio_root.join(meeting.id.to_string()))?;
            meeting.receiver = receiver;
        }
        Ok(())
    }
}

fn should_auto_join(people: usize, auto_join: bool, connected: bool) -> bool {
    auto_join && !connected && people > 1
}

fn should_auto_leave(people: usize, connected: bool) -> bool {
    connected && people <= 1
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
    tracing_subscriber::fmt()
        .without_time()
        .with_level(false)
        .with_target(false)
        .with_ansi(false)
        .with_writer(std::io::stderr)
        .init();

    let token = env::var("DISCORD_TOKEN").context("DISCORD_TOKEN is required")?;
    let client_id = env::var("DISCORD_CLIENT_ID")
        .context("DISCORD_CLIENT_ID is required")?
        .parse::<ApplicationId>()
        .context("DISCORD_CLIENT_ID must be a Discord application ID")?;
    let data_dir = PathBuf::from(env::var_os("DATA_DIR").context("DATA_DIR is required")?);
    let speaker_bots = parse_speaker_bots(&env::var("E2E_SPEAKER_BOT_IDS").unwrap_or_default());
    let db = Db::open(&data_dir.join("meetings.db")).context("open existing meetings.db")?;
    let voice = Songbird::serenity_from_config(
        Config::default().decode_mode(DecodeMode::Decode(DecodeConfig::default())),
    );
    let bot = Arc::new(Recorder {
        voice: Arc::clone(&voice),
        speaker_bots: Arc::new(speaker_bots),
        db: Arc::new(db),
        audio_root: data_dir.join("audio"),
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
    client.start().await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capture::counts_as_person;

    #[test]
    fn auto_join_and_leave_count_humans_and_allowlisted_bots() {
        let speaker_bots = parse_speaker_bots(" 2, , 2, invalid, 003 ");
        assert_eq!(speaker_bots, HashSet::from([UserId::new(2)]));
        let people = [(false, 1), (true, 2), (true, 3)]
            .into_iter()
            .filter(|&(bot, id)| counts_as_person(bot, UserId::new(id), &speaker_bots))
            .count();

        assert_eq!(people, 2);
        assert!(should_auto_join(people, true, false));
        assert!(!should_auto_join(1, true, false));
        assert!(!should_auto_join(people, false, false));
        assert!(!should_auto_join(people, true, true));
        assert!(!should_auto_leave(people, true));
        assert!(should_auto_leave(1, true));
        assert!(should_auto_leave(0, true));
        assert!(!should_auto_leave(0, false));
    }
}

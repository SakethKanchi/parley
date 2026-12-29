use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock, Weak},
};

use anyhow::{Context as _, Result, anyhow};
use futures_util::{FutureExt, future::join_all};
use serde_json::{Map, Value, json};
use serenity::{
    all::{
        ApplicationId, Cache, ChannelId, ChannelType, Context, Event, EventHandler, Guild, GuildId,
        Http, Interaction, Member, PartialGuild, Permissions, RawEventHandler, Ready, UserId,
        VoiceState,
    },
    async_trait,
};
use songbird::Songbird;
use store::{
    Meeting, Store,
    config::{GuildConfig, get_guild_config},
};
use stt_client::{SttConfig, get_stt};
use tokio::sync::{Mutex as AsyncMutex, Notify, RwLock};
use voice_capture::{CaptureEvent, JoinError, Recorder, Session, Track};

use crate::{
    commands::{self, replies},
    controller::{BotConfig, Lifecycle, ReadConfig},
    decisions::{auto_join_allowed, counts_as_person, should_auto_join, should_auto_leave},
    meetings::{Attendees, Flush, MeetingManager, MeetingSession, Room, Stopped},
};

pub(crate) struct GatewayConfig {
    pub(crate) speaker_bots: Arc<HashSet<String>>,
    pub(crate) debug_voice: bool,
    pub(crate) lifecycle: Arc<Mutex<Lifecycle>>,
    pub(crate) http: Arc<Http>,
    pub(crate) whisper_models_dir: PathBuf,
}

pub(crate) struct Bot {
    pub(crate) store: Arc<Store>,
    pub(crate) config: ReadConfig,
    pub(crate) manager: MeetingManager,
    recorder: Recorder,
    cache: Arc<OnceLock<Arc<Cache>>>,
    gateway: GatewayConfig,
    myself: Weak<Self>,
    joining: Mutex<HashMap<GuildId, ChannelId>>,
    join_finished: Notify,
    accepting_joins: RwLock<bool>,
    deployed: AsyncMutex<bool>,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum JoinOutcome {
    StartedOrDuplicate,
    OtherChannel,
    /// Auto-join's conditions stopped holding while it connected.
    NoLongerWanted,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum By {
    Person,
    Automatic,
}

struct Joining<'a> {
    bot: &'a Bot,
    guild: GuildId,
}

impl Drop for Joining<'_> {
    fn drop(&mut self) {
        self.bot.joining.lock().unwrap().remove(&self.guild);
        self.bot.join_finished.notify_waiters();
    }
}

impl Bot {
    pub(crate) fn new(
        store: Arc<Store>,
        audio_root: PathBuf,
        config: ReadConfig,
        voice: Arc<Songbird>,
        gateway: GatewayConfig,
    ) -> Arc<Self> {
        let cache = Arc::<OnceLock<Arc<Cache>>>::default();
        let people = {
            let cache = Arc::clone(&cache);
            let speakers = Arc::clone(&gateway.speaker_bots);
            Arc::new(
                move |guild: songbird::id::GuildId, channel: songbird::id::ChannelId, user| {
                    let guild = cache.get()?.guild(GuildId::new(guild.0.get()))?;
                    person(
                        &guild,
                        ChannelId::new(channel.0.get()),
                        UserId::new(user),
                        &speakers,
                    )
                    .map(|member| member.display_name().to_owned())
                },
            )
        };
        let finalize = {
            let store = Arc::clone(&store);
            let config = Arc::clone(&config);
            let http = Arc::clone(&gateway.http);
            let audio_root = audio_root.clone();
            let whisper_models_dir = gateway.whisper_models_dir.clone();
            move |meeting, tracks: Vec<Track>| {
                let (store, config, http, audio_root, whisper_models_dir) = (
                    Arc::clone(&store),
                    Arc::clone(&config),
                    Arc::clone(&http),
                    audio_root.clone(),
                    whisper_models_dir.clone(),
                );
                async move {
                    finalize(
                        &store,
                        &config(),
                        &http,
                        &audio_root,
                        &whisper_models_dir,
                        meeting,
                        &tracks,
                    )
                    .await
                }
                .boxed()
            }
        };

        Arc::new_cyclic(|myself| Self {
            manager: MeetingManager::new(Arc::clone(&store), finalize),
            store,
            config,
            cache,
            gateway,
            recorder: Recorder::new(voice, audio_root, people),
            myself: myself.clone(),
            joining: Mutex::default(),
            join_finished: Notify::new(),
            accepting_joins: RwLock::new(true),
            deployed: AsyncMutex::new(false),
        })
    }

    pub(crate) fn set_cache(&self, cache: Arc<Cache>) {
        assert!(self.cache.set(cache).is_ok());
    }

    pub(crate) fn cache(&self) -> &Cache {
        self.cache.get().expect("client initialized")
    }

    pub(crate) fn cache_handle(&self) -> Arc<Cache> {
        self.cache.get().expect("client initialized").clone()
    }

    pub(crate) fn validate_setup(
        &self,
        input: &Value,
    ) -> std::result::Result<Map<String, Value>, String> {
        let config = (self.config)();
        setup::validate_setup(
            input,
            &config.summarizers,
            &config.stt(&self.gateway.whisper_models_dir),
        )
    }

    pub(crate) async fn deliver(
        &self,
        meeting: &Meeting,
        cfg: &GuildConfig,
        notes: &summarizers::Notes,
        talktime: &[pipeline::TalkTime],
    ) -> Result<()> {
        let cfg = delivery_config(cfg)?;
        let channel_id = cfg
            .notes_channel_id
            .or_else(|| meeting.channel_id.as_deref().and_then(|id| id.parse().ok()))
            .context("Meeting channel is unavailable.")?;
        let meeting = delivery::Meeting {
            channel_id,
            channel_name: meeting.channel_name.as_deref().unwrap_or("null"),
            started_at: meeting.started_at.as_deref().unwrap_or_default(),
        };
        post_meeting_notes(&self.gateway.http, &meeting, &cfg, notes, talktime).await
    }

    pub(crate) fn member_channel(&self, guild: GuildId, user: UserId) -> Option<ChannelId> {
        self.cache()
            .guild(guild)?
            .voice_states
            .get(&user)?
            .channel_id
    }

    fn attendees(&self, guild: &Guild, channel: ChannelId) -> Attendees {
        guild
            .voice_states
            .keys()
            .filter_map(|&id| {
                person(guild, channel, id, &self.gateway.speaker_bots)
                    .map(|member| (id, member.display_name().to_owned()))
            })
            .collect()
    }

    fn reserve_join(
        &self,
        (guild, channel): Room,
    ) -> std::result::Result<Joining<'_>, JoinOutcome> {
        let mut joining = self.joining.lock().unwrap();
        if let Some(other) = joining
            .get(&guild)
            .copied()
            .or_else(|| self.manager.active_channel(guild))
        {
            return Err(if other == channel {
                JoinOutcome::StartedOrDuplicate
            } else {
                JoinOutcome::OtherChannel
            });
        }
        joining.insert(guild, channel);
        Ok(Joining { bot: self, guild })
    }

    fn people(&self, (guild, channel): Room) -> Option<usize> {
        let guild = self.cache().guild(guild)?;
        Some(
            guild
                .voice_states
                .keys()
                .filter(|&&user| {
                    person(&guild, channel, user, &self.gateway.speaker_bots).is_some()
                })
                .count(),
        )
    }

    fn wants_auto_join(&self, room: Room) -> Result<bool> {
        let cfg = get_guild_config(&self.store, &room.0.to_string())?;
        let auto_join = auto_join_allowed(&cfg, &room.1.to_string());
        Ok(self
            .people(room)
            .is_some_and(|count| should_auto_join(count, auto_join, false)))
    }

    pub(crate) async fn join(&self, room: Room) -> Result<JoinOutcome> {
        self.join_by(room, By::Person).await
    }

    async fn join_by(&self, room: Room, by: By) -> Result<JoinOutcome> {
        let (guild, channel) = room;
        let (_accepting, _joining) = loop {
            let finished = self.join_finished.notified();
            let accepting = self.accepting_joins.read().await;
            if !*accepting {
                return Ok(JoinOutcome::StartedOrDuplicate);
            }
            match self.reserve_join(room) {
                Ok(joining) => break (accepting, joining),
                // The pending join may be an auto-join that gives up, so a person waits for it.
                Err(JoinOutcome::StartedOrDuplicate)
                    if by == By::Person && !self.manager.is_active(room) =>
                {
                    drop(accepting);
                    if self.joining.lock().unwrap().contains_key(&guild) {
                        finished.await;
                    }
                }
                Err(outcome) => return Ok(outcome),
            }
        };
        let permissions = {
            let bot = self.cache().current_user().id;
            let guild = self.cache().guild(guild).context("Guild is unavailable.")?;
            let channel = guild
                .channels
                .get(&channel)
                .context("Voice channel is unavailable.")?;
            guild
                .members
                .get(&bot)
                .or_else(|| guild.voice_states.get(&bot)?.member.as_ref())
                .map_or_else(Permissions::empty, |member| {
                    guild.user_permissions_in(channel, member)
                })
        };
        for (permission, name) in [
            (Permissions::CONNECT, "Connect"),
            (Permissions::SPEAK, "Speak"),
        ] {
            if !permissions.contains(permission) {
                return Err(anyhow!(replies::voice_permission(name)));
            }
        }

        if self.gateway.debug_voice {
            tracing::info!(%guild, %channel, "[join] connecting to voice");
        }
        let mut session = match self.recorder.connect(guild.into(), channel.into()).await {
            Ok(session) => Some(session),
            Err(JoinError::AlreadyConnected) => return Ok(JoinOutcome::OtherChannel),
            Err(error) => return Err(anyhow!(replies::voice_connection_error(&error))),
        };
        let result = self.begin(room, by, |id| {
            let connected = session.as_mut().expect("connected session");
            connected.start(id)?;
            let capture = session.take().expect("connected session");
            Ok(self.capture(room, id, capture))
        });
        if let Some(unused) = session {
            unused.finalize().await;
        }
        if result?.is_none() {
            tracing::info!(%guild, %channel, "[join] auto-join no longer wanted");
            return Ok(JoinOutcome::NoLongerWanted);
        }
        self.update_nickname(guild);
        Ok(JoinOutcome::StartedOrDuplicate)
    }

    /// Create the meeting for a connected recorder, or `None` if auto-join no longer applies.
    fn begin(
        &self,
        room: Room,
        by: By,
        start_capture: impl FnOnce(i64) -> Result<Flush>,
    ) -> Result<Option<i64>> {
        let (guild, channel) = room;
        let (name, attendees) = self
            .cache()
            .guild(guild)
            .and_then(|guild| {
                let name = guild.channels.get(&channel)?.name.clone();
                Some((name, self.attendees(&guild, channel)))
            })
            .context("Voice channel is unavailable.")?;
        let count = attendees.len();
        let id = match by {
            By::Person => Some(
                self.manager
                    .start(room, name.clone(), attendees, start_capture)?,
            ),
            By::Automatic => self.manager.auto_start(
                room,
                name.clone(),
                attendees,
                || self.wants_auto_join(room),
                start_capture,
            )?,
        };
        if let Some(id) = id {
            tracing::info!("[meeting] Started #{id} in {name} with {count} attendee(s)");
        }
        Ok(id)
    }

    fn capture(&self, room: Room, id: i64, mut capture: Session) -> Flush {
        let mut events = capture.events();
        let bot = self.myself.clone();
        let store = Arc::clone(&self.store);
        let debug_voice = self.gateway.debug_voice;
        let worker = tokio::spawn(async move {
            while let Some(event) = events.recv().await {
                match event {
                    CaptureEvent::TrackStarted {
                        user_id,
                        display_name,
                        ..
                    } => {
                        if let Err(error) =
                            store.add_attendee(id, Some(&user_id.to_string()), Some(&display_name))
                        {
                            tracing::warn!(meeting_id = id, user_id, %error, "attendee write failed");
                        }
                    }
                    CaptureEvent::Healed { user_id } => {
                        if debug_voice {
                            tracing::info!(meeting_id = id, user_id, "[voice] capture reconnected");
                        }
                    }
                    CaptureEvent::Lost { reason } => {
                        tracing::warn!(meeting_id = id, %reason, "voice lost, finalizing meeting");
                        if let Some(bot) = bot.upgrade() {
                            tokio::spawn(async move {
                                if let Err(error) = bot.auto_stop(room, id).await {
                                    tracing::error!(meeting_id = id, %error, "failed to finalize lost connection");
                                }
                            });
                        }
                    }
                }
            }
        });
        Box::new(move || {
            async move {
                let tracks = capture.finalize().await;
                if let Err(error) = worker.await {
                    tracing::warn!(meeting_id = id, %error, "capture event listener stopped");
                }
                tracks
            }
            .boxed()
        })
    }

    fn update_nickname(&self, guild: GuildId) {
        let bot = self.myself.clone();
        tokio::spawn(async move {
            if let Some(bot) = bot.upgrade() {
                bot.set_nickname(guild).await;
            }
        });
    }

    async fn set_nickname(&self, guild: GuildId) {
        let name = self
            .manager
            .active_channel(guild)
            .map(|_| "[REC] Meeting Bot");
        if let Err(error) = guild.edit_nickname(&self.gateway.http, name).await {
            tracing::warn!(%guild, %error, "Nickname change failed");
        }
    }

    /// Stop for a person: auto-join stays off in the room until the meeting is over.
    pub(crate) async fn stop(
        &self,
        room: Room,
        only_meeting: Option<i64>,
    ) -> Result<Option<Stopped>> {
        let _accepting = self.accepting_joins.read().await;
        self.stop_recording(room, only_meeting, By::Person).await
    }

    async fn auto_stop(&self, room: Room, meeting_id: i64) -> Result<Option<Stopped>> {
        let _accepting = self.accepting_joins.read().await;
        self.stop_recording(room, Some(meeting_id), By::Automatic)
            .await
    }

    async fn stop_recording(
        &self,
        room: Room,
        only_meeting: Option<i64>,
        by: By,
    ) -> Result<Option<Stopped>> {
        let stopped = match by {
            By::Person => {
                self.manager
                    .stop_and_hold(room, only_meeting, || self.people(room))
                    .await?
            }
            By::Automatic => self.manager.stop(room, only_meeting).await?,
        };
        if stopped.is_some() {
            tracing::info!(
                "[meeting] Stopping meeting in guild:{} channel:{}",
                room.0,
                room.1
            );
            self.update_nickname(room.0);
        }
        Ok(stopped)
    }

    pub(crate) async fn stop_all(&self, finalize: bool) {
        let mut accepting = self.accepting_joins.write().await;
        *accepting = false;
        let active = self.manager.list_active();
        join_all(active.into_iter().map(|meeting| async move {
            let room = (meeting.guild_id, meeting.channel_id);
            if finalize {
                if let Err(error) = self.stop_recording(room, Some(meeting.meeting_id), By::Automatic).await {
                    tracing::error!(meeting_id = meeting.meeting_id, %error, "failed to stop recording");
                }
            } else {
                self.manager.flush_for_shutdown(room).await;
                self.set_nickname(meeting.guild_id).await;
            }
        })).await;
    }

    async fn deploy_guild(&self, guild: GuildId) -> Result<()> {
        let custom = self.store.list_custom_commands(&guild.to_string())?;
        self.gateway
            .http
            .create_guild_commands(guild, &commands::guild_commands_json(&custom))
            .await?;
        tracing::info!(%guild, "Registered commands in guild");
        Ok(())
    }

    pub(crate) async fn redeploy_guild(&self, guild: GuildId) -> Result<()> {
        // Serialize bulk overwrites so an older snapshot cannot replace a newer one.
        let _deployed = self.deployed.lock().await;
        self.deploy_guild(guild).await
    }

    async fn register_guild(&self, guild: GuildId, name: Option<&str>) {
        if let Err(error) = self.store.upsert_guild(&guild.to_string(), name) {
            tracing::error!(%guild, %error, "guild upsert failed");
        }
        if let Err(error) = self.deploy_guild(guild).await {
            tracing::error!(%guild, %error, "guild command deployment failed");
        }
    }

    async fn deploy_initial(&self, ctx: &Context, deployed: &mut bool) {
        if *deployed {
            return;
        }
        *deployed = true;
        if let Err(error) = self
            .gateway
            .http
            .create_global_commands(&Vec::<Value>::new())
            .await
        {
            tracing::error!(%error, "clear global commands failed");
        }
        for id in ctx.cache.guilds() {
            let name = ctx.cache.guild(id).map(|guild| guild.name.clone());
            self.register_guild(id, name.as_deref()).await;
        }
    }

    async fn voice_changed(&self, old: Option<VoiceState>, new: VoiceState) -> Result<()> {
        let Some(guild) = new.guild_id else {
            return Ok(());
        };
        let old_channel = old.and_then(|state| state.channel_id);
        for channel in voice_channels_to_check(old_channel, new.channel_id) {
            let room = (guild, channel);
            {
                let Some(guild) = self.cache().guild(guild) else {
                    return Ok(());
                };
                if guild
                    .channels
                    .get(&channel)
                    .is_none_or(|channel| channel.kind != ChannelType::Voice)
                {
                    continue;
                }
            }
            let Some(state) = self.manager.observe(room, || self.people(room)) else {
                return Ok(());
            };
            let (count, connected, held) = (state.people, state.meeting_id.is_some(), state.held);
            let cfg = get_guild_config(&self.store, &guild.to_string())?;
            let auto_join = auto_join_allowed(&cfg, &channel.to_string());
            if self.gateway.debug_voice {
                tracing::info!(%guild, %channel, user = %new.user_id, ?old_channel, new_channel = ?new.channel_id, count, connected, held, auto_join, "[vSU]");
            }
            if !held && should_auto_join(count, auto_join, connected) {
                self.join_by(room, By::Automatic).await?;
            } else if let Some(id) = state.meeting_id
                && should_auto_leave(count, connected)
            {
                self.auto_stop(room, id).await?;
            }
        }
        Ok(())
    }
}

fn voice_channels_to_check(
    old: Option<ChannelId>,
    new: Option<ChannelId>,
) -> impl Iterator<Item = ChannelId> {
    [old.filter(|_| old != new), new].into_iter().flatten()
}

pub(crate) fn discord_http(token: &str, application_id: ApplicationId) -> Arc<Http> {
    let http = Http::new(token);
    http.set_application_id(application_id);
    Arc::new(http)
}

fn person<'a>(
    guild: &'a Guild,
    channel: ChannelId,
    user: UserId,
    speakers: &HashSet<String>,
) -> Option<&'a Member> {
    let state = guild.voice_states.get(&user)?;
    if state.channel_id != Some(channel) {
        return None;
    }
    let member = guild.members.get(&user).or(state.member.as_ref())?;
    (!member.user.bot || counts_as_person(true, &user.to_string(), speakers)).then_some(member)
}

#[async_trait]
impl EventHandler for Bot {
    async fn ready(&self, ctx: Context, _ready: Ready) {
        if !*self.accepting_joins.read().await {
            ctx.shard.shutdown_clean();
            return;
        }
        if ctx.cache.unavailable_guilds().iter().next().is_none() {
            self.cache_ready(ctx, Vec::new()).await;
        } else {
            let bot = self.myself.clone();
            tokio::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_secs(15)).await;
                if let Some(bot) = bot.upgrade() {
                    bot.cache_ready(ctx, Vec::new()).await;
                }
            });
        }
    }

    async fn cache_ready(&self, ctx: Context, _guilds: Vec<GuildId>) {
        if !*self.accepting_joins.read().await {
            return;
        }
        let mut deployed = self.deployed.lock().await;
        if *deployed {
            return;
        }
        let (user_id, tag) = {
            let user = ctx.cache.current_user();
            (user.id, user.tag())
        };
        {
            let mut lifecycle = self.gateway.lifecycle.lock().unwrap();
            if lifecycle.state != "starting" {
                return;
            }
            println!("Logged in as {tag}");
            lifecycle.state = "ready";
            lifecycle.user = Some(json!({"tag": tag, "id": user_id}));
        }
        self.deploy_initial(&ctx, &mut deployed).await;
    }

    async fn guild_create(&self, _ctx: Context, guild: Guild, is_new: Option<bool>) {
        if !*self.accepting_joins.read().await {
            return;
        }
        let deployed = self.deployed.lock().await;
        if *deployed {
            if is_new == Some(true) {
                self.register_guild(guild.id, Some(&guild.name)).await;
            } else if let Err(error) = self
                .store
                .upsert_guild(&guild.id.to_string(), Some(&guild.name))
            {
                tracing::error!(guild = %guild.id, %error, "guild upsert failed");
            }
        }
    }

    async fn guild_update(&self, _ctx: Context, _old: Option<Guild>, guild: PartialGuild) {
        if let Err(error) = self
            .store
            .upsert_guild(&guild.id.to_string(), Some(&guild.name))
        {
            tracing::error!(guild = %guild.id, %error, "guild upsert failed");
        }
    }

    async fn voice_state_update(&self, _ctx: Context, old: Option<VoiceState>, new: VoiceState) {
        if let Err(error) = self.voice_changed(old, new).await {
            tracing::error!(%error, "voice state update failed");
        }
    }

    async fn interaction_create(&self, ctx: Context, interaction: Interaction) {
        let accepting = *self.accepting_joins.read().await;
        if accepting {
            commands::handle(self, &ctx.http, interaction).await;
        }
    }
}

pub(crate) struct VoiceDebug;

#[async_trait]
impl RawEventHandler for VoiceDebug {
    async fn raw_event(&self, _ctx: Context, event: Event) {
        match event {
            Event::VoiceStateUpdate(event) => {
                let state = event.voice_state;
                tracing::info!(guild = ?state.guild_id, channel = ?state.channel_id, user = %state.user_id, "[gateway] VOICE_STATE_UPDATE");
            }
            Event::VoiceServerUpdate(event) => {
                tracing::info!(guild = ?event.guild_id, "[gateway] VOICE_SERVER_UPDATE");
            }
            _ => {}
        }
    }
}

fn delivery_config(cfg: &GuildConfig) -> Result<delivery::DeliveryConfig> {
    let notes_channel_id = cfg
        .notes_channel_id
        .as_deref()
        .filter(|id| !id.is_empty())
        .map(|id| {
            id.parse().map_err(|_| {
                anyhow!("Notes channel {id} is unreachable (deleted or missing access).")
            })
        })
        .transpose()?;
    Ok(delivery::DeliveryConfig {
        notes_channel_id,
        use_thread: cfg.use_thread.unwrap_or_default(),
    })
}

async fn post_meeting_notes(
    http: &Http,
    meeting: &delivery::Meeting<'_>,
    cfg: &delivery::DeliveryConfig,
    notes: &summarizers::Notes,
    talktime: &[pipeline::TalkTime],
) -> Result<()> {
    let notes = serde_json::to_value(notes)?;
    let talktime = talktime
        .iter()
        .map(serde_json::to_value)
        .collect::<serde_json::Result<Vec<_>>>()?;
    delivery::post_notes(http, meeting, cfg, &notes, &talktime).await?;
    Ok(())
}

async fn finalize(
    store: &Store,
    config: &BotConfig,
    http: &Arc<Http>,
    audio_root: &Path,
    whisper_models_dir: &Path,
    session: MeetingSession,
    tracks: &[Track],
) -> Result<()> {
    let id = session.meeting_id;
    let meeting = store.get_meeting(id)?.context("Meeting not found.")?;
    let cfg = get_guild_config(store, &session.guild_id.to_string())?;
    let notes_channel = cfg.notes_channel_id.as_deref().filter(|id| !id.is_empty());
    let stt_cfg = SttConfig {
        stt_provider: cfg.stt_provider.as_deref(),
        stt_model: cfg.stt_model.as_deref(),
        whisper_model: cfg.whisper_model.as_deref(),
    };
    let transcriber = get_stt(&stt_cfg, &config.stt(whisper_models_dir));
    let deliver: &pipeline::Delivery<'_> = &|notes, talktime, _meta| {
        let http = Arc::clone(http);
        let channel_name = meeting.channel_name.as_deref().unwrap_or("null").to_owned();
        let started_at = meeting.started_at.as_deref().unwrap_or_default().to_owned();
        let delivery_cfg = delivery_config(&cfg);
        async move {
            let meeting = delivery::Meeting {
                channel_id: session.channel_id,
                channel_name: &channel_name,
                started_at: &started_at,
            };
            let delivery_cfg =
                delivery_cfg.map_err(|error| pipeline::Error::new(error.to_string()))?;
            post_meeting_notes(&http, &meeting, &delivery_cfg, notes, talktime)
                .await
                .map_err(|error| pipeline::Error::new(error.to_string()))
        }
        .boxed()
    };

    let result = pipeline::process_meeting(
        store,
        id,
        pipeline::ProcessOptions {
            tracks,
            cfg: &cfg,
            env: &config.summarizers,
            transcriber: transcriber.as_deref(),
            summarizer: None,
            deliver: Some(deliver),
        },
    )
    .await;
    match result {
        Ok(result) => {
            if result.complete {
                let _ = tokio::fs::remove_dir_all(audio_root.join(id.to_string())).await;
            }
            if result.empty {
                store.delete_meeting(id)?;
            } else if let Some(error) = result.delivery_error {
                send_notice(
                    http,
                    session.channel_id,
                    replies::delivery_failed(id, &error),
                )
                .await;
            }
        }
        Err(error) => {
            tracing::error!(meeting_id = id, %error, "Meeting failed");
            let reason = error
                .user_message
                .as_deref()
                .filter(|text| !text.is_empty())
                .unwrap_or(&error.message);
            let target = notes_channel
                .map(str::parse)
                .unwrap_or(Ok(session.channel_id));
            if let Ok(channel) = target {
                send_notice(http, channel, replies::meeting_failed(id, reason)).await;
            }
        }
    }
    Ok(())
}

async fn send_notice(http: &Http, channel: ChannelId, message: String) {
    if http.get_channel(channel).await.is_ok() {
        let _ = channel
            .send_message(http, delivery::notes_message(message))
            .await;
    }
}

#[cfg(test)]
mod tests;

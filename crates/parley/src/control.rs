use std::{
    path::PathBuf,
    sync::{Arc, RwLock},
};

use async_trait::async_trait;
use discord_bot::{BotConfig, BotController, Credentials};
use serde_json::{Value, json};
use serenity::all::{ChannelId, ChannelType, GuildId};
use store::{Meeting, Store, config::GuildConfig, secrets::Settings};
use stt_client::SidecarController;
use web_api::{BotControl, Channel, Env, LiveMeeting, SidecarControl, VoiceMember};

pub(crate) struct Bot {
    controller: BotController,
    env: Arc<RwLock<Env>>,
}

impl Bot {
    pub(crate) fn new(store: Arc<Store>, data_dir: PathBuf, env: Arc<RwLock<Env>>) -> Self {
        let controller = BotController::new(store, data_dir, {
            let env = env.clone();
            move || {
                let current = env.read().unwrap();
                BotConfig {
                    summarizers: current.summarizers.clone(),
                    stt_url: Some(current.settings.stt_url.clone()),
                    command_webhook_secret: current.settings.command_webhook_secret().to_owned(),
                }
            }
        });
        Self { controller, env }
    }

    fn credentials(&self) -> Option<Credentials> {
        let env = self.env.read().unwrap();
        let settings = &env.settings;
        has_credentials(settings).then(|| Credentials {
            token: settings.discord_token().to_owned(),
            client_id: settings.discord_client_id.clone(),
        })
    }

    fn channels(&self, guild_id: &str, kind: ChannelType) -> Vec<Channel> {
        let (Some(cache), Ok(guild_id)) = (self.controller.cache(), guild_id.parse::<GuildId>())
        else {
            return Vec::new();
        };
        let Some(guild) = cache.guild(guild_id) else {
            return Vec::new();
        };
        guild
            .channels
            .values()
            .filter(|channel| channel.kind == kind)
            .map(|channel| Channel {
                id: channel.id.to_string(),
                name: channel.name.clone(),
            })
            .collect()
    }

    pub(crate) async fn shutdown(&self) {
        self.controller.shutdown().await;
    }
}

pub(crate) fn has_credentials(settings: &Settings) -> bool {
    !settings.discord_token().is_empty() && !settings.discord_client_id.is_empty()
}

#[async_trait]
impl BotControl for Bot {
    fn status(&self) -> Value {
        let mut status = self.controller.status();
        status["hasCreds"] = has_credentials(&self.env.read().unwrap().settings).into();
        status
    }

    async fn start(&self) -> Result<Value, String> {
        Ok(self.controller.start(|| self.credentials()).await)
    }

    async fn restart(&self) -> Result<Value, String> {
        Ok(self.controller.restart(|| self.credentials()).await)
    }

    async fn stop(&self) -> Result<Value, String> {
        self.controller.stop().await;
        Ok(json!({"ok": true}))
    }

    fn live_meetings(&self) -> Vec<LiveMeeting> {
        self.controller
            .live_meetings()
            .into_iter()
            .map(|meeting| LiveMeeting {
                meeting_id: meeting.meeting_id,
                guild_id: meeting.guild_id.to_string(),
                channel_id: meeting.channel_id.to_string(),
                channel_name: meeting.channel_name,
                started_at: meeting.started_at,
                stopped_at: meeting.stopped_at,
                phase: meeting.phase.into(),
            })
            .collect()
    }

    async fn deploy_commands(&self, guild_id: &str) -> Result<(), String> {
        self.controller.deploy_commands(guild_id).await
    }

    async fn stop_meeting(
        &self,
        guild_id: &str,
        channel_id: &str,
        meeting_id: Option<i64>,
    ) -> Result<Value, String> {
        self.controller
            .stop_meeting(guild_id, channel_id, meeting_id)
            .await
            .map_err(|error| error.to_string())
    }

    fn guilds(&self) -> Vec<Channel> {
        let Some(cache) = self.controller.cache() else {
            return Vec::new();
        };
        cache
            .guilds()
            .into_iter()
            .map(|id| Channel {
                id: id.to_string(),
                name: cache
                    .guild(id)
                    .map(|guild| guild.name.clone())
                    .unwrap_or_default(),
            })
            .collect()
    }

    fn text_channels(&self, guild_id: &str) -> Vec<Channel> {
        self.channels(guild_id, ChannelType::Text)
    }

    fn voice_channels(&self, guild_id: &str) -> Vec<Channel> {
        self.channels(guild_id, ChannelType::Voice)
    }

    fn voice_members(&self, guild_id: &str, channel_id: &str) -> Vec<VoiceMember> {
        let (Some(cache), Ok(guild_id), Ok(channel_id)) = (
            self.controller.cache(),
            guild_id.parse::<GuildId>(),
            channel_id.parse::<ChannelId>(),
        ) else {
            return Vec::new();
        };
        let Some(guild) = cache.guild(guild_id) else {
            return Vec::new();
        };
        guild
            .voice_states
            .values()
            .filter(|state| state.channel_id == Some(channel_id))
            .filter_map(|state| guild.members.get(&state.user_id).or(state.member.as_ref()))
            .map(|member| VoiceMember {
                id: member.user.id.to_string(),
                display_name: member.display_name().to_owned(),
                bot: member.user.bot,
            })
            .collect()
    }

    async fn deliver(
        &self,
        meeting: &Meeting,
        cfg: &GuildConfig,
        notes: &summarizers::Notes,
        talktime: &[pipeline::TalkTime],
    ) -> Result<(), String> {
        self.controller
            .deliver(meeting, cfg, notes, talktime)
            .await
            .map_err(|error| error.to_string())
    }
}

pub(crate) struct Sidecar(pub(crate) Arc<SidecarController>);

#[async_trait]
impl SidecarControl for Sidecar {
    fn status(&self) -> Value {
        self.0.status()
    }

    fn managed(&self) -> bool {
        self.0.managed()
    }

    async fn set_url(&self, url: &str) -> Result<(), String> {
        self.0.set_url(url).await
    }

    async fn start(&self) -> Result<Value, String> {
        Ok(sidecar_result(self.0.start().await))
    }

    async fn stop(&self) -> Result<Value, String> {
        Ok(sidecar_result(self.0.stop().await))
    }

    async fn restart(&self) -> Result<Value, String> {
        Ok(sidecar_result(self.0.restart().await))
    }

    async fn lease(&self) -> Result<Box<dyn Send + Sync>, String> {
        let lease = self.0.acquire().await.map_err(|error| error.to_string())?;
        Ok(Box::new(lease))
    }
}

fn sidecar_result(result: Result<Value, String>) -> Value {
    match result {
        Ok(result) => result,
        Err(error) => json!({"ok": false, "error": error}),
    }
}

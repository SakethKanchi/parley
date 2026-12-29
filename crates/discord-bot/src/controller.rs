use std::{
    collections::HashSet,
    num::NonZeroU64,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use anyhow::{Result, anyhow};
use serde_json::{Value, json};
use serenity::all::{
    ApplicationId, Cache, ChannelId, Client, GatewayIntents, GuildId, ShardId, ShardManager,
};
use serenity::{gateway::GatewayError, http::HttpError};
use songbird::{SerenityInit, Songbird};
use store::{Meeting, Store, config::GuildConfig};
use stt_client::SttEnv;
use summarizers::Env;
use tokio::{runtime::Handle, sync::Mutex as AsyncMutex, task::JoinHandle};
use voice_capture::songbird_config;

use crate::{
    decisions::parse_speaker_bot_ids,
    gateway::{Bot, GatewayConfig, VoiceDebug, discord_http},
    meetings::LiveMeeting,
};

pub(crate) const INTENTS: GatewayIntents =
    GatewayIntents::GUILDS.union(GatewayIntents::GUILD_VOICE_STATES);

#[derive(Default)]
pub struct BotConfig {
    pub summarizers: Env,
    pub stt_url: Option<String>,
    pub command_webhook_secret: String,
}

pub(crate) type ReadConfig = Arc<dyn Fn() -> BotConfig + Send + Sync>;

impl BotConfig {
    pub(crate) fn stt<'a>(&'a self, whisper_models_dir: &'a Path) -> SttEnv<'a> {
        SttEnv {
            stt_url: self.stt_url.as_deref(),
            openai_base_url: Some(&self.summarizers.openai.base_url),
            openai_api_key: self.summarizers.openai.api_key.as_deref(),
            whisper_models_dir: Some(whisper_models_dir),
        }
    }
}

pub struct Credentials {
    pub token: String,
    pub client_id: String,
}

impl Credentials {
    fn validate(&self) -> Result<()> {
        let missing: Vec<_> = [
            ("DISCORD_TOKEN", &self.token),
            ("DISCORD_CLIENT_ID", &self.client_id),
        ]
        .into_iter()
        .filter(|(_, value)| setup::javascript::js_trim(value).is_empty())
        .map(|(key, _)| key)
        .collect();
        anyhow::ensure!(
            missing.is_empty(),
            "Missing or empty required env: {}",
            missing.join(", ")
        );
        Ok(())
    }
}

struct Running {
    bot: Arc<Bot>,
    shards: Arc<ShardManager>,
    gateway: JoinHandle<()>,
    runtime: Handle,
}

impl Running {
    async fn shutdown(self, finalize: bool) {
        self.bot.stop_all(finalize).await;
        self.gateway.abort();
        let _ = self.gateway.await;
        if self.shards.has(ShardId(0)).await {
            self.shards.shutdown_all().await;
        } else {
            // shutdown_all returns immediately if the queued shard has not started.
            self.shards.shutdown(ShardId(0), 1000).await;
        }
    }
}

pub(crate) struct Lifecycle {
    pub(crate) state: &'static str,
    pub(crate) error: Option<String>,
    pub(crate) user: Option<Value>,
    pub(crate) has_creds: bool,
}

pub struct BotController {
    store: Arc<Store>,
    data_dir: PathBuf,
    config: ReadConfig,
    lifecycle: Arc<Mutex<Lifecycle>>,
    transition: AsyncMutex<()>,
    running: Mutex<Option<Running>>,
    speaker_bots: Arc<HashSet<String>>,
    debug_voice: bool,
}

impl BotController {
    pub fn new(
        store: Arc<Store>,
        data_dir: PathBuf,
        config: impl Fn() -> BotConfig + Send + Sync + 'static,
    ) -> Self {
        Self {
            store,
            data_dir,
            config: Arc::new(config),
            lifecycle: Arc::new(Mutex::new(Lifecycle {
                state: "stopped",
                error: None,
                user: None,
                has_creds: false,
            })),
            transition: AsyncMutex::new(()),
            running: Mutex::new(None),
            speaker_bots: Arc::new(parse_speaker_bot_ids(
                std::env::var("E2E_SPEAKER_BOT_IDS").ok().as_deref(),
            )),
            debug_voice: std::env::var("DEBUG_VOICE").is_ok_and(|value| value == "1"),
        }
    }

    pub async fn start(&self, credentials: impl FnOnce() -> Option<Credentials>) -> Value {
        let _transition = self.transition.lock().await;
        self.start_locked(credentials()).await
    }

    async fn start_locked(&self, credentials: Option<Credentials>) -> Value {
        let state = {
            let mut lifecycle = self.lifecycle.lock().unwrap();
            lifecycle.has_creds = credentials
                .as_ref()
                .is_some_and(|creds| !creds.token.is_empty() && !creds.client_id.is_empty());
            lifecycle.state
        };
        if matches!(state, "starting" | "ready") {
            return json!({"ok": true, "state": state});
        }
        if self.bot().is_some() {
            self.stop_locked(true).await;
        }
        let Some(credentials) =
            credentials.filter(|creds| !creds.token.is_empty() && !creds.client_id.is_empty())
        else {
            let error = "Discord credentials are not set.";
            let mut lifecycle = self.lifecycle.lock().unwrap();
            lifecycle.state = "stopped";
            lifecycle.error = Some(error.into());
            return json!({"ok": false, "error": error});
        };
        {
            let mut lifecycle = self.lifecycle.lock().unwrap();
            lifecycle.state = "starting";
            lifecycle.error = None;
        }
        match self.connect(credentials).await {
            Ok(running) => {
                *self.running.lock().unwrap() = Some(running);
                json!({"ok": true, "state": "starting"})
            }
            Err(error) => {
                let error = error.to_string();
                let mut lifecycle = self.lifecycle.lock().unwrap();
                lifecycle.state = "error";
                lifecycle.error = Some(error.clone());
                json!({"ok": false, "error": error})
            }
        }
    }

    async fn connect(&self, credentials: Credentials) -> Result<Running> {
        credentials.validate()?;
        let application_id: ApplicationId = credentials
            .client_id
            .parse()
            .map_err(|_| anyhow!("DISCORD_CLIENT_ID must be a valid Discord application ID."))?;
        let voice = Songbird::serenity_from_config(songbird_config());
        let bot = Bot::new(
            Arc::clone(&self.store),
            self.data_dir.join("audio"),
            Arc::clone(&self.config),
            Arc::clone(&voice),
            GatewayConfig {
                speaker_bots: Arc::clone(&self.speaker_bots),
                lifecycle: Arc::clone(&self.lifecycle),
                http: discord_http(&credentials.token, application_id),
                debug_voice: self.debug_voice,
                whisper_models_dir: stt_client::whisper_models_dir(&self.data_dir),
            },
        );
        let mut builder = Client::builder(&credentials.token, INTENTS)
            .application_id(application_id)
            .event_handler_arc(Arc::clone(&bot))
            .register_songbird_with(voice);
        if self.debug_voice {
            builder = builder.raw_event_handler(VoiceDebug);
        }
        let mut client = builder.await?;
        bot.set_cache(Arc::clone(&client.cache));
        let shards = Arc::clone(&client.shard_manager);
        let lifecycle = Arc::clone(&self.lifecycle);
        let gateway = tokio::spawn(async move {
            if let Err(error) = client.start().await {
                let mut lifecycle = lifecycle.lock().unwrap();
                lifecycle.state = "error";
                lifecycle.error = Some(login_error(&error, lifecycle.user.is_some()));
            }
        });
        Ok(Running {
            bot,
            shards,
            gateway,
            runtime: Handle::current(),
        })
    }

    pub async fn stop(&self) {
        let _transition = self.transition.lock().await;
        self.stop_locked(true).await;
    }

    pub async fn shutdown(&self) {
        let _transition = self.transition.lock().await;
        self.stop_locked(false).await;
    }

    async fn stop_locked(&self, finalize: bool) {
        let running = self.running.lock().unwrap().take();
        if let Some(running) = running {
            running.shutdown(finalize).await;
        }
        let mut lifecycle = self.lifecycle.lock().unwrap();
        lifecycle.state = "stopped";
        lifecycle.user = None;
    }

    pub async fn restart(&self, credentials: impl FnOnce() -> Option<Credentials>) -> Value {
        let _transition = self.transition.lock().await;
        self.stop_locked(true).await;
        self.start_locked(credentials()).await
    }

    pub fn status(&self) -> Value {
        let guild_count = self.cache().map_or(0, |cache| cache.guilds().len());
        let lifecycle = self.lifecycle.lock().unwrap();
        json!({
            "state": lifecycle.state,
            "error": lifecycle.error,
            "connected": lifecycle.state == "ready",
            "hasCreds": lifecycle.has_creds,
            "user": lifecycle.user,
            "guildCount": guild_count,
        })
    }

    pub fn live_meetings(&self) -> Vec<LiveMeeting> {
        self.bot().map_or_else(Vec::new, |bot| bot.manager.live())
    }

    /// With a meeting ID, stops only that meeting and leaves a newer one in the channel running.
    pub async fn stop_meeting(
        &self,
        guild_id: &str,
        channel_id: &str,
        meeting_id: Option<i64>,
    ) -> Result<Value> {
        let _transition = self.transition.lock().await;
        let bot = self.bot().ok_or_else(|| anyhow!("Bot is not running."))?;
        let room = guild_id
            .parse::<GuildId>()
            .ok()
            .zip(channel_id.parse::<ChannelId>().ok());
        if let Some(room) = room
            && let Some(stopped) = bot.stop(room, meeting_id).await?
        {
            tracing::debug!(
                meeting_id = stopped.meeting_id,
                "meeting handed to pipeline"
            );
            drop(stopped.done);
            return Ok(json!({"ok": true}));
        }
        let error = if meeting_id.is_some() {
            "That recording has already ended. Nothing was stopped."
        } else {
            "No active recording in that channel."
        };
        Ok(json!({"ok": false, "error": error}))
    }

    /// Redeploy the guild's commands. If the bot is stopped, it will deploy them on startup.
    pub async fn deploy_commands(&self, guild_id: &str) -> Result<(), String> {
        let guild = guild_id
            .parse::<NonZeroU64>()
            .map(GuildId::from)
            .map_err(|_| "Invalid Discord guild ID.".to_owned())?;
        if let Some(bot) = self.bot() {
            bot.redeploy_guild(guild)
                .await
                .map_err(|error| error.to_string())?;
        }
        Ok(())
    }

    pub fn cache(&self) -> Option<Arc<Cache>> {
        self.bot().map(|bot| bot.cache_handle())
    }

    pub async fn deliver(
        &self,
        meeting: &Meeting,
        cfg: &GuildConfig,
        notes: &summarizers::Notes,
        talktime: &[pipeline::TalkTime],
    ) -> Result<()> {
        let bot = self.bot().ok_or_else(|| anyhow!("Bot is not running."))?;
        bot.deliver(meeting, cfg, notes, talktime).await
    }

    fn bot(&self) -> Option<Arc<Bot>> {
        self.running
            .lock()
            .unwrap()
            .as_ref()
            .map(|running| running.bot.clone())
    }
}

impl Drop for BotController {
    fn drop(&mut self) {
        if let Some(running) = self.running.get_mut().unwrap().take() {
            running.runtime.clone().spawn(running.shutdown(true));
        }
    }
}

fn login_error(error: &serenity::Error, was_ready: bool) -> String {
    match error {
        serenity::Error::Http(HttpError::UnsuccessfulRequest(response))
            if response.status_code.as_u16() == 401 =>
        {
            "An invalid token was provided.".into()
        }
        serenity::Error::Gateway(GatewayError::InvalidAuthentication) if was_ready => {
            "Discord session invalidated (bad token?).".into()
        }
        serenity::Error::Gateway(GatewayError::InvalidAuthentication) => {
            "An invalid token was provided.".into()
        }
        _ => error.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gateway_intents_are_exactly_guilds_and_guild_voice_states() {
        assert_eq!(INTENTS.bits(), (1 << 0) | (1 << 7));
    }

    #[tokio::test]
    async fn start_without_credentials_reports_stopped() {
        let bot = BotController::new(
            Arc::new(Store::open(":memory:").unwrap()),
            PathBuf::new(),
            BotConfig::default,
        );
        assert_eq!(
            bot.start(|| None).await,
            json!({"ok": false, "error": "Discord credentials are not set."})
        );
        assert_eq!(
            bot.status(),
            json!({
                "state": "stopped", "error": "Discord credentials are not set.",
                "connected": false, "hasCreds": false, "user": null, "guildCount": 0,
            })
        );
        assert!(bot.live_meetings().is_empty());
        assert_eq!(
            bot.stop_meeting("1", "2", None)
                .await
                .unwrap_err()
                .to_string(),
            "Bot is not running."
        );
    }

    #[tokio::test]
    async fn stopped_command_deployment_validates_guild_and_needs_no_connection() {
        let bot = BotController::new(
            Arc::new(Store::open(":memory:").unwrap()),
            PathBuf::new(),
            BotConfig::default,
        );
        assert_eq!(bot.deploy_commands("10").await, Ok(()));
        assert!(bot.deploy_commands("0").await.is_err());
        assert!(bot.deploy_commands("invalid").await.is_err());
    }

    #[test]
    fn validates_both_required_credentials() {
        let credentials = Credentials {
            token: String::new(),
            client_id: "c".into(),
        };
        assert_eq!(
            credentials.validate().unwrap_err().to_string(),
            "Missing or empty required env: DISCORD_TOKEN"
        );
        let credentials = Credentials {
            token: " ".into(),
            client_id: "\u{feff}".into(),
        };
        assert_eq!(
            credentials.validate().unwrap_err().to_string(),
            "Missing or empty required env: DISCORD_TOKEN, DISCORD_CLIENT_ID"
        );
        let credentials = Credentials {
            token: "t".into(),
            client_id: "c".into(),
        };
        credentials.validate().unwrap();
    }
}

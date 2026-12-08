use std::{
    collections::HashSet,
    fs::{File, OpenOptions, TryLockError},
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
use store::Store;
use stt_client::SttEnv;
use summarizers::Env;
use tokio::{runtime::Handle, task::JoinHandle};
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
    pub default_stt_provider: Option<String>,
}

impl BotConfig {
    pub(crate) fn stt(&self) -> SttEnv<'_> {
        SttEnv {
            stt_url: self.stt_url.as_deref(),
            openai_base_url: Some(&self.summarizers.openai.base_url),
            openai_api_key: self.summarizers.openai.api_key.as_deref(),
        }
    }
}

pub struct Credentials {
    pub token: String,
    pub application_id: ApplicationId,
}

struct Running {
    bot: Arc<Bot>,
    shards: Arc<ShardManager>,
    gateway: JoinHandle<()>,
    runtime: Handle,
    _lock: File,
}

impl Running {
    async fn shutdown(self) {
        self.bot.stop_all().await;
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
}

pub struct BotController {
    store: Arc<Store>,
    data_dir: PathBuf,
    config: Arc<BotConfig>,
    lifecycle: Arc<Mutex<Lifecycle>>,
    has_creds: bool,
    running: Option<Running>,
    speaker_bots: Arc<HashSet<String>>,
    debug_voice: bool,
}

impl BotController {
    pub fn new(store: Arc<Store>, data_dir: PathBuf, config: BotConfig) -> Self {
        Self {
            store,
            data_dir,
            config: Arc::new(config),
            lifecycle: Arc::new(Mutex::new(Lifecycle {
                state: "stopped",
                error: None,
                user: None,
            })),
            has_creds: false,
            running: None,
            speaker_bots: Arc::new(parse_speaker_bot_ids(
                std::env::var("E2E_SPEAKER_BOT_IDS").ok().as_deref(),
            )),
            debug_voice: std::env::var("DEBUG_VOICE").is_ok_and(|value| value == "1"),
        }
    }

    pub async fn start(&mut self, credentials: Option<Credentials>) -> Value {
        self.has_creds = credentials
            .as_ref()
            .is_some_and(|creds| !creds.token.is_empty());
        let state = self.lifecycle.lock().unwrap().state;
        if matches!(state, "starting" | "ready") {
            return json!({"ok": true, "state": state});
        }
        if self.running.is_some() {
            self.stop().await;
        }
        let Some(credentials) = credentials.filter(|creds| !creds.token.is_empty()) else {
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
                self.running = Some(running);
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
        anyhow::ensure!(
            !credentials.token.trim().is_empty(),
            "Missing or empty required env: DISCORD_TOKEN"
        );
        let lock = lock_data_dir(&self.data_dir)?;
        let voice = Songbird::serenity_from_config(songbird_config());
        let bot = Bot::new(
            Arc::clone(&self.store),
            self.data_dir.join("audio"),
            Arc::clone(&self.config),
            Arc::clone(&voice),
            GatewayConfig {
                speaker_bots: Arc::clone(&self.speaker_bots),
                lifecycle: Arc::clone(&self.lifecycle),
                http: discord_http(&credentials.token, credentials.application_id),
                debug_voice: self.debug_voice,
            },
        );
        let mut builder = Client::builder(&credentials.token, INTENTS)
            .application_id(credentials.application_id)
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
            _lock: lock,
        })
    }

    pub async fn stop(&mut self) {
        if let Some(running) = self.running.take() {
            running.shutdown().await;
        }
        let mut lifecycle = self.lifecycle.lock().unwrap();
        lifecycle.state = "stopped";
        lifecycle.user = None;
    }

    pub async fn restart(&mut self, credentials: Option<Credentials>) -> Value {
        self.stop().await;
        self.start(credentials).await
    }

    pub fn status(&self) -> Value {
        let lifecycle = self.lifecycle.lock().unwrap();
        json!({
            "state": lifecycle.state,
            "error": lifecycle.error,
            "connected": lifecycle.state == "ready",
            "hasCreds": self.has_creds,
            "user": lifecycle.user,
            "guildCount": self.cache().map_or(0, |cache| cache.guilds().len()),
        })
    }

    pub fn live_meetings(&self) -> Vec<LiveMeeting> {
        self.running
            .as_ref()
            .map_or_else(Vec::new, |running| running.bot.manager.live())
    }

    pub async fn stop_meeting(&self, guild_id: &str, channel_id: &str) -> Result<Value> {
        let running = self
            .running
            .as_ref()
            .ok_or_else(|| anyhow!("Bot is not running."))?;
        let room = guild_id
            .parse::<GuildId>()
            .ok()
            .zip(channel_id.parse::<ChannelId>().ok());
        if let Some(room) = room
            && let Some(stopped) = running.bot.stop(room, None).await?
        {
            tracing::debug!(
                meeting_id = stopped.meeting_id,
                "meeting handed to pipeline"
            );
            drop(stopped.done);
            return Ok(json!({"ok": true}));
        }
        Ok(json!({"ok": false, "error": "No active recording in that channel."}))
    }

    pub fn cache(&self) -> Option<&Cache> {
        self.running.as_ref().map(|running| running.bot.cache())
    }
}

impl Drop for BotController {
    fn drop(&mut self) {
        if let Some(running) = self.running.take() {
            running.runtime.clone().spawn(running.shutdown());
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

fn lock_data_dir(dir: &Path) -> Result<File> {
    std::fs::create_dir_all(dir)?;
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join("bot.lock"))?;
    match lock.try_lock() {
        Ok(()) => Ok(lock),
        Err(TryLockError::WouldBlock) => Err(anyhow!(
            "Another Parley bot is running on this data directory."
        )),
        Err(TryLockError::Error(error)) => Err(error.into()),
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
    async fn start_without_credentials_returns_node_status() {
        let mut bot = BotController::new(
            Arc::new(Store::open(":memory:").unwrap()),
            PathBuf::new(),
            BotConfig::default(),
        );
        assert_eq!(
            bot.start(None).await,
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
            bot.stop_meeting("1", "2").await.unwrap_err().to_string(),
            "Bot is not running."
        );
    }

    #[test]
    fn second_instance_cannot_lock_the_same_data_dir() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/discord-bot/lock")
            .join(std::process::id().to_string());
        let first = lock_data_dir(&dir).unwrap();
        assert_eq!(
            lock_data_dir(&dir).unwrap_err().to_string(),
            "Another Parley bot is running on this data directory."
        );
        drop(first);
        assert!(lock_data_dir(&dir).is_ok());
    }
}

use async_trait::async_trait;
use serde::Serialize;
use serde_json::Value;
use store::{Meeting, config::GuildConfig};
use summarizers::Notes;

#[derive(Clone, Debug, Serialize)]
pub struct Channel {
    pub id: String,
    pub name: String,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LiveMeeting {
    pub meeting_id: i64,
    pub guild_id: String,
    pub channel_id: String,
    pub channel_name: String,
    pub started_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stopped_at: Option<String>,
    pub phase: String,
}

#[derive(Clone, Debug)]
pub struct VoiceMember {
    pub id: String,
    pub display_name: String,
    pub bot: bool,
}

pub type ControlResult = std::result::Result<Value, String>;

#[async_trait]
pub trait BotControl: Send + Sync {
    fn status(&self) -> Value;
    async fn start(&self) -> ControlResult;
    async fn restart(&self) -> ControlResult;
    async fn stop(&self) -> ControlResult;
    fn live_meetings(&self) -> Vec<LiveMeeting>;
    /// With a meeting ID, stops nothing unless that meeting is the channel's active recording.
    async fn stop_meeting(
        &self,
        guild_id: &str,
        channel_id: &str,
        meeting_id: Option<i64>,
    ) -> ControlResult;
    fn guilds(&self) -> Vec<Channel>;
    fn text_channels(&self, guild_id: &str) -> Vec<Channel>;
    fn voice_channels(&self, guild_id: &str) -> Vec<Channel>;
    fn voice_members(&self, guild_id: &str, channel_id: &str) -> Vec<VoiceMember>;
    /// Re-registers a server's slash commands, built-in and custom. A stopped bot registers them on start.
    async fn deploy_commands(&self, guild_id: &str) -> std::result::Result<(), String>;
    async fn deliver(
        &self,
        meeting: &Meeting,
        cfg: &GuildConfig,
        notes: &Notes,
        talktime: &[pipeline::TalkTime],
    ) -> std::result::Result<(), String>;
}

#[async_trait]
pub trait SidecarControl: Send + Sync {
    fn status(&self) -> Value;
    fn managed(&self) -> bool;
    async fn set_url(&self, url: &str) -> Result<(), String>;
    /// Starts the managed sidecar and prevents idle-stop until the lease drops. Unmanaged sidecars return a no-op lease.
    async fn lease(&self) -> Result<Box<dyn Send + Sync>, String>;
    async fn start(&self) -> ControlResult;
    async fn stop(&self) -> ControlResult;
    async fn restart(&self) -> ControlResult;
}

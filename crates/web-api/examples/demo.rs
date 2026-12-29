//! Serves the dashboard over a seeded demo database with a stand-in Discord bot, so pages that
//! need a live bot (recording, processing, voice members) render without Discord.
//!
//!   node scripts/seed-demo-db.mjs demo/meetings.db
//!   cargo run -p web-api --example demo -- demo 3917
//!
//! Meetings the seeder leaves in `recording` or `processing` show as live sessions.
//! Stop does nothing here. The real binary turns those meetings into failed transcriptions on boot.

use std::{
    path::PathBuf,
    sync::{Arc, RwLock},
};

use async_trait::async_trait;
use serde_json::{Value, json};
use store::{Store, config::GuildConfig};
use web_api::{AppState, BotControl, Channel, Env, LiveMeeting, VoiceMember};

struct DemoBot(Arc<Store>);

#[async_trait]
impl BotControl for DemoBot {
    fn status(&self) -> Value {
        json!({"state":"ready","connected":true,"hasCreds":true,"user":{"tag":"Parley#0001","id":"demo"},"guildCount":1,"error":null})
    }
    async fn start(&self) -> Result<Value, String> {
        Ok(json!({"ok":true}))
    }
    async fn restart(&self) -> Result<Value, String> {
        self.start().await
    }
    async fn stop(&self) -> Result<Value, String> {
        self.start().await
    }
    fn live_meetings(&self) -> Vec<LiveMeeting> {
        let meetings = self.0.find_orphaned_meetings().unwrap_or_default();
        meetings
            .into_iter()
            .map(|m| LiveMeeting {
                meeting_id: m.id,
                guild_id: m.guild_id.unwrap_or_default(),
                channel_id: m.channel_id.unwrap_or_default(),
                channel_name: m.channel_name.unwrap_or_default(),
                started_at: m.started_at.unwrap_or_default(),
                stopped_at: m.ended_at,
                phase: m.status,
            })
            .collect()
    }
    async fn stop_meeting(&self, _: &str, _: &str, _: Option<i64>) -> Result<Value, String> {
        Ok(json!({"ok":false,"error":"The demo bot cannot stop recordings."}))
    }
    fn guilds(&self) -> Vec<Channel> {
        Vec::new()
    }
    fn voice_channels(&self, _: &str) -> Vec<Channel> {
        [
            ("901", "standup"),
            ("902", "playtest"),
            ("903", "afk"),
            ("904", "music"),
        ]
        .map(|(id, name)| Channel {
            id: id.into(),
            name: name.into(),
        })
        .into()
    }
    fn text_channels(&self, _: &str) -> Vec<Channel> {
        Vec::new()
    }
    // Empty, so live pages list each meeting's seeded attendees instead.
    fn voice_members(&self, _: &str, _: &str) -> Vec<VoiceMember> {
        Vec::new()
    }
    async fn deploy_commands(&self, _: &str) -> Result<(), String> {
        Ok(())
    }
    async fn deliver(
        &self,
        _: &store::Meeting,
        _: &GuildConfig,
        _: &summarizers::Notes,
        _: &[pipeline::TalkTime],
    ) -> Result<(), String> {
        Ok(())
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> std::io::Result<()> {
    let mut args = std::env::args().skip(1);
    let dir = PathBuf::from(args.next().unwrap_or_else(|| "demo".into()));
    let port = args.next().and_then(|p| p.parse().ok()).unwrap_or(3917);
    let store = Arc::new(Store::open(dir.join("meetings.db")).map_err(std::io::Error::other)?);
    let env = Env::new(
        summarizers::Env::default(),
        String::new(),
        String::new(),
        "http://127.0.0.1:8000".into(),
    );
    let mut state = AppState::new(store.clone(), Arc::new(RwLock::new(env)), dir).await?;
    state.bot = Some(Arc::new(DemoBot(store)));
    let (address, server) = web_api::serve(state, "127.0.0.1", port).await?;
    println!("[demo] dashboard on http://{address}");
    server.await?
}

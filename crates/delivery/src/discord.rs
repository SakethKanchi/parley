use anyhow::{Result, anyhow};
use serde_json::Value;
use serenity::{
    builder::{CreateAllowedMentions, CreateMessage, CreateThread},
    http::{Http, HttpError},
    model::{channel::ChannelType, id::ChannelId},
};

use store::javascript::{js_string, js_truthy};

use crate::{DEFAULT_CHUNK_LIMIT, RenderMeta, chunk, notes::utf16_prefix, render_notes};

pub struct Meeting<'a> {
    pub channel_id: ChannelId,
    pub channel_name: &'a str,
    pub started_at: &'a str,
}

#[derive(Default)]
pub struct DeliveryConfig {
    pub notes_channel_id: Option<ChannelId>,
    pub use_thread: bool,
}

pub fn thread_name(notes: &Value, meeting: &Meeting<'_>) -> String {
    let (date, _) = utf16_prefix(meeting.started_at, 10);
    let title = &notes["title"];
    let name = if js_truthy(title) {
        format!("{} · {date}", js_string(title))
    } else {
        format!("Notes — {} {date}", meeting.channel_name)
    };
    utf16_prefix(&name, 100).0.into()
}

pub fn notes_message(content: impl Into<String>) -> CreateMessage {
    CreateMessage::new()
        .content(content)
        .allowed_mentions(CreateAllowedMentions::new().all_users(true))
}

/// Delivers notes in order and returns the channel that received them.
pub async fn post_notes(
    http: &Http,
    meeting: &Meeting<'_>,
    cfg: &DeliveryConfig,
    notes: &Value,
    talktime: &[Value],
) -> Result<ChannelId> {
    let channel_id = cfg.notes_channel_id.unwrap_or(meeting.channel_id);
    let channel = http.get_channel(channel_id).await.map_err(|_| {
        anyhow!("Notes channel {channel_id} is unreachable (deleted or missing access).")
    })?;

    let markdown = render_notes(
        notes,
        talktime,
        RenderMeta {
            channel_name: meeting.channel_name,
            date: meeting.started_at,
        },
    );
    let parts = chunk(&markdown, DEFAULT_CHUNK_LIMIT);

    let mut target = channel_id;
    if cfg.use_thread
        && channel
            .guild()
            .is_some_and(|channel| channel.kind == ChannelType::Text)
    {
        let builder =
            CreateThread::new(thread_name(notes, meeting)).kind(ChannelType::PublicThread);
        if let Ok(thread) = channel_id.create_thread(http, builder).await {
            target = thread.id;
        }
    }

    for part in parts {
        target
            .send_message(http, notes_message(part))
            .await
            .map_err(discord_message_error)?;
    }
    Ok(target)
}

fn discord_message_error(error: serenity::Error) -> anyhow::Error {
    let serenity::Error::Http(HttpError::UnsuccessfulRequest(response)) = &error else {
        return error.into();
    };
    let mut lines = Vec::new();
    if !response.error.message.is_empty() {
        lines.push(response.error.message.clone());
    }
    for detail in &response.error.errors {
        let field = if detail.path.is_empty() {
            detail.code.clone()
        } else {
            format!("{}[{}]", detail.path, detail.code)
        };
        lines.push(format!("{field}: {}", detail.message).trim().into());
    }
    if lines.is_empty() {
        anyhow!("Unknown Error")
    } else {
        anyhow!(lines.join("\n"))
    }
}

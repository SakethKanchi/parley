use std::{sync::LazyLock, time::Duration};

use anyhow::{Context as _, Result};
use chrono::{DateTime, Utc};
use delivery::{DEFAULT_CHUNK_LIMIT, chunk};
use hmac::{Hmac, Mac};
use reqwest::{Client, header, redirect};
use serde::Serialize;
use serde_json::Value;
use serenity::all::{CommandDataOptionValue, GuildId, Member, Permissions};
use sha2::Sha256;
use store::{
    Store, TodoFilter,
    commands::{CommandContext, CommandKind, CommandSpec},
    config::get_guild_config,
};

use super::{Reply, meeting_id, option};
use crate::{controller::BotConfig, gateway::Bot};

/// Keeps the prompt's context inside common provider context windows.
const MAX_CONTEXT_CHARS: usize = 60_000;
const MAX_WEBHOOK_RESPONSE_BYTES: usize = 64 * 1024;
/// Untrusted output gets at most this many Discord messages.
const MAX_REPLY_PARTS: usize = 4;

#[derive(Serialize)]
struct Identity<'a> {
    id: String,
    name: &'a str,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Invocation<'a> {
    guild: Identity<'a>,
    channel_id: String,
    user: Identity<'a>,
    input: Option<&'a str>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CommandData {
    context: CommandContext,
    meeting: Option<Meeting>,
    action_items: Option<Vec<ActionItem>>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Meeting {
    id: i64,
    title: String,
    channel: Option<String>,
    started_at: Option<String>,
    duration_ms: Option<i64>,
    notes: Option<Value>,
    transcript: Vec<Utterance>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Utterance {
    speaker: Option<String>,
    start_ms: Option<i64>,
    text: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ActionItem {
    id: i64,
    task: String,
    assignee: Option<String>,
    meeting_id: Option<i64>,
}

fn load_meeting(store: &Store, guild: &str, selected: Option<i64>) -> Result<Option<Meeting>> {
    let Some(id) = meeting_id(store, guild, selected)? else {
        return Ok(None);
    };
    let Some(meeting) = store.get_meeting(id)? else {
        return Ok(None);
    };
    let notes = store.get_summary(id)?.map(|summary| summary.notes);
    let title = notes
        .as_ref()
        .and_then(|notes| notes["title"].as_str())
        .filter(|title| !title.is_empty())
        .or(meeting.channel_name.as_deref())
        .unwrap_or("Meeting")
        .to_owned();
    let parse_time = |value: Option<&str>| DateTime::parse_from_rfc3339(value?).ok();
    let duration_ms = parse_time(meeting.started_at.as_deref())
        .zip(parse_time(meeting.ended_at.as_deref()))
        .map(|(start, end)| (end - start).num_milliseconds().max(0));
    let transcript = store
        .list_utterances(id)?
        .into_iter()
        .map(|utterance| Utterance {
            speaker: utterance.content.display_name,
            start_ms: utterance.content.start_ms,
            text: utterance.content.text,
        })
        .collect();
    Ok(Some(Meeting {
        id,
        title,
        channel: meeting.channel_name,
        started_at: meeting.started_at,
        duration_ms,
        notes,
        transcript,
    }))
}

/// Cuts `text` to `limit` characters; returns whether it cut anything.
fn truncate_chars(text: &mut String, limit: usize) -> bool {
    let Some((end, _)) = text.char_indices().nth(limit) else {
        return false;
    };
    text.truncate(end);
    true
}

pub(super) async fn execute(
    bot: &Bot,
    guild: GuildId,
    guild_id: &str,
    selected: Option<i64>,
    spec: &CommandSpec,
    reply: &mut Reply<'_>,
) -> Result<()> {
    let interaction = reply.interaction;
    // Checked before the reply style is set, so the refusal stays private.
    if spec.admin_only
        && !interaction.member.as_ref().is_some_and(|member| {
            member.permissions.is_some_and(|permissions| {
                permissions.intersects(Permissions::MANAGE_GUILD | Permissions::ADMINISTRATOR)
            })
        })
    {
        reply
            .once("You need Manage Server to run this command.")
            .await;
        return Ok(());
    }
    reply.custom_private = Some(spec.private_reply);
    reply.defer().await?;
    let guild_name = if spec.kind == CommandKind::Webhook {
        let cached = bot.cache().guild(guild).map(|guild| guild.name.clone());
        match cached {
            Some(name) => name,
            None => bot
                .store
                .get_guild_names()?
                .remove(guild_id)
                .unwrap_or_default(),
        }
    } else {
        String::new()
    };
    let invocation = Invocation {
        guild: Identity {
            id: guild_id.into(),
            name: &guild_name,
        },
        channel_id: interaction.channel_id.to_string(),
        user: Identity {
            id: interaction.user.id.to_string(),
            name: interaction
                .member
                .as_deref()
                .map_or_else(|| interaction.user.display_name(), Member::display_name),
        },
        input: spec
            .input_description
            .as_ref()
            .and_then(|_| option(interaction, "input").and_then(CommandDataOptionValue::as_str)),
    };
    let text = answer(&bot.store, &(bot.config)(), spec, &invocation, selected).await?;
    let mut parts: Vec<String> = chunk(&text, DEFAULT_CHUNK_LIMIT)
        .into_iter()
        .filter(|part| !part.trim().is_empty())
        .collect();
    if parts.is_empty() {
        parts.push("The command returned no text.".into());
    }
    if parts.len() > MAX_REPLY_PARTS {
        parts.truncate(MAX_REPLY_PARTS);
        parts.push("[Reply cut to 4 messages.]".into());
    }
    reply.parts(parts).await?;
    Ok(())
}

async fn answer(
    store: &Store,
    config: &BotConfig,
    spec: &CommandSpec,
    invocation: &Invocation<'_>,
    selected: Option<i64>,
) -> Result<String> {
    if spec.kind == CommandKind::Webhook && config.command_webhook_secret.is_empty() {
        return Ok("Set the webhook signing secret in Settings → Commands first.".into());
    }
    let guild = &invocation.guild.id;
    let mut data = CommandData {
        context: spec.context,
        meeting: None,
        action_items: None,
    };
    match spec.context {
        CommandContext::None => {}
        CommandContext::Meeting => {
            let Some(meeting) = load_meeting(store, guild, selected)? else {
                return Ok("No meeting found.".into());
            };
            data.meeting = Some(meeting);
        }
        CommandContext::ActionItems => {
            data.action_items = Some(
                store
                    .list_todos(
                        guild,
                        TodoFilter {
                            open: true,
                            ..Default::default()
                        },
                    )?
                    .into_iter()
                    .map(|todo| ActionItem {
                        id: todo.id,
                        task: todo.task,
                        assignee: todo.assignee,
                        meeting_id: todo.meeting_id,
                    })
                    .collect(),
            );
        }
    }
    match spec.kind {
        CommandKind::Prompt => {
            let mut prompt = spec
                .prompt
                .as_deref()
                .context("Missing command prompt.")?
                .to_owned();
            if let Some(input) = invocation.input {
                prompt.push_str("\n\nMember input:\n");
                prompt.push_str(input);
            }
            if spec.context != CommandContext::None {
                let mut context = serde_json::to_string(&data)?;
                let truncated = truncate_chars(&mut context, MAX_CONTEXT_CHARS);
                prompt.push_str("\n\nContext:\n");
                prompt.push_str(&context);
                if truncated {
                    prompt.push_str("\n[Context truncated.]");
                }
            }
            let cfg = get_guild_config(store, guild)?;
            let cfg = summarizers::Config {
                summarizer_provider: cfg.summarizer_provider.unwrap_or_default(),
                summarizer_model: cfg.summarizer_model,
                summarizer_fallback_provider: cfg.summarizer_fallback_provider,
                summarizer_fallback_model: cfg.summarizer_fallback_model,
            };
            Ok(summarizers::get_summarizer(&cfg, &config.summarizers)?
                .ask(&prompt)
                .await?)
        }
        CommandKind::Webhook => {
            #[derive(Serialize)]
            struct Payload<'a> {
                version: u8,
                command: &'a str,
                #[serde(flatten)]
                invocation: &'a Invocation<'a>,
                #[serde(flatten)]
                data: CommandData,
            }
            let body = serde_json::to_vec(&Payload {
                version: 1,
                command: &spec.name,
                invocation,
                data,
            })?;
            let url = spec
                .webhook_url
                .as_deref()
                .context("Missing command webhook URL.")?;
            Ok(
                match send_webhook(url, &config.command_webhook_secret, body).await {
                    Ok(text) => text,
                    Err(reason) => format!("The webhook did not answer ({reason})."),
                },
            )
        }
    }
}

fn signature(secret: &str, timestamp: &str, body: &[u8]) -> String {
    let mut mac =
        Hmac::<Sha256>::new_from_slice(secret.as_bytes()).expect("HMAC accepts any key length");
    mac.update(timestamp.as_bytes());
    mac.update(b".");
    mac.update(body);
    format!("sha256={:x}", mac.finalize().into_bytes())
}

async fn send_webhook(url: &str, secret: &str, body: Vec<u8>) -> Result<String, String> {
    static CLIENT: LazyLock<Result<Client, reqwest::Error>> = LazyLock::new(|| {
        Client::builder()
            .use_rustls_tls()
            .redirect(redirect::Policy::none())
            .timeout(Duration::from_secs(30))
            .build()
    });
    let client = CLIENT.as_ref().map_err(webhook_error)?;
    let timestamp = Utc::now().timestamp().to_string();
    let mut response = client
        .post(url)
        .header(header::CONTENT_TYPE, "application/json")
        .header(
            header::USER_AGENT,
            concat!("parley/", env!("CARGO_PKG_VERSION")),
        )
        .header("x-parley-signature", signature(secret, &timestamp, &body))
        .header("x-parley-timestamp", timestamp)
        .body(body)
        .send()
        .await
        .map_err(|error| webhook_error(&error))?;
    if !response.status().is_success() {
        return Err(format!("HTTP {}", response.status().as_u16()));
    }
    let too_large = || "response exceeds 64 KiB".to_owned();
    if response
        .content_length()
        .is_some_and(|len| len > MAX_WEBHOOK_RESPONSE_BYTES as u64)
    {
        return Err(too_large());
    }
    let mut bytes = Vec::new();
    while let Some(part) = response
        .chunk()
        .await
        .map_err(|error| webhook_error(&error))?
    {
        if part.len() > MAX_WEBHOOK_RESPONSE_BYTES - bytes.len() {
            return Err(too_large());
        }
        bytes.extend_from_slice(&part);
    }
    if let Ok(Value::Object(mut json)) = serde_json::from_slice(&bytes)
        && let Some(Value::String(content)) = json.remove("content")
    {
        return Ok(content);
    }
    Ok(String::from_utf8(bytes)
        .unwrap_or_else(|error| String::from_utf8_lossy(error.as_bytes()).into_owned()))
}

fn webhook_error(error: &reqwest::Error) -> String {
    if error.is_timeout() {
        "timed out".into()
    } else {
        "request failed".into()
    }
}

#[cfg(test)]
mod tests;

mod autocomplete;
mod custom;
mod definitions;
pub(crate) mod replies;

use anyhow::{Context as _, Result};
use serde_json::{Map, Value};
use serenity::all::{
    ChannelType, CommandDataOptionValue, CommandInteraction, CommandType, CreateAllowedMentions,
    CreateInteractionResponse, CreateInteractionResponseFollowup, CreateInteractionResponseMessage,
    CreateThread, EditInteractionResponse, GuildId, Http, Interaction,
};
use store::{
    Meeting, Store, Summary,
    config::{get_guild_config, set_guild_config},
};

use crate::{
    gateway::{Bot, JoinOutcome},
    meetings::{MeetingManager, MeetingSession},
};

pub(crate) use definitions::guild_commands_json;

pub(crate) async fn handle(bot: &Bot, http: &Http, interaction: Interaction) {
    match interaction {
        Interaction::Autocomplete(interaction) => {
            autocomplete::handle_autocomplete(
                http,
                &bot.store,
                &interaction,
                &(bot.config)().summarizers,
            )
            .await;
        }
        Interaction::Command(interaction) if interaction.data.kind == CommandType::ChatInput => {
            let mut reply = Reply {
                interaction: &interaction,
                http,
                acknowledged: false,
                custom_private: None,
            };
            if let Err(error) = execute(bot, &interaction, &mut reply).await {
                tracing::error!(%error, "interaction error");
                let message = if reply.custom_private.is_some() {
                    "The custom command could not run.".to_owned()
                } else if let Some(error) = error.downcast_ref::<serenity::Error>() {
                    discord_error(error)
                } else {
                    error.to_string()
                };
                if reply.acknowledged {
                    reply.edit_once(replies::interaction_error(&message)).await;
                } else {
                    reply.once(replies::interaction_error(&message)).await;
                }
            }
        }
        _ => {}
    }
}

fn discord_error(error: &serenity::Error) -> String {
    if let serenity::Error::Http(serenity::http::HttpError::UnsuccessfulRequest(response)) = error {
        let mut lines = vec![response.error.message.clone()];
        for detail in &response.error.errors {
            lines.push(format!(
                "{}[{}]: {}",
                detail.path, detail.code, detail.message
            ));
        }
        return lines.join("\n");
    }
    error.to_string()
}

struct Reply<'a> {
    interaction: &'a CommandInteraction,
    http: &'a Http,
    acknowledged: bool,
    custom_private: Option<bool>,
}

impl Reply<'_> {
    fn ephemeral(&self) -> bool {
        self.custom_private.unwrap_or(true)
    }

    async fn send(&mut self, text: impl Into<String>) -> serenity::Result<()> {
        let mut builder = CreateInteractionResponseMessage::new()
            .content(text)
            .ephemeral(self.ephemeral());
        if self.custom_private.is_some() {
            builder = builder.allowed_mentions(CreateAllowedMentions::new());
        }
        self.interaction
            .create_response(self.http, CreateInteractionResponse::Message(builder))
            .await?;
        self.acknowledged = true;
        Ok(())
    }

    async fn once(&mut self, text: impl Into<String>) {
        if let Err(error) = self.send(text).await {
            tracing::error!(%error, "interaction reply failed");
        }
    }

    async fn defer(&mut self) -> serenity::Result<()> {
        let mut builder = CreateInteractionResponseMessage::new().ephemeral(self.ephemeral());
        if self.custom_private.is_some() {
            builder = builder.allowed_mentions(CreateAllowedMentions::new());
        }
        self.interaction
            .create_response(self.http, CreateInteractionResponse::Defer(builder))
            .await?;
        self.acknowledged = true;
        Ok(())
    }

    async fn edit(&self, text: impl Into<String>) -> serenity::Result<()> {
        let mut builder = EditInteractionResponse::new().content(text);
        if self.custom_private.is_some() {
            builder = builder.allowed_mentions(CreateAllowedMentions::new());
        }
        self.interaction.edit_response(self.http, builder).await?;
        Ok(())
    }

    async fn edit_once(&self, text: impl Into<String>) {
        if let Err(error) = self.edit(text).await {
            tracing::error!(%error, "interaction edit failed");
        }
    }

    async fn parts(&mut self, parts: Vec<String>) -> serenity::Result<()> {
        let mut parts = parts.into_iter();
        if let Some(first) = parts.next() {
            if self.acknowledged {
                self.edit(first).await?;
            } else {
                self.send(first).await?;
            }
        }
        for part in parts {
            let mut builder = CreateInteractionResponseFollowup::new()
                .content(part)
                .ephemeral(self.ephemeral());
            if self.custom_private.is_some() {
                builder = builder.allowed_mentions(CreateAllowedMentions::new());
            }
            self.interaction.create_followup(self.http, builder).await?;
        }
        Ok(())
    }
}

fn option<'a>(
    interaction: &'a CommandInteraction,
    name: &str,
) -> Option<&'a CommandDataOptionValue> {
    interaction
        .data
        .options
        .iter()
        .find(|option| option.name == name)
        .map(|option| &option.value)
}

fn meeting_id(store: &Store, guild: &str, selected: Option<i64>) -> Result<Option<i64>> {
    if let Some(id) = selected {
        return Ok(store
            .get_meeting(id)?
            .filter(|meeting| meeting.guild_id.as_deref() == Some(guild))
            .map(|meeting| meeting.id));
    }
    Ok(store
        .list_recent(guild, Some(1))?
        .first()
        .map(|row| row.meeting.id))
}

fn status_recordings(manager: &MeetingManager, guild: GuildId) -> Vec<MeetingSession> {
    let mut active = manager.list_active();
    active.retain(|meeting| meeting.guild_id == guild);
    active
}

fn setup_input(interaction: &CommandInteraction) -> Value {
    const OPTIONS: [(&str, &str); 12] = [
        ("provider", "provider"),
        ("model", "model"),
        ("fallback_provider", "fallbackProvider"),
        ("fallback_model", "fallbackModel"),
        ("stt_provider", "sttProvider"),
        ("stt_model", "sttModel"),
        ("whisper_model", "whisperModel"),
        ("notes_channel", "notesChannelId"),
        ("thread", "useThread"),
        ("autojoin", "autoJoin"),
        ("language", "language"),
        ("summary_language", "summary_language"),
    ];
    let mut input = Map::new();
    for (name, key) in OPTIONS {
        let value = match option(interaction, name) {
            Some(CommandDataOptionValue::String(value)) => Value::from(value.as_str()),
            Some(CommandDataOptionValue::Boolean(value)) => Value::from(*value),
            Some(CommandDataOptionValue::Channel(value)) => Value::from(value.to_string()),
            _ => continue,
        };
        input.insert(key.into(), value);
    }
    Value::Object(input)
}

async fn execute(bot: &Bot, interaction: &CommandInteraction, reply: &mut Reply<'_>) -> Result<()> {
    let guild: GuildId = interaction.guild_id.context("Guild is unavailable.")?;
    let guild_id = guild.to_string();
    let store = &bot.store;
    let selected = option(interaction, "meeting").and_then(CommandDataOptionValue::as_i64);
    match interaction.data.name.as_str() {
        "join" => {
            let Some(channel) = bot.member_channel(guild, interaction.user.id) else {
                reply.once(replies::JOIN_VOICE_FIRST).await;
                return Ok(());
            };
            let room = (guild, channel);
            if bot.manager.is_active(room) {
                reply.once(replies::ALREADY_RECORDING).await;
            } else {
                reply.defer().await?;
                let outcome = bot.join(room).await?;
                reply
                    .edit_once(if outcome == JoinOutcome::OtherChannel {
                        replies::OTHER_CHANNEL
                    } else {
                        replies::RECORDING_STARTED
                    })
                    .await;
            }
        }
        "leave" => {
            let room = bot
                .member_channel(guild, interaction.user.id)
                .map(|channel| (guild, channel));
            if let Some(room) = room.filter(|&room| bot.manager.is_active(room)) {
                reply.defer().await?;
                bot.stop(room, None).await?;
                reply.edit_once(replies::STOPPED).await;
            } else {
                reply.once(replies::NOT_RECORDING_HERE).await;
            }
        }
        "summary" | "post" => {
            let entry = meeting_id(store, &guild_id, selected)?
                .map(|id| store.get_summary(id))
                .transpose()?
                .flatten();
            let Some(summary) = entry else {
                reply.once(replies::NO_SUMMARY).await;
                return Ok(());
            };
            let meeting = store
                .get_meeting(summary.meeting_id)?
                .context("Meeting not found.")?;
            if interaction.data.name == "summary" {
                reply.parts(replies::summary(&meeting, &summary)).await?;
            } else {
                let thread = get_guild_config(store, &guild_id)?
                    .use_thread
                    .unwrap_or_default();
                post(interaction, reply, &meeting, &summary, thread).await?;
            }
        }
        "history" => {
            reply
                .once(replies::history(&store.list_recent(&guild_id, Some(10))?))
                .await;
        }
        "status" => {
            reply
                .once(replies::status(
                    &status_recordings(&bot.manager, guild),
                    &store.list_recent(&guild_id, Some(5))?,
                ))
                .await;
        }
        "raw" => {
            let meeting = meeting_id(store, &guild_id, selected)?
                .map(|id| store.get_meeting(id))
                .transpose()?
                .flatten();
            if let Some(meeting) = meeting {
                reply.parts(replies::raw(store, &meeting)?).await?;
            } else {
                reply.once(replies::NO_MEETING).await;
            }
        }
        "search" => {
            let keyword = option(interaction, "keyword")
                .and_then(CommandDataOptionValue::as_str)
                .unwrap_or_default();
            reply
                .once(replies::search(
                    keyword,
                    &store.search_utterances(&guild_id, keyword)?,
                ))
                .await;
        }
        "setup" => {
            let mut input = setup_input(interaction);
            if input.get("sttProvider").is_some() || input.get("sttModel").is_some() {
                let saved = get_guild_config(store, &guild_id)?;
                input["currentSttProvider"] = saved.stt_provider.into();
                input["currentSttModel"] = saved.stt_model.into();
            }
            let text = match bot.validate_setup(&input) {
                Ok(patch) => replies::setup_updated(&set_guild_config(store, &guild_id, &patch)?)?,
                Err(error) => replies::setup_invalid(&error),
            };
            reply.once(text).await;
        }
        name => {
            match store.find_custom_command(&guild_id, name)? {
                Some(command) => {
                    custom::execute(bot, guild, &guild_id, selected, &command.spec, reply).await?;
                }
                // Deleted while Discord still lists it; acknowledge so Discord shows no error.
                None => reply.once("This command no longer exists.").await,
            }
        }
    }
    Ok(())
}

async fn post(
    interaction: &CommandInteraction,
    reply: &mut Reply<'_>,
    meeting: &Meeting,
    summary: &Summary,
    use_thread: bool,
) -> Result<()> {
    let parts = replies::summary(meeting, summary);
    reply.defer().await?;
    let channel = interaction.channel_id;
    let mut thread = None;
    if use_thread
        && interaction
            .channel
            .as_ref()
            .is_some_and(|channel| channel.kind == ChannelType::Text)
    {
        let builder =
            CreateThread::new(replies::post_thread_name(meeting)?).kind(ChannelType::PublicThread);
        if let Ok(created) = channel.create_thread(reply.http, builder).await {
            thread = Some(created.id);
        }
    }
    for part in parts {
        thread
            .unwrap_or(channel)
            .send_message(reply.http, delivery::notes_message(part))
            .await?;
    }
    reply.edit_once(replies::posted(meeting.id, thread)).await;
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests;

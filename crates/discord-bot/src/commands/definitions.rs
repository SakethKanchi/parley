use serde_json::{Value, json};
use serenity::all::{ChannelType, CommandOptionType as Kind, CommandType, Permissions};
use store::commands::{CommandContext, CustomCommand};
use stt_client::STT_PROVIDERS;
use summarizers::{LANGUAGES, SUPPORTED_PROVIDERS};

fn command(name: &str, description: &str, options: Vec<Value>) -> Value {
    json!({"type": CommandType::ChatInput, "name": name, "description": description, "options": options})
}

fn option(kind: Kind, name: &str, description: &str, required: bool) -> Value {
    json!({"type": kind, "name": name, "description": description, "required": required})
}

fn choice(name: &str, value: &str) -> Value {
    json!({"name": name, "value": value})
}

fn choices(name: &str, description: &str, values: impl IntoIterator<Item = Value>) -> Value {
    let mut opt = option(Kind::String, name, description, false);
    opt["choices"] = Value::Array(values.into_iter().collect());
    opt
}

fn autocomplete(name: &str, description: &str) -> Value {
    let mut opt = option(Kind::String, name, description, false);
    opt["autocomplete"] = true.into();
    opt
}

fn meeting_option() -> Value {
    option(
        Kind::Integer,
        "meeting",
        "Meeting id (default: most recent)",
        false,
    )
}

pub(crate) fn guild_commands_json(custom: &[CustomCommand]) -> Vec<Value> {
    let mut commands = commands_json();
    commands.extend(custom.iter().map(|custom| {
        let spec = &custom.spec;
        let mut options = Vec::new();
        if spec.context == CommandContext::Meeting {
            options.push(meeting_option());
        }
        if let Some(description) = &spec.input_description {
            options.push(option(Kind::String, "input", description, false));
        }
        let mut definition = command(&spec.name, &spec.description, options);
        if spec.admin_only {
            definition["default_member_permissions"] =
                Permissions::MANAGE_GUILD.bits().to_string().into();
        }
        definition
    }));
    commands
}

fn commands_json() -> Vec<Value> {
    let meeting = || vec![meeting_option()];
    let providers = || SUPPORTED_PROVIDERS.iter().map(|p| choice(p, p));
    let languages = || LANGUAGES.iter().map(|l| choice(l.name, l.code));
    let mut notes_channel = option(Kind::Channel, "notes_channel", "Where to post notes", false);
    notes_channel["channel_types"] = json!([ChannelType::Text]);
    let mut setup = command(
        "setup",
        "Configure the bot (admin only)",
        vec![
            choices("provider", "Summarizer provider", providers()),
            autocomplete(
                "model",
                "Summarizer model — type to search the provider catalog",
            ),
            choices(
                "fallback_provider",
                "Backup summarizer used only if the primary fails",
                providers().chain([choice("none", "none")]),
            ),
            autocomplete(
                "fallback_model",
                "Backup summarizer model — type to search the provider catalog",
            ),
            choices(
                "stt_provider",
                "Speech-to-text provider",
                STT_PROVIDERS.iter().map(|p| choice(p.provider, p.provider)),
            ),
            choices(
                "stt_model",
                if cfg!(feature = "whisper") {
                    "OpenAI or built-in Whisper model"
                } else {
                    "Cloud STT model (OpenAI)"
                },
                STT_PROVIDERS
                    .iter()
                    .filter(|provider| matches!(provider.provider, "openai" | "whisper"))
                    .flat_map(|provider| provider.models)
                    .map(|m| choice(m, m)),
            ),
            choices(
                "whisper_model",
                "Local STT model",
                STT_PROVIDERS[0].models.iter().map(|m| choice(m, m)),
            ),
            notes_channel,
            option(Kind::Boolean, "thread", "Post notes in a thread", false),
            option(
                Kind::Boolean,
                "autojoin",
                "Auto-join when 2+ people are in voice",
                false,
            ),
            choices(
                "language",
                "Spoken language (pick German to fix DE/EN mixing)",
                languages().chain([choice("Auto-detect", "auto")]),
            ),
            choices(
                "summary_language",
                "Language for the notes/summary",
                languages().chain([choice("Match transcription", "match")]),
            ),
        ],
    );
    setup["default_member_permissions"] = Permissions::MANAGE_GUILD.bits().to_string().into();
    vec![
        command(
            "join",
            "Join your voice channel and start recording",
            vec![],
        ),
        command("leave", "Stop recording and leave", vec![]),
        command("summary", "Show notes for a meeting", meeting()),
        command(
            "post",
            "Post a meeting summary publicly in this channel",
            meeting(),
        ),
        command("history", "List recent meetings", vec![]),
        command("status", "Check bot status and current recording", vec![]),
        command("raw", "Dump raw meeting data", meeting()),
        command(
            "search",
            "Search past meetings",
            vec![option(Kind::String, "keyword", "Word or phrase", true)],
        ),
        setup,
    ]
}

#[cfg(test)]
mod tests;

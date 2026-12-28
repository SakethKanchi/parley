//! Custom slash commands that admins define per Discord server.

use crate::{Error, Result, Store, all, one, timestamp};
use rusqlite::{Row, params};
use serde::Serialize;

/// Who answers a custom command.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum CommandKind {
    /// The server's configured summarizer answers the saved prompt.
    Prompt,
    /// Parley posts a signed request to the admin's URL and relays the answer.
    Webhook,
}

/// Which Parley data a custom command receives.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CommandContext {
    None,
    /// One meeting's notes and transcript: the `meeting` option, else the most recent.
    Meeting,
    /// The server's open action items.
    ActionItems,
}

impl CommandKind {
    pub const ALL: [Self; 2] = [Self::Prompt, Self::Webhook];

    pub fn slug(self) -> &'static str {
        match self {
            Self::Prompt => "prompt",
            Self::Webhook => "webhook",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.slug() == value)
    }
}

impl CommandContext {
    pub const ALL: [Self; 3] = [Self::None, Self::Meeting, Self::ActionItems];

    pub fn slug(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Meeting => "meeting",
            Self::ActionItems => "action_items",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|context| context.slug() == value)
    }
}

/// The fields an admin edits. `setup::validate_custom_command` checks them before saving.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CommandSpec {
    pub name: String,
    pub description: String,
    pub kind: CommandKind,
    /// Instructions for a prompt command.
    pub prompt: Option<String>,
    /// Endpoint for a webhook command.
    pub webhook_url: Option<String>,
    pub context: CommandContext,
    /// When set, the command takes one optional text input described by this label.
    pub input_description: Option<String>,
    /// Only members with Manage Server can run it.
    pub admin_only: bool,
    /// Only the member who ran it sees the reply.
    pub private_reply: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CustomCommand {
    pub id: i64,
    pub guild_id: String,
    #[serde(flatten)]
    pub spec: CommandSpec,
    pub updated_at: String,
}

const COLUMNS: &str = "id, guild_id, name, description, kind, prompt, webhook_url, context, input_description, admin_only, private_reply, updated_at";

fn row(r: &Row<'_>) -> rusqlite::Result<CustomCommand> {
    let kind: String = r.get("kind")?;
    let context: String = r.get("context")?;
    Ok(CustomCommand {
        id: r.get("id")?,
        guild_id: r.get("guild_id")?,
        spec: CommandSpec {
            name: r.get("name")?,
            description: r.get("description")?,
            kind: CommandKind::parse(&kind).unwrap_or(CommandKind::Prompt),
            prompt: r.get("prompt")?,
            webhook_url: r.get("webhook_url")?,
            context: CommandContext::parse(&context).unwrap_or(CommandContext::None),
            input_description: r.get("input_description")?,
            admin_only: r.get("admin_only")?,
            private_reply: r.get("private_reply")?,
        },
        updated_at: r.get("updated_at")?,
    })
}

fn duplicate(error: rusqlite::Error) -> Error {
    if let rusqlite::Error::SqliteFailure(failure, _) = &error
        && failure.extended_code == rusqlite::ffi::SQLITE_CONSTRAINT_UNIQUE
    {
        return Error::Duplicate("A command with this name already exists.");
    }
    error.into()
}

impl Store {
    pub fn list_custom_commands(&self, guild_id: &str) -> Result<Vec<CustomCommand>> {
        self.with_connection(|db| {
            all(
                db,
                &format!("SELECT {COLUMNS} FROM custom_commands WHERE guild_id = ? ORDER BY name"),
                [guild_id],
                row,
            )
        })
    }

    pub fn get_custom_command(&self, guild_id: &str, id: i64) -> Result<Option<CustomCommand>> {
        self.with_connection(|db| {
            one(
                db,
                &format!("SELECT {COLUMNS} FROM custom_commands WHERE guild_id = ? AND id = ?"),
                params![guild_id, id],
                row,
            )
        })
    }

    pub fn find_custom_command(&self, guild_id: &str, name: &str) -> Result<Option<CustomCommand>> {
        self.with_connection(|db| {
            one(
                db,
                &format!("SELECT {COLUMNS} FROM custom_commands WHERE guild_id = ? AND name = ?"),
                params![guild_id, name],
                row,
            )
        })
    }

    pub fn create_custom_command(&self, guild_id: &str, spec: &CommandSpec) -> Result<i64> {
        self.with_connection(|db| {
            db.execute(
                "INSERT INTO custom_commands (guild_id, name, description, kind, prompt, webhook_url, context, input_description, admin_only, private_reply, updated_at)
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
                params![
                    guild_id,
                    spec.name,
                    spec.description,
                    spec.kind.slug(),
                    spec.prompt,
                    spec.webhook_url,
                    spec.context.slug(),
                    spec.input_description,
                    spec.admin_only,
                    spec.private_reply,
                    timestamp(),
                ],
            )
            .map_err(duplicate)?;
            Ok(db.last_insert_rowid())
        })
    }

    pub fn update_custom_command(&self, guild_id: &str, id: i64, spec: &CommandSpec) -> Result<()> {
        self.with_connection(|db| {
            let changed = db
                .execute(
                    "UPDATE custom_commands SET name = ?, description = ?, kind = ?, prompt = ?, webhook_url = ?, context = ?, input_description = ?, admin_only = ?, private_reply = ?, updated_at = ?
                     WHERE guild_id = ? AND id = ?",
                    params![
                        spec.name,
                        spec.description,
                        spec.kind.slug(),
                        spec.prompt,
                        spec.webhook_url,
                        spec.context.slug(),
                        spec.input_description,
                        spec.admin_only,
                        spec.private_reply,
                        timestamp(),
                        guild_id,
                        id,
                    ],
                )
                .map_err(duplicate)?;
            if changed == 0 {
                return Err(Error::NotFound("Command not found."));
            }
            Ok(())
        })
    }

    pub fn delete_custom_command(&self, guild_id: &str, id: i64) -> Result<()> {
        self.with_connection(|db| {
            let changed = db.execute(
                "DELETE FROM custom_commands WHERE guild_id = ? AND id = ?",
                params![guild_id, id],
            )?;
            if changed == 0 {
                return Err(Error::NotFound("Command not found."));
            }
            Ok(())
        })
    }
}

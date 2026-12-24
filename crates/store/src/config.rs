use crate::{Error, Result, Store, one, sql_json, truthy};
use rusqlite::{named_params, types::Value as SqlValue};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

pub const DEFAULT_STT_PROVIDER: &str = "sidecar";

pub const CONFIG_COLS: [(&str, &str); 14] = [
    ("summarizerProvider", "summarizer_provider"),
    ("summarizerModel", "summarizer_model"),
    ("summarizerFallbackProvider", "summarizer_fallback_provider"),
    ("summarizerFallbackModel", "summarizer_fallback_model"),
    ("sttProvider", "stt_provider"),
    ("sttModel", "stt_model"),
    ("whisperModel", "whisper_model"),
    ("notesChannelId", "notes_channel_id"),
    ("useThread", "use_thread"),
    ("autoJoin", "auto_join"),
    ("language", "language"),
    ("summaryLanguage", "summary_language"),
    ("summaryPrompt", "summary_prompt"),
    ("autoJoinExcludedChannels", "auto_join_excluded_channels"),
];

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GuildConfig {
    pub guild_id: String,
    pub summarizer_provider: Option<String>,
    pub summarizer_model: Option<String>,
    pub summarizer_fallback_provider: Option<String>,
    pub summarizer_fallback_model: Option<String>,
    pub stt_provider: Option<String>,
    pub stt_model: Option<String>,
    pub whisper_model: Option<String>,
    pub notes_channel_id: Option<String>,
    pub use_thread: Option<bool>,
    pub auto_join: Option<bool>,
    pub language: Option<String>,
    pub summary_language: Option<String>,
    pub summary_prompt: Option<String>,
    /// Voice channels that auto-join skips. Stored as a JSON array of channel IDs.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub auto_join_excluded_channels: Vec<String>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl Default for GuildConfig {
    fn default() -> Self {
        Self {
            guild_id: String::new(),
            summarizer_provider: Some("gemini".into()),
            summarizer_model: Some("gemini-2.5-flash".into()),
            summarizer_fallback_provider: None,
            summarizer_fallback_model: None,
            stt_provider: Some(DEFAULT_STT_PROVIDER.into()),
            stt_model: None,
            whisper_model: Some("small".into()),
            notes_channel_id: None,
            use_thread: Some(true),
            auto_join: Some(true),
            language: Some("auto".into()),
            summary_language: Some("en".into()),
            summary_prompt: None,
            auto_join_excluded_channels: Vec::new(),
            extra: Map::new(),
        }
    }
}

fn read_config(
    db: &rusqlite::Connection,
    guild_id: &str,
    default_stt_provider: &str,
) -> Result<Map<String, Value>> {
    let defaults = serde_json::to_value(GuildConfig {
        guild_id: guild_id.to_owned(),
        stt_provider: Some(default_stt_provider.into()),
        ..GuildConfig::default()
    })?;
    let mut defaults = defaults.as_object().unwrap().clone();
    if let Some(row) = one(
        db,
        "SELECT * FROM guild_config WHERE guild_id = ?",
        [guild_id],
        |row| {
            CONFIG_COLS
                .iter()
                .map(|(key, col)| Ok((*key, sql_json(row.get_ref(*col)?))))
                .collect::<rusqlite::Result<Vec<_>>>()
        },
    )? {
        for (key, value) in row.into_iter().filter(|(_, value)| !value.is_null()) {
            let value = if matches!(key, "useThread" | "autoJoin") {
                truthy(&value).into()
            } else if key == "autoJoinExcludedChannels" {
                serde_json::from_str(value.as_str().unwrap_or("[]"))?
            } else {
                value
            };
            defaults.insert(key.to_owned(), value);
        }
    }
    Ok(defaults)
}

fn sql_value(value: &Value) -> Result<SqlValue> {
    match value {
        Value::Null => Ok(SqlValue::Null),
        Value::String(value) => Ok(SqlValue::Text(value.clone())),
        Value::Number(value) => Ok(if let Some(n) = value.as_i64() {
            SqlValue::Integer(n)
        } else {
            SqlValue::Real(value.as_f64().unwrap())
        }),
        _ => Err(Error::Invalid(
            "Guild config values must be SQLite-bindable.",
        )),
    }
}

pub fn get_guild_config(store: &Store, guild_id: &str) -> Result<GuildConfig> {
    store.with_connection(|db| {
        Ok(serde_json::from_value(Value::Object(read_config(
            db,
            guild_id,
            store.default_stt_provider,
        )?))?)
    })
}

pub fn any_guild_uses_sidecar(store: &Store) -> Result<bool> {
    store.with_connection(|db| {
        Ok(db.query_row(
            "SELECT (?1 = 'sidecar' AND NOT EXISTS (SELECT 1 FROM guild_config))
             OR EXISTS (SELECT 1 FROM guild_config WHERE COALESCE(stt_provider, ?1) = 'sidecar')",
            [store.default_stt_provider],
            |row| row.get(0),
        )?)
    })
}

pub fn set_guild_config(
    store: &Store,
    guild_id: &str,
    patch: &Map<String, Value>,
) -> Result<Value> {
    store.with_connection(|db| {
        let mut merged = read_config(db, guild_id, store.default_stt_provider)?;
        merged.extend(patch.clone());
        merged.insert("guildId".into(), guild_id.into());
        db.execute(
            "INSERT OR REPLACE INTO guild_config
               (guild_id, summarizer_provider, summarizer_model, summarizer_fallback_provider, summarizer_fallback_model, stt_provider, stt_model, whisper_model, notes_channel_id, use_thread, auto_join, language, summary_language, summary_prompt, auto_join_excluded_channels)
             VALUES (@guildId, @summarizerProvider, @summarizerModel, @summarizerFallbackProvider, @summarizerFallbackModel, @sttProvider, @sttModel, @whisperModel, @notesChannelId, @useThread, @autoJoin, @language, @summaryLanguage, @summaryPrompt, @autoJoinExcludedChannels)",
            named_params! {
                "@guildId": guild_id,
                "@summarizerProvider": sql_value(&merged["summarizerProvider"])?,
                "@summarizerModel": sql_value(&merged["summarizerModel"])?,
                "@summarizerFallbackProvider": sql_value(&merged["summarizerFallbackProvider"])?,
                "@summarizerFallbackModel": sql_value(&merged["summarizerFallbackModel"])?,
                "@sttProvider": sql_value(&merged["sttProvider"])?,
                "@sttModel": sql_value(&merged["sttModel"])?,
                "@whisperModel": sql_value(&merged["whisperModel"])?,
                "@notesChannelId": sql_value(&merged["notesChannelId"])?,
                "@useThread": truthy(&merged["useThread"]),
                "@autoJoin": truthy(&merged["autoJoin"]),
                "@language": sql_value(&merged["language"])?,
                "@summaryLanguage": sql_value(&merged["summaryLanguage"])?,
                "@summaryPrompt": sql_value(&merged["summaryPrompt"])?,
                "@autoJoinExcludedChannels": merged.get("autoJoinExcludedChannels").map(Value::to_string),
            },
        )?;
        Ok(Value::Object(merged))
    })
}

//! Synchronous SQLite storage. Callers on an async runtime should use its blocking executor.

mod aggregates;
pub mod commands;
pub mod config;
pub mod javascript;
mod meetings;
pub mod people;
pub mod reconcile;
pub mod secrets;
mod todos;
pub mod users;

pub use aggregates::*;
pub use meetings::*;
pub use todos::*;
pub use users::{NewUser, PublicUser, Session, User, UserPatch};

use chrono::{SecondsFormat, Utc};
use javascript::{is_js_whitespace, js_trim};
use rusqlite::{Connection, OptionalExtension, Params, Row};
use serde_json::Value;
use std::{fmt, path::Path, sync::Mutex};

#[derive(Debug)]
pub enum Error {
    Sql(rusqlite::Error),
    Json(serde_json::Error),
    Io(std::io::Error),
    Invalid(&'static str),
    Duplicate(&'static str),
    NotFound(&'static str),
    SecretStoreUnavailable,
    SecretRollback {
        save: Box<Error>,
        rollback: Box<Error>,
    },
    MeetingBusy,
    Poisoned,
}

impl Error {
    pub fn code(&self) -> Option<&'static str> {
        match self {
            Self::Invalid(_) => Some("INVALID"),
            Self::Duplicate(_) => Some("DUPLICATE"),
            Self::NotFound(_) => Some("NOT_FOUND"),
            _ => None,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Sql(e) => e.fmt(f),
            Self::Json(e) => e.fmt(f),
            Self::Io(e) => e.fmt(f),
            Self::Invalid(e) | Self::Duplicate(e) | Self::NotFound(e) => f.write_str(e),
            Self::SecretStoreUnavailable => f.write_str(
                "Parley could not access your system keychain. Start or unlock the keychain, then restart Parley.",
            ),
            Self::SecretRollback { save, rollback } => {
                write!(f, "{save}; keychain rollback failed: {rollback}")
            }
            Self::MeetingBusy => f.write_str("This meeting is still being recorded or processed."),
            Self::Poisoned => f.write_str("Store connection lock is poisoned."),
        }
    }
}

impl std::error::Error for Error {}

macro_rules! from_error {
    ($source:ty, $variant:ident) => {
        impl From<$source> for Error {
            fn from(error: $source) -> Self {
                Self::$variant(error)
            }
        }
    };
}
from_error!(rusqlite::Error, Sql);
from_error!(serde_json::Error, Json);
from_error!(std::io::Error, Io);

pub type Result<T> = std::result::Result<T, Error>;

pub struct Store {
    db: Mutex<Connection>,
    default_stt_provider: &'static str,
}

impl Store {
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let db = Connection::open(path)?;
        db.execute_batch("PRAGMA journal_mode = WAL; PRAGMA busy_timeout = 5000;")?;
        db.execute_batch(include_str!("schema.sql"))?;

        for (table, columns) in [
            ("meetings", &[("transcription_complete", "INTEGER")][..]),
            (
                "guild_config",
                &[
                    ("summary_language", "TEXT"),
                    ("summary_prompt", "TEXT"),
                    ("stt_provider", "TEXT"),
                    ("stt_model", "TEXT"),
                    ("summarizer_fallback_provider", "TEXT"),
                    ("summarizer_fallback_model", "TEXT"),
                    ("auto_join_excluded_channels", "TEXT"),
                ][..],
            ),
            ("summaries", &[("timings_json", "TEXT")][..]),
        ] {
            let existing = columns_of(&db, table)?;
            for (name, ty) in columns {
                if !existing.iter().any(|column| column == name) {
                    db.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN {name} {ty}"))?;
                }
            }
        }
        todos::migrate_editable_todos(&db)?;
        Ok(Self {
            db: Mutex::new(db),
            default_stt_provider: config::DEFAULT_STT_PROVIDER,
        })
    }

    /// Changes the fallback for guilds without a saved transcription provider.
    pub fn with_default_stt_provider(mut self, provider: &'static str) -> Self {
        self.default_stt_provider = provider;
        self
    }

    /// Runs a synchronous operation using the same connection as the store.
    /// The callback must use the provided connection without calling Store methods.
    pub fn with_connection<T>(&self, f: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
        let db = self.db.lock().map_err(|_| Error::Poisoned)?;
        f(&db)
    }
}

fn transaction<T>(db: &Connection, f: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
    let tx = db.unchecked_transaction()?;
    let result = f(&tx)?;
    tx.commit()?;
    Ok(result)
}

fn columns_of(db: &Connection, table: &str) -> Result<Vec<String>> {
    all(db, &format!("PRAGMA table_info({table})"), [], |r| {
        r.get("name")
    })
}

fn all<T>(
    db: &Connection,
    sql: &str,
    params: impl Params,
    row: impl FnMut(&Row<'_>) -> rusqlite::Result<T>,
) -> Result<Vec<T>> {
    let mut stmt = db.prepare(sql)?;
    Ok(stmt
        .query_map(params, row)?
        .collect::<rusqlite::Result<_>>()?)
}

fn one<T>(
    db: &Connection,
    sql: &str,
    params: impl Params,
    row: impl FnOnce(&Row<'_>) -> rusqlite::Result<T>,
) -> Result<Option<T>> {
    Ok(db.query_row(sql, params, row).optional()?)
}

fn placeholders(len: usize) -> String {
    vec!["?"; len].join(",")
}

fn timestamp() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(value) => *value,
        Value::Number(value) => value.as_f64().is_some_and(|n| n != 0.0),
        Value::String(value) => !value.is_empty(),
        _ => true,
    }
}

fn sql_json(value: rusqlite::types::ValueRef<'_>) -> Value {
    use rusqlite::types::ValueRef::*;
    match value {
        Null => Value::Null,
        Integer(value) => value.into(),
        Real(value) => value.into(),
        Text(value) => String::from_utf8_lossy(value).into_owned().into(),
        Blob(value) => Value::Array(value.iter().map(|byte| Value::from(*byte)).collect()),
    }
}

fn normalized_text(value: &str) -> String {
    value
        .split(is_js_whitespace)
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

#[cfg(test)]
mod tests;

use std::{path::Path, sync::Mutex};

use anyhow::{Context, Result};
use rusqlite::{Connection, OpenFlags, params};
use serenity::all::{ChannelId, GuildId, UserId};

pub struct Db(Mutex<Connection>);

impl Db {
    pub fn open(path: &Path) -> Result<Self> {
        let connection = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
        // Other processes write this database too (the pipeline, the runner's
        // seeding); wait out their locks instead of dropping a turn on SQLITE_BUSY.
        connection.busy_timeout(std::time::Duration::from_secs(5))?;
        Ok(Self(Mutex::new(connection)))
    }

    pub fn auto_join(&self, guild: GuildId) -> Result<bool> {
        let db = self.0.lock().ok().context("database lock poisoned")?;
        Ok(db.query_row(
            "SELECT COALESCE((SELECT auto_join FROM guild_config WHERE guild_id = ?), 1) <> 0",
            [guild.to_string()],
            |row| row.get(0),
        )?)
    }

    pub fn start(
        &self,
        guild: GuildId,
        channel: ChannelId,
        name: &str,
        attendees: &[(UserId, String)],
    ) -> Result<i64> {
        let mut db = self.0.lock().ok().context("database lock poisoned")?;
        let tx = db.transaction()?;
        tx.execute(
            "INSERT INTO meetings (guild_id, channel_id, channel_name, started_at, status)
             VALUES (?, ?, ?, strftime('%Y-%m-%dT%H:%M:%fZ', 'now'), 'recording')",
            params![guild.to_string(), channel.to_string(), name],
        )?;
        let id = tx.last_insert_rowid();
        for (user, display_name) in attendees {
            insert_attendee(&tx, id, *user, display_name)?;
        }
        tx.commit()?;
        Ok(id)
    }

    pub fn add_attendee(&self, id: i64, user: UserId, display_name: &str) -> Result<()> {
        let db = self.0.lock().ok().context("database lock poisoned")?;
        insert_attendee(&db, id, user, display_name)
    }

    pub fn stop(&self, id: i64) -> Result<()> {
        let db = self.0.lock().ok().context("database lock poisoned")?;
        db.execute(
            "UPDATE meetings SET status = 'processing',
             ended_at = COALESCE(ended_at, strftime('%Y-%m-%dT%H:%M:%fZ', 'now')) WHERE id = ?",
            [id],
        )?;
        Ok(())
    }

    pub fn capture_failed(&self, id: i64) -> Result<()> {
        let db = self.0.lock().ok().context("database lock poisoned")?;
        db.execute(
            "UPDATE meetings SET status = 'transcription_failed' WHERE id = ?",
            [id],
        )?;
        Ok(())
    }
}

fn insert_attendee(db: &Connection, id: i64, user: UserId, display_name: &str) -> Result<()> {
    db.execute(
        "INSERT OR IGNORE INTO attendees (meeting_id, user_id, display_name) VALUES (?, ?, ?)",
        params![id, user.to_string(), display_name],
    )?;
    Ok(())
}

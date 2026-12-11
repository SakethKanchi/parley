import { DatabaseSync } from 'node:sqlite';
import { resolveAssignees } from './people.js';

const SCHEMA = `
CREATE TABLE IF NOT EXISTS meetings (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  guild_id TEXT, channel_id TEXT, channel_name TEXT,
  started_at TEXT, ended_at TEXT,
  status TEXT NOT NULL DEFAULT 'recording',
  transcription_complete INTEGER
);
CREATE TABLE IF NOT EXISTS attendees (
  meeting_id INTEGER, user_id TEXT, display_name TEXT,
  UNIQUE(meeting_id, user_id)
);
CREATE TABLE IF NOT EXISTS utterances (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  meeting_id INTEGER, user_id TEXT, display_name TEXT,
  start_ms INTEGER, end_ms INTEGER, text TEXT
);
CREATE VIRTUAL TABLE IF NOT EXISTS utterances_fts USING fts5(
  text, meeting_id UNINDEXED, content='utterances', content_rowid='id'
);
CREATE TRIGGER IF NOT EXISTS utterances_ai AFTER INSERT ON utterances BEGIN
  INSERT INTO utterances_fts(rowid, text, meeting_id) VALUES (new.id, new.text, new.meeting_id);
END;
CREATE TRIGGER IF NOT EXISTS utterances_ad AFTER DELETE ON utterances BEGIN
  INSERT INTO utterances_fts(utterances_fts, rowid, text, meeting_id) VALUES ('delete', old.id, old.text, old.meeting_id);
END;
CREATE TABLE IF NOT EXISTS summaries (
  meeting_id INTEGER PRIMARY KEY,
  notes_json TEXT, talktime_json TEXT, model_used TEXT, created_at TEXT
);
CREATE TABLE IF NOT EXISTS guild_config (
  guild_id TEXT PRIMARY KEY,
  summarizer_provider TEXT, summarizer_model TEXT,
  summarizer_fallback_provider TEXT, summarizer_fallback_model TEXT,
  stt_provider TEXT, stt_model TEXT,
  whisper_model TEXT, notes_channel_id TEXT,
  use_thread INTEGER, auto_join INTEGER, language TEXT, summary_language TEXT,
  summary_prompt TEXT
);
CREATE TABLE IF NOT EXISTS guilds (
  guild_id TEXT PRIMARY KEY,
  name TEXT,
  updated_at TEXT
);
CREATE TABLE IF NOT EXISTS providers (
  id TEXT PRIMARY KEY,
  name TEXT NOT NULL,
  kind TEXT NOT NULL DEFAULT 'openai-compatible',
  caps TEXT NOT NULL DEFAULT 'both',
  base_url TEXT,
  api_key TEXT,
  models TEXT,
  created_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS todos (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  guild_id TEXT NOT NULL,
  meeting_id INTEGER,
  assignee TEXT,
  task TEXT NOT NULL,
  done INTEGER NOT NULL DEFAULT 0,
  created_at TEXT NOT NULL,
  source_task TEXT,
  touched INTEGER NOT NULL DEFAULT 0,
  deleted_at TEXT
);
CREATE TABLE IF NOT EXISTS todo_assignees (
  todo_id INTEGER NOT NULL,
  user_id TEXT,
  display_name TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS todo_assignees_todo ON todo_assignees(todo_id);
CREATE UNIQUE INDEX IF NOT EXISTS todos_dedup ON todos(meeting_id, COALESCE(assignee, ''), task);
CREATE INDEX IF NOT EXISTS utterances_meeting ON utterances(meeting_id);
CREATE INDEX IF NOT EXISTS todos_meeting ON todos(meeting_id);
CREATE INDEX IF NOT EXISTS todos_guild ON todos(guild_id);
CREATE INDEX IF NOT EXISTS meetings_guild ON meetings(guild_id);
`;

// Migration: make todos editable and link assignees to Discord users. Adds the
// edit-tracking columns to older dbs (items already checked done count as
// touched, so a re-summarize keeps them), then links every todo that has an
// assignee string but no assignee rows yet. One transaction, and the linking
// step only picks up unlinked todos, so an interrupted run finishes on the
// next boot and a completed one is a no-op.
function migrateEditableTodos(sql) {
  const cols = sql.prepare(`PRAGMA table_info(todos)`).all().map((c) => c.name);
  const unlinked = sql.prepare(
    `SELECT id, meeting_id, assignee FROM todos
      WHERE assignee IS NOT NULL
        AND NOT EXISTS (SELECT 1 FROM todo_assignees ta WHERE ta.todo_id = todos.id)`
  );
  const attendeesOf = sql.prepare(`SELECT user_id, display_name FROM attendees WHERE meeting_id = ?`);
  const insert = sql.prepare(`INSERT INTO todo_assignees (todo_id, user_id, display_name) VALUES (?, ?, ?)`);
  sql.exec('BEGIN');
  try {
    if (!cols.includes('source_task')) {
      sql.exec(`ALTER TABLE todos ADD COLUMN source_task TEXT`);
      sql.exec(`UPDATE todos SET source_task = task`);
    }
    if (!cols.includes('touched')) {
      sql.exec(`ALTER TABLE todos ADD COLUMN touched INTEGER NOT NULL DEFAULT 0`);
      sql.exec(`UPDATE todos SET touched = 1 WHERE done = 1`);
    }
    if (!cols.includes('deleted_at')) sql.exec(`ALTER TABLE todos ADD COLUMN deleted_at TEXT`);
    const cache = new Map();
    for (const t of unlinked.all()) {
      if (!cache.has(t.meeting_id)) cache.set(t.meeting_id, attendeesOf.all(t.meeting_id));
      for (const a of resolveAssignees(t.assignee, cache.get(t.meeting_id))) insert.run(t.id, a.userId, a.displayName);
    }
    sql.exec('COMMIT');
  } catch (e) {
    try { sql.exec('ROLLBACK'); } catch { /* SQLite may have auto-rolled back */ }
    throw e;
  }
}

export function openDb(path) {
  const sql = new DatabaseSync(path);
  sql.exec('PRAGMA journal_mode = WAL');
  // Wait up to 5s for a held write lock instead of failing instantly with
  // SQLITE_BUSY ("database is locked"). WAL gives many readers + one writer;
  // this covers brief writer/writer or writer/checkpoint overlap (e.g. the web
  // UI reading while the bot writes on meeting-end). ponytail: 5s ceiling, not a
  // fix for two concurrent bot instances — run one.
  sql.exec('PRAGMA busy_timeout = 5000');
  sql.exec(SCHEMA);

  // Migration: track whether every submitted audio track transcribed. NULL is
  // intentionally preserved for legacy meetings whose completeness is unknown.
  const meetingCols = sql.prepare(`PRAGMA table_info(meetings)`).all();
  if (!meetingCols.some((c) => c.name === 'transcription_complete')) {
    sql.exec(`ALTER TABLE meetings ADD COLUMN transcription_complete INTEGER`);
  }

  // Migration: add summary_language to dbs created before the column existed.
  const cols = sql.prepare(`PRAGMA table_info(guild_config)`).all();
  if (!cols.some((c) => c.name === 'summary_language')) {
    sql.exec(`ALTER TABLE guild_config ADD COLUMN summary_language TEXT`);
  }
  if (!cols.some((c) => c.name === 'summary_prompt')) {
    sql.exec(`ALTER TABLE guild_config ADD COLUMN summary_prompt TEXT`);
  }
  // Migration: add cloud STT columns to dbs created before they existed.
  if (!cols.some((c) => c.name === 'stt_provider')) {
    sql.exec(`ALTER TABLE guild_config ADD COLUMN stt_provider TEXT`);
  }
  if (!cols.some((c) => c.name === 'stt_model')) {
    sql.exec(`ALTER TABLE guild_config ADD COLUMN stt_model TEXT`);
  }
  // Migration: add summarizer fallback columns to dbs created before they
  // existed. NULL means "no fallback", preserving single-provider behaviour.
  if (!cols.some((c) => c.name === 'summarizer_fallback_provider')) {
    sql.exec(`ALTER TABLE guild_config ADD COLUMN summarizer_fallback_provider TEXT`);
  }
  if (!cols.some((c) => c.name === 'summarizer_fallback_model')) {
    sql.exec(`ALTER TABLE guild_config ADD COLUMN summarizer_fallback_model TEXT`);
  }
  // Migration: add per-stage timing metrics to dbs created before this column
  // existed (Measurement section of the speed plan).
  const summaryCols = sql.prepare(`PRAGMA table_info(summaries)`).all();
  if (!summaryCols.some((c) => c.name === 'timings_json')) {
    sql.exec(`ALTER TABLE summaries ADD COLUMN timings_json TEXT`);
  }
  const providerCols = sql.prepare(`PRAGMA table_info(providers)`).all();
  if (!providerCols.some((c) => c.name === 'models')) {
    sql.exec(`ALTER TABLE providers ADD COLUMN models TEXT`);
  }
  migrateEditableTodos(sql);

  // Assignees of the given todo ids, keyed by todo id. `names` maps a user id
  // to that user's latest display name, so a renamed member shows one name.
  function assigneesByTodo(todoIds, names) {
    const by = new Map(todoIds.map((id) => [id, []]));
    if (todoIds.length === 0) return by;
    const rows = sql.prepare(
      `SELECT todo_id, user_id, display_name FROM todo_assignees
        WHERE todo_id IN (${todoIds.map(() => '?').join(',')}) ORDER BY rowid`
    ).all(...todoIds);
    for (const r of rows) {
      by.get(r.todo_id)?.push({ userId: r.user_id, name: (r.user_id && names.get(r.user_id)) || r.display_name });
    }
    return by;
  }

  function insertAssignees(todoId, assignees) {
    const stmt = sql.prepare(`INSERT INTO todo_assignees (todo_id, user_id, display_name) VALUES (?, ?, ?)`);
    for (const a of assignees) stmt.run(todoId, a.userId ?? null, a.displayName);
  }

  // Run fn inside a transaction, or inline when tx() already opened one.
  // (DatabaseSync.isTransaction needs a newer Node than engines allows.)
  let txDepth = 0;
  function tx(fn) {
    if (txDepth > 0) return fn();
    sql.exec('BEGIN');
    txDepth += 1;
    try {
      const out = fn();
      sql.exec('COMMIT');
      return out;
    } catch (e) {
      try { sql.exec('ROLLBACK'); } catch { /* SQLite may have auto-rolled back */ }
      throw e;
    } finally {
      txDepth -= 1;
    }
  }

  // Todo rows plus the title of the meeting they came from.
  const TODO_SELECT = `SELECT t.*, json_extract(s.notes_json, '$.title') AS meeting_title
    FROM todos t LEFT JOIN summaries s ON s.meeting_id = t.meeting_id`;

  const normTask = (s) => String(s ?? '').trim().replace(/\s+/g, ' ').toLowerCase();

  return {
    sql,
    createMeeting({ guildId, channelId, channelName, startedAt }) {
      const r = sql.prepare(
        `INSERT INTO meetings (guild_id, channel_id, channel_name, started_at, status)
         VALUES (?, ?, ?, ?, 'recording')`
      ).run(guildId, channelId, channelName, startedAt);
      return r.lastInsertRowid;
    },
    getMeeting(id) { return sql.prepare(`SELECT * FROM meetings WHERE id = ?`).get(id); },
    // Remove a meeting and everything attached to it. The AFTER DELETE trigger
    // on utterances keeps the FTS index in sync. Audio files are removed by the
    // caller (db layer has no fs). Wrapped in a transaction — all or nothing.
    deleteMeeting(id) {
      sql.exec('BEGIN');
      try {
        sql.prepare(`DELETE FROM utterances WHERE meeting_id = ?`).run(id);
        sql.prepare(`DELETE FROM attendees WHERE meeting_id = ?`).run(id);
        sql.prepare(`DELETE FROM summaries WHERE meeting_id = ?`).run(id);
        sql.prepare(`DELETE FROM todo_assignees WHERE todo_id IN (SELECT id FROM todos WHERE meeting_id = ?)`).run(id);
        sql.prepare(`DELETE FROM todos WHERE meeting_id = ?`).run(id);
        sql.prepare(`DELETE FROM meetings WHERE id = ?`).run(id);
        sql.exec('COMMIT');
      } catch (e) {
        sql.exec('ROLLBACK');
        throw e;
      }
    },
    // Move all utterances + attendees from sourceIds into targetId, then delete
    // the source meetings and their summaries. Todos a person touched move to
    // the target (one that would duplicate a target todo is dropped); untouched
    // ones are deleted. Re-summarizing the merged transcript is the caller's
    // job. Returns the ids actually merged.
    mergeMeetings(targetId, sourceIds) {
      const sources = (sourceIds || []).map(Number).filter((s) => s && s !== targetId);
      if (sources.length === 0) return [];
      const placeholders = sources.map(() => '?').join(',');
      sql.exec('BEGIN');
      try {
        sql.prepare(`UPDATE utterances SET meeting_id = ? WHERE meeting_id IN (${placeholders})`).run(targetId, ...sources);
        // Carry over attendees not already on the target.
        sql.prepare(
          `INSERT OR IGNORE INTO attendees (meeting_id, user_id, display_name)
           SELECT ?, user_id, display_name FROM attendees WHERE meeting_id IN (${placeholders})`
        ).run(targetId, ...sources);
        sql.prepare(`DELETE FROM attendees WHERE meeting_id IN (${placeholders})`).run(...sources);
        sql.prepare(`DELETE FROM summaries WHERE meeting_id IN (${placeholders})`).run(...sources);
        sql.prepare(`UPDATE OR IGNORE todos SET meeting_id = ? WHERE touched = 1 AND meeting_id IN (${placeholders})`)
          .run(targetId, ...sources);
        sql.prepare(`DELETE FROM todo_assignees WHERE todo_id IN (SELECT id FROM todos WHERE meeting_id IN (${placeholders}))`)
          .run(...sources);
        sql.prepare(`DELETE FROM todos WHERE meeting_id IN (${placeholders})`).run(...sources);
        sql.prepare(`DELETE FROM meetings WHERE id IN (${placeholders})`).run(...sources);
        sql.exec('COMMIT');
      } catch (e) {
        sql.exec('ROLLBACK');
        throw e;
      }
      return sources;
    },
    // Drop a meeting's summary before re-summarizing it. Its todos stay:
    // replaceAutoTodos decides which ones the new summary replaces.
    clearSummary(meetingId) {
      sql.prepare(`DELETE FROM summaries WHERE meeting_id = ?`).run(meetingId);
    },
    setMeetingStatus(id, status, endedAt = null) {
      // ended_at only fills in when still null: the recording-stop timestamp
      // (stamped at 'processing') must win over the pipeline-finish timestamp
      // passed at 'done', so durations reflect recording time, not pipeline time.
      sql.prepare(`UPDATE meetings SET status = ?, ended_at = COALESCE(ended_at, ?) WHERE id = ?`)
        .run(status, endedAt, id);
    },
    listRecent(guildId, limit = 10) {
      return sql.prepare(
        `SELECT m.*, (SELECT COUNT(*) FROM utterances u WHERE u.meeting_id = m.id) AS utterance_count
         FROM meetings m WHERE m.guild_id = ? ORDER BY m.id DESC LIMIT ?`
      ).all(guildId, limit);
    },
    findOrphanedMeetings() {
      return sql.prepare(`SELECT * FROM meetings WHERE status IN ('recording','processing') ORDER BY id`).all();
    },
    addAttendee(meetingId, userId, displayName) {
      sql.prepare(`INSERT OR IGNORE INTO attendees (meeting_id, user_id, display_name) VALUES (?, ?, ?)`)
        .run(meetingId, userId, displayName);
    },
    listAttendees(meetingId) {
      return sql.prepare(`SELECT * FROM attendees WHERE meeting_id = ?`).all(meetingId);
    },
    addUtterance({ meetingId, userId, displayName, startMs, endMs, text }) {
      sql.prepare(`INSERT INTO utterances (meeting_id, user_id, display_name, start_ms, end_ms, text)
                   VALUES (?, ?, ?, ?, ?, ?)`).run(meetingId, userId, displayName, startMs, endMs, text);
    },
    setTranscriptionComplete(meetingId, complete) {
      sql.prepare(`UPDATE meetings SET transcription_complete = ? WHERE id = ?`)
        .run(complete == null ? null : (complete ? 1 : 0), meetingId);
    },
    replaceUtterances(meetingId, utterances, { complete }) {
      const insert = sql.prepare(
        `INSERT INTO utterances (meeting_id, user_id, display_name, start_ms, end_ms, text)
         VALUES (?, ?, ?, ?, ?, ?)`
      );
      sql.exec('BEGIN');
      try {
        sql.prepare(`DELETE FROM utterances WHERE meeting_id = ?`).run(meetingId);
        for (const u of utterances) {
          insert.run(meetingId, u.userId, u.displayName, u.startMs, u.endMs, u.text);
        }
        sql.prepare(`UPDATE meetings SET transcription_complete = ? WHERE id = ?`)
          .run(complete ? 1 : 0, meetingId);
        sql.exec('COMMIT');
      } catch (err) {
        try { sql.exec('ROLLBACK'); } catch { /* SQLite may have auto-rolled back */ }
        throw err;
      }
    },
    listUtterances(meetingId) {
      return sql.prepare(`SELECT * FROM utterances WHERE meeting_id = ? ORDER BY start_ms`).all(meetingId);
    },
    searchUtterances(guildId, keyword) {
      // Bind user input as a quoted FTS5 phrase literal so operator chars never throw.
      const safe = `"${String(keyword).replace(/"/g, '""')}"`;
      return sql.prepare(
        `SELECT u.*, m.started_at AS meeting_started_at, m.channel_name AS meeting_channel,
                json_extract(s.notes_json, '$.title') AS meeting_title
         FROM utterances_fts f
         JOIN utterances u ON u.id = f.rowid
         JOIN meetings m ON m.id = u.meeting_id
         LEFT JOIN summaries s ON s.meeting_id = m.id
         WHERE m.guild_id = ? AND utterances_fts MATCH ?
         ORDER BY u.meeting_id DESC LIMIT 50`
      ).all(guildId, safe);
    },
    // `createdAt` and `timings` are both optional and backward-compatible:
    // existing callers (retry.js/api.js pass 4 args; a couple of scripts/tests
    // pass a 5th createdAt override for backfilled data) keep working
    // unchanged. `timings` (transcribeMs/summarizeMs/tracks/audioMs) is a new,
    // purely additive 6th arg from the orchestrator's per-stage measurement.
    saveSummary(meetingId, notes, talktime, modelUsed, createdAt = new Date().toISOString(), timings = null) {
      sql.prepare(
        `INSERT OR REPLACE INTO summaries (meeting_id, notes_json, talktime_json, model_used, timings_json, created_at)
         VALUES (?, ?, ?, ?, ?, ?)`
      ).run(meetingId, JSON.stringify(notes), JSON.stringify(talktime), modelUsed, timings ? JSON.stringify(timings) : null, createdAt);
    },
    getSummary(meetingId) {
      const row = sql.prepare(`SELECT * FROM summaries WHERE meeting_id = ?`).get(meetingId);
      if (!row) return null;
      const { notes_json, talktime_json, timings_json, ...rest } = row;
      let timings = null;
      try { if (timings_json) timings = JSON.parse(timings_json); } catch { /* null-safe */ }
      return { ...rest, notes: JSON.parse(notes_json), talktime: JSON.parse(talktime_json), timings };
    },
    // Insert the summarizer's action items and link each assignee name to a
    // meeting attendee. Skips an item whose (assignee, task) already exists.
    seedTodos(meetingId, guildId, actionItems, createdAt = new Date().toISOString()) {
      const stmt = sql.prepare(
        `INSERT OR IGNORE INTO todos (guild_id, meeting_id, assignee, task, source_task, created_at)
         VALUES (?, ?, ?, ?, ?, ?)`
      );
      const attendees = this.listAttendees(meetingId);
      let n = 0;
      tx(() => {
        for (const a of actionItems || []) {
          if (!a || !a.task) continue;
          const r = stmt.run(guildId, meetingId, a.assignee ?? null, a.task, a.task, createdAt);
          if (r.changes === 0) continue;
          insertAssignees(Number(r.lastInsertRowid), resolveAssignees(a.assignee, attendees));
          n += 1;
        }
      });
      return n;
    },
    // Swap a meeting's auto-generated todos for a new summary's. Todos a person
    // touched (checked, edited, reassigned, deleted, merged) stay as they are,
    // and a new item whose task matches a kept todo's current or original text
    // is skipped, so a re-summarize never undoes a person's work.
    replaceAutoTodos(meetingId, guildId, actionItems, createdAt) {
      return tx(() => {
        sql.prepare(`DELETE FROM todo_assignees WHERE todo_id IN (SELECT id FROM todos WHERE meeting_id = ? AND touched = 0)`).run(meetingId);
        sql.prepare(`DELETE FROM todos WHERE meeting_id = ? AND touched = 0`).run(meetingId);
        return this.seedMissingTodos(meetingId, guildId, actionItems, createdAt);
      });
    },
    // Seed only the items no existing todo of the meeting covers, comparing
    // against every todo's current and original text, deleted ones included.
    seedMissingTodos(meetingId, guildId, actionItems, createdAt) {
      const kept = new Set();
      for (const t of sql.prepare(`SELECT task, source_task FROM todos WHERE meeting_id = ?`).all(meetingId)) {
        kept.add(normTask(t.task));
        if (t.source_task) kept.add(normTask(t.source_task));
      }
      const fresh = (actionItems || []).filter((a) => a?.task && !kept.has(normTask(a.task)));
      return this.seedTodos(meetingId, guildId, fresh, createdAt);
    },
    // A guild's todos, newest first, each with `assignees: [{ userId, name }]`.
    // Deleted todos are left out unless `includeDeleted`.
    listTodos(guildId, { open = false, assignee, includeDeleted = false } = {}) {
      const where = ['t.guild_id = ?'];
      const args = [guildId];
      if (!includeDeleted) where.push('t.deleted_at IS NULL');
      if (open) where.push('t.done = 0');
      if (assignee !== undefined) {
        if (assignee === null) where.push('t.assignee IS NULL');
        else { where.push('t.assignee = ?'); args.push(assignee); }
      }
      const rows = sql.prepare(`${TODO_SELECT} WHERE ${where.join(' AND ')} ORDER BY t.id DESC`).all(...args);
      const names = new Map(this.listPeople(guildId).map((p) => [p.userId, p.name]));
      const by = assigneesByTodo(rows.map((r) => r.id), names);
      return rows.map((r) => ({ ...r, assignees: by.get(r.id) }));
    },
    getTodo(id) {
      const row = sql.prepare(`${TODO_SELECT} WHERE t.id = ?`).get(id);
      if (!row) return null;
      const names = new Map(this.listPeople(row.guild_id).map((p) => [p.userId, p.name]));
      return { ...row, assignees: assigneesByTodo([row.id], names).get(row.id) };
    },
    listAssignees(guildId) {
      // NULL sorts first (SQLite), then alphabetical — the dropdown renders NULL as "Unassigned".
      return sql.prepare(
        `SELECT DISTINCT assignee FROM todos WHERE guild_id = ? AND deleted_at IS NULL ORDER BY assignee IS NOT NULL, assignee`
      ).all(guildId);
    },
    // Everyone who attended a guild meeting, by Discord user id, with the
    // display name from their most recent meeting. Sorted by name.
    listPeople(guildId) {
      const rows = sql.prepare(
        `SELECT a.user_id, a.display_name FROM attendees a JOIN meetings m ON m.id = a.meeting_id
          WHERE m.guild_id = ? AND a.user_id IS NOT NULL ORDER BY m.id`
      ).all(guildId);
      const by = new Map();
      for (const r of rows) by.set(r.user_id, r.display_name);
      return [...by].map(([userId, name]) => ({ userId, name })).sort((a, b) => a.name.localeCompare(b.name));
    },
    setTodoDone(id, done) {
      sql.prepare(`UPDATE todos SET done = ?, touched = 1 WHERE id = ?`).run(done ? 1 : 0, id);
    },
    // Edit a todo. `patch` may carry `done`, `task`, and `assignees`
    // ([{ userId }] for a known person or [{ name }] for free text; [] means
    // unassigned). Throws err.code 'DUPLICATE' when the edit would make the
    // todo identical to another one in the same meeting.
    updateTodo(id, { done, task, assignees } = {}) {
      const todo = sql.prepare(`SELECT * FROM todos WHERE id = ?`).get(id);
      if (!todo) return null;
      tx(() => {
        const sets = ['touched = 1'];
        const args = [];
        if (done !== undefined) { sets.push('done = ?'); args.push(done ? 1 : 0); }
        if (task !== undefined) {
          const t = String(task).trim();
          if (!t) throw Object.assign(new Error('Task text cannot be empty.'), { code: 'INVALID' });
          sets.push('task = ?'); args.push(t);
        }
        let resolved = null;
        if (assignees !== undefined) {
          const names = new Map(this.listPeople(todo.guild_id).map((p) => [p.userId, p.name]));
          resolved = (assignees || []).map((a) => (a?.userId
            ? { userId: String(a.userId), displayName: names.get(String(a.userId)) || a.name || String(a.userId) }
            : { userId: null, displayName: String(a?.name ?? '').trim() }))
            .filter((a) => a.displayName);
          sets.push('assignee = ?');
          args.push(resolved.length ? resolved.map((a) => a.displayName).join(', ') : null);
        }
        try {
          sql.prepare(`UPDATE todos SET ${sets.join(', ')} WHERE id = ?`).run(...args, id);
        } catch (e) {
          if (/UNIQUE/i.test(e.message)) {
            throw Object.assign(new Error('Another action item in this meeting already says that.'), { code: 'DUPLICATE' });
          }
          throw e;
        }
        if (resolved) {
          sql.prepare(`DELETE FROM todo_assignees WHERE todo_id = ?`).run(id);
          insertAssignees(id, resolved);
        }
      });
      return this.getTodo(id);
    },
    // Soft delete, so a re-summarize or backfill never brings the item back.
    deleteTodo(id) {
      return sql.prepare(`UPDATE todos SET deleted_at = ?, touched = 1 WHERE id = ? AND deleted_at IS NULL`)
        .run(new Date().toISOString(), id).changes > 0;
    },
    restoreTodo(id) {
      return sql.prepare(`UPDATE todos SET deleted_at = NULL WHERE id = ?`).run(id).changes > 0;
    },
    // Fold duplicate todos into the oldest one: it gains every assignee, stays
    // open unless all were done, and the others are deleted. All ids must be
    // live todos of one guild. Returns the kept todo.
    mergeTodos(ids) {
      const uniq = [...new Set((ids || []).map(Number))].filter(Boolean);
      if (uniq.length < 2) throw Object.assign(new Error('Pick at least two action items to merge.'), { code: 'INVALID' });
      const rows = sql.prepare(
        `SELECT * FROM todos WHERE deleted_at IS NULL AND id IN (${uniq.map(() => '?').join(',')}) ORDER BY id`
      ).all(...uniq);
      if (rows.length !== uniq.length) throw Object.assign(new Error('Some action items no longer exist.'), { code: 'NOT_FOUND' });
      if (new Set(rows.map((r) => r.guild_id)).size > 1) {
        throw Object.assign(new Error('Action items belong to different servers.'), { code: 'INVALID' });
      }
      const [keep, ...rest] = rows;
      const current = this.getTodo(keep.id).assignees;
      const seen = new Set(current.map((a) => a.userId ?? `name:${a.name.toLowerCase()}`));
      const merged = [...current];
      for (const r of rest) {
        for (const a of this.getTodo(r.id).assignees) {
          const key = a.userId ?? `name:${a.name.toLowerCase()}`;
          if (!seen.has(key)) { seen.add(key); merged.push(a); }
        }
      }
      return tx(() => {
        for (const r of rest) this.deleteTodo(r.id);
        return this.updateTodo(keep.id, {
          done: rows.every((r) => r.done),
          assignees: merged.map((a) => (a.userId ? { userId: a.userId, name: a.name } : { name: a.name })),
        });
      });
    },
    listGuilds() {
      return sql.prepare(
        `SELECT guild_id FROM meetings WHERE guild_id IS NOT NULL
         UNION SELECT guild_id FROM guild_config WHERE guild_id IS NOT NULL
         UNION SELECT guild_id FROM guilds WHERE guild_id IS NOT NULL`
      ).all();
    },
    // Persist a guild's human name so the web UI can label it without a live
    // Discord client (e.g. the standalone API server). Called on bot ready /
    // guildCreate. Idempotent; updates the name if it changed.
    upsertGuild(guildId, name) {
      if (!guildId) return;
      sql.prepare(
        `INSERT INTO guilds (guild_id, name, updated_at) VALUES (?, ?, ?)
         ON CONFLICT(guild_id) DO UPDATE SET name = excluded.name, updated_at = excluded.updated_at`
      ).run(guildId, name ?? null, new Date().toISOString());
    },
    // Map of guild_id -> name for every guild we've seen a name for.
    getGuildNames() {
      const rows = sql.prepare(`SELECT guild_id, name FROM guilds WHERE name IS NOT NULL`).all();
      return Object.fromEntries(rows.map((r) => [r.guild_id, r.name]));
    },
    backfillTodos() {
      // Seed any todos missing from summaries. Use each summary's own created_at
      // (falling back to the meeting's start) so backfilled todos carry the real
      // meeting date — not the time the backfill happened to run. Otherwise every
      // backfilled item collapses onto one day in the Action items view.
      // seedMissingTodos matches original text too, so an item a person edited
      // or deleted never comes back on the next boot.
      const rows = sql.prepare(
        `SELECT s.meeting_id, m.guild_id, s.notes_json,
                COALESCE(s.created_at, m.started_at) AS created_at
           FROM summaries s JOIN meetings m ON m.id = s.meeting_id`
      ).all();
      let n = 0;
      for (const row of rows) {
        const notes = JSON.parse(row.notes_json);
        n += this.seedMissingTodos(row.meeting_id, row.guild_id, notes.actionItems || [], row.created_at);
      }
      // Repair pass: realign any existing todo whose created_at drifted from its
      // summary date (e.g. seeded by an older backfill that used now()).
      this.realignTodoDates();
      return n;
    },

    // Re-stamp every todo's created_at to its summary's created_at (or the
    // meeting's started_at). Fixes historical rows that were all seeded with the
    // backfill run time. Returns the number of rows changed.
    realignTodoDates() {
      const r = sql.prepare(
        `UPDATE todos
            SET created_at = COALESCE(
              (SELECT s.created_at FROM summaries s WHERE s.meeting_id = todos.meeting_id),
              (SELECT m.started_at FROM meetings m WHERE m.id = todos.meeting_id),
              created_at
            )
          WHERE meeting_id IS NOT NULL
            AND created_at IS NOT (
              SELECT COALESCE(s.created_at, m.started_at)
                FROM meetings m LEFT JOIN summaries s ON s.meeting_id = m.id
               WHERE m.id = todos.meeting_id
            )`
      ).run();
      return r.changes;
    },

    // ── Dashboard aggregates ────────────────────────────────────────────────
    // Meetings enriched with per-row counts + a short summary preview, in one
    // pass. Used by the meetings overview + dashboard cards so the client never
    // needs N detail fetches just to render a list.
    listRecentRich(guildId, limit = 50) {
      const rows = sql.prepare(
        `SELECT m.*,
            (SELECT COUNT(*) FROM utterances u WHERE u.meeting_id = m.id) AS utterance_count,
            (SELECT COUNT(*) FROM attendees a WHERE a.meeting_id = m.id) AS attendee_count,
            (SELECT COUNT(*) FROM todos t WHERE t.meeting_id = m.id AND t.deleted_at IS NULL) AS action_count,
            (SELECT COUNT(*) FROM todos t WHERE t.meeting_id = m.id AND t.done = 0 AND t.deleted_at IS NULL) AS open_action_count,
            s.notes_json, s.talktime_json
         FROM meetings m
         LEFT JOIN summaries s ON s.meeting_id = m.id
         WHERE m.guild_id = ? ORDER BY m.id DESC LIMIT ?`
      ).all(guildId, limit);
      return rows.map(({ notes_json, talktime_json, ...m }) => {
        let title = null, tldr = null, topic_count = 0, decision_count = 0;
        let talktime = [];
        try { if (notes_json) {
          const n = JSON.parse(notes_json);
          title = n.title || null;
          tldr = n.tldr ?? null;
          topic_count = Array.isArray(n.topics) ? n.topics.length : 0;
          decision_count = Array.isArray(n.decisions) ? n.decisions.length : 0;
        } } catch { /* keep defaults */ }
        try { if (talktime_json) talktime = JSON.parse(talktime_json) || []; } catch { /* [] */ }
        const attendee_names = sql.prepare(
          `SELECT display_name FROM attendees WHERE meeting_id = ? ORDER BY display_name`
        ).all(m.id).map((a) => a.display_name);
        return { ...m, title, tldr, topic_count, decision_count, talktime, attendee_names,
          has_summary: notes_json != null,
          // Failed/stuck meetings the dashboard can offer a retry for. The
          // detail endpoint refines this with a precise plan (audio on disk?).
          failed: ['transcription_failed', 'summary_failed', 'processing'].includes(m.status) };
      });
    },

    // Headline numbers for a guild's dashboard.
    guildStats(guildId) {
      const base = sql.prepare(
        `SELECT
           COUNT(*) AS total_meetings,
           SUM(CASE WHEN status = 'done' THEN 1 ELSE 0 END) AS done_meetings,
           MIN(started_at) AS first_meeting,
           MAX(started_at) AS last_meeting
         FROM meetings WHERE guild_id = ?`
      ).get(guildId) || {};
      const utt = sql.prepare(
        `SELECT COUNT(*) AS c FROM utterances u JOIN meetings m ON m.id = u.meeting_id WHERE m.guild_id = ?`
      ).get(guildId) || { c: 0 };
      const todoCounts = sql.prepare(
        `SELECT
           COUNT(*) AS total,
           SUM(CASE WHEN done = 0 THEN 1 ELSE 0 END) AS open,
           SUM(CASE WHEN done = 1 THEN 1 ELSE 0 END) AS done
         FROM todos WHERE guild_id = ? AND deleted_at IS NULL`
      ).get(guildId) || {};
      const people = sql.prepare(
        `SELECT COUNT(DISTINCT user_id) AS c FROM attendees a JOIN meetings m ON m.id = a.meeting_id WHERE m.guild_id = ?`
      ).get(guildId) || { c: 0 };

      // Total talk-time ms summed from stored talktime JSON.
      const tt = sql.prepare(
        `SELECT s.talktime_json FROM summaries s JOIN meetings m ON m.id = s.meeting_id WHERE m.guild_id = ?`
      ).all(guildId);
      let total_talk_ms = 0;
      for (const row of tt) {
        try { for (const p of JSON.parse(row.talktime_json) || []) total_talk_ms += p.ms || 0; }
        catch { /* skip */ }
      }
      return {
        totalMeetings: base.total_meetings || 0,
        doneMeetings: base.done_meetings || 0,
        firstMeeting: base.first_meeting || null,
        lastMeeting: base.last_meeting || null,
        totalUtterances: utt.c || 0,
        totalTalkMs: total_talk_ms,
        people: people.c || 0,
        todos: { total: todoCounts.total || 0, open: todoCounts.open || 0, done: todoCounts.done || 0 },
      };
    },

    // Per-person talk-time + meeting count across the guild, descending by ms.
    talkTimeLeaderboard(guildId) {
      const rows = sql.prepare(
        `SELECT s.meeting_id, s.talktime_json FROM summaries s JOIN meetings m ON m.id = s.meeting_id WHERE m.guild_id = ?`
      ).all(guildId);
      // Talk-time rows carry display names only. Resolve each one through its
      // own meeting's attendees, so a renamed member stays one person, shown
      // under their latest name.
      const latest = new Map(this.listPeople(guildId).map((p) => [p.userId, p.name]));
      const attendeesOf = sql.prepare(`SELECT user_id, display_name FROM attendees WHERE meeting_id = ?`);
      const by = new Map(); // userId or name:<name> -> { userId, displayName, ms, words, meetings }
      for (const row of rows) {
        let parsed;
        try { parsed = JSON.parse(row.talktime_json) || []; } catch { continue; }
        const idByName = new Map(attendeesOf.all(row.meeting_id).map((a) => [a.display_name, a.user_id]));
        for (const p of parsed) {
          const name = p.displayName || 'Unknown';
          const userId = idByName.get(name) ?? null;
          const key = userId ?? `name:${name}`;
          const cur = by.get(key) || { userId, displayName: (userId && latest.get(userId)) || name, ms: 0, words: 0, meetings: 0 };
          cur.ms += p.ms || 0;
          cur.words += p.words || 0;
          cur.meetings += 1;
          by.set(key, cur);
        }
      }
      return [...by.values()].sort((a, b) => b.ms - a.ms);
    },

    // Meetings-per-local-day for the timeline chart (last `days` days inclusive).
    meetingsTimeline(guildId, days = 30) {
      const rows = sql.prepare(
        `SELECT started_at FROM meetings WHERE guild_id = ? AND started_at IS NOT NULL`
      ).all(guildId);
      const counts = new Map();
      for (const { started_at } of rows) {
        const d = new Date(String(started_at).replace(' ', 'T'));
        if (Number.isNaN(d.getTime())) continue;
        const key = `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, '0')}-${String(d.getDate()).padStart(2, '0')}`;
        counts.set(key, (counts.get(key) || 0) + 1);
      }
      const out = [];
      const today = new Date();
      for (let i = days - 1; i >= 0; i--) {
        const d = new Date(today.getFullYear(), today.getMonth(), today.getDate() - i);
        const key = `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, '0')}-${String(d.getDate()).padStart(2, '0')}`;
        out.push({ date: key, count: counts.get(key) || 0 });
      }
      return out;
    },

    // ── Provider registry ──────────────────────────────────────────────────
    listProviders() {
      return sql.prepare(`SELECT * FROM providers ORDER BY created_at`).all();
    },
    getProvider(id) {
      return sql.prepare(`SELECT * FROM providers WHERE id = ?`).get(id) || null;
    },
    upsertProvider({ id, name, kind, caps, baseUrl, apiKey, models }) {
      const modelsJson = models === undefined
        ? undefined
        : (Array.isArray(models)
            ? JSON.stringify(models.filter(Boolean))
            : (typeof models === 'string' && models.trim()
                ? (models.trim().startsWith('[') ? models.trim() : JSON.stringify(models.split(/[,\n]+/).map((s) => s.trim()).filter(Boolean)))
                : null));

      sql.prepare(
        `INSERT INTO providers (id, name, kind, caps, base_url, api_key, models, created_at)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?)
         ON CONFLICT(id) DO UPDATE SET
           name = excluded.name, kind = excluded.kind, caps = excluded.caps,
           base_url = excluded.base_url,
           api_key = CASE WHEN excluded.api_key IS NULL THEN providers.api_key ELSE excluded.api_key END,
           models = CASE WHEN ? THEN providers.models ELSE excluded.models END`
      ).run(
        id,
        name,
        kind || 'openai-compatible',
        caps || 'both',
        baseUrl || null,
        apiKey || null,
        modelsJson ?? null,
        new Date().toISOString(),
        models === undefined ? 1 : 0
      );
      return this.getProvider(id);
    },
    deleteProvider(id) {
      sql.prepare(`DELETE FROM providers WHERE id = ?`).run(id);
    },
    seedProvidersFromEnv(envConfig = {}) {
      const specs = [
        { id: 'gemini', name: 'Gemini', kind: 'gemini', caps: 'both', key: envConfig.gemini?.apiKey, url: null },
        { id: 'openai', name: 'OpenAI', kind: 'openai-compatible', caps: 'both', key: envConfig.openai?.apiKey, url: envConfig.openai?.baseUrl },
        { id: 'opencode', name: 'OpenCode', kind: 'openai-compatible', caps: 'summarizer', key: envConfig.opencode?.apiKey, url: envConfig.opencode?.baseUrl },
        { id: 'openrouter', name: 'OpenRouter', kind: 'openai-compatible', caps: 'summarizer', key: envConfig.openrouter?.apiKey, url: envConfig.openrouter?.baseUrl },
      ];
      let imported = 0;
      for (const s of specs) {
        if (!s.key || this.getProvider(s.id)) continue;
        this.upsertProvider({
          id: s.id,
          name: s.name,
          kind: s.kind,
          caps: s.caps,
          baseUrl: s.url || null,
          apiKey: s.key,
        });
        imported++;
      }
      if (envConfig.ollama?.url && !this.getProvider('ollama') && process.env.OLLAMA_URL) {
        this.upsertProvider({
          id: 'ollama',
          name: 'Ollama',
          kind: 'ollama',
          caps: 'summarizer',
          baseUrl: envConfig.ollama.url,
          apiKey: null,
        });
        imported++;
      }
      return imported;
    },
  };
}

import { mkdirSync, mkdtempSync } from 'node:fs';
import { join } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { DatabaseSync } from 'node:sqlite';
import { openDb } from '../../../src/store/db.js';
import { installUsers } from '../../../src/store/users.js';
import { setGuildConfig } from '../../../src/store/config.js';

export const startedAt = '2026-06-12T10:00:00.000Z';
export const endedAt = '2026-06-12T10:30:00.000Z';
// These credentials belong only to newly created synthetic fixtures.
export const fixturePassword = 'fixture-password-π';
export const nodePassword = 'node-written-fixture-π';
export const rustPassword = 'rust-written-fixture-π';

export function fixtureDir() {
  const parent = fileURLToPath(new URL('../../../target/store-fixtures/', import.meta.url));
  mkdirSync(parent, { recursive: true });
  return mkdtempSync(join(parent, 'fixture-'));
}

export function seedLegacy(path, interrupted = false) {
  const sql = new DatabaseSync(path);
  if (interrupted) {
    sql.exec('CREATE TABLE todo_assignees (todo_id INTEGER NOT NULL, user_id TEXT, display_name TEXT NOT NULL)');
  }
  sql.exec(`
    CREATE TABLE meetings (
      id INTEGER PRIMARY KEY AUTOINCREMENT,
      guild_id TEXT, channel_id TEXT, channel_name TEXT,
      started_at TEXT, ended_at TEXT,
      status TEXT NOT NULL DEFAULT 'recording'
    );
    CREATE TABLE guild_config (
      guild_id TEXT PRIMARY KEY,
      summarizer_provider TEXT, summarizer_model TEXT,
      whisper_model TEXT, notes_channel_id TEXT,
      use_thread INTEGER, auto_join INTEGER, language TEXT
    );
    CREATE TABLE summaries (
      meeting_id INTEGER PRIMARY KEY,
      notes_json TEXT, talktime_json TEXT, model_used TEXT, created_at TEXT
    );
    CREATE TABLE attendees (
      meeting_id INTEGER, user_id TEXT, display_name TEXT,
      UNIQUE(meeting_id, user_id)
    );
    CREATE TABLE todos (
      id INTEGER PRIMARY KEY AUTOINCREMENT,
      guild_id TEXT NOT NULL,
      meeting_id INTEGER,
      assignee TEXT,
      task TEXT NOT NULL,
      done INTEGER NOT NULL DEFAULT 0,
      created_at TEXT NOT NULL
    );
    INSERT INTO meetings (guild_id, channel_id, channel_name, started_at, status)
      VALUES ('legacy', 'voice', 'Archive', '2026-06-12T10:00:00.000Z', 'done');
    INSERT INTO guild_config (guild_id, summarizer_provider, use_thread) VALUES ('legacy', 'ollama', 0);
    INSERT INTO summaries VALUES (1, '{"title":"Archive"}', '[]', 'fixture:model', '2026-06-12T10:00:00.000Z');
    INSERT INTO attendees VALUES (1, 'dana', 'Dana Reyes'), (1, 'omar', 'Omar');
    INSERT INTO todos (guild_id, meeting_id, assignee, task, done, created_at) VALUES
      ('legacy', 1, 'Dana and Omar', 'paired', 1, '2026-06-12'),
      ('legacy', 1, 'Guest', 'host', 0, '2026-06-12');
  `);
  sql.close();
}

export function seedModern(path) {
  const db = openDb(path);
  const users = installUsers(db);
  const meeting = (guildId, channelName, date = startedAt) => db.createMeeting({
    guildId, channelId: 'voice', channelName, startedAt: date,
  });
  const say = (meetingId, userId, displayName, text) => db.addUtterance({
    meetingId, userId, displayName, text, startMs: 0, endMs: 1000,
  });

  const first = meeting('fixture', 'Planning');
  db.addAttendee(first, 'dana', 'Dana Reyes');
  db.addAttendee(first, 'omar', 'Omar');
  db.addAttendee(first, 'a', 'alice');
  db.addAttendee(first, 'b', 'Alice');
  db.addAttendee(first, 'z', 'Zed');
  db.setMeetingStatus(first, 'processing', endedAt);
  db.setMeetingStatus(first, 'done', '2026-06-12T11:00:00.000Z');
  db.setTranscriptionComplete(first, true);
  say(first, 'dana', 'Dana Reyes', 'old fixture utterance');
  db.replaceUtterances(first, [
    { userId: 'omar', displayName: 'Omar', startMs: 150, endMs: 500, text: 'agree to launch' },
    { userId: 'dana', displayName: 'Dana Reyes', startMs: 10, endMs: 100, text: 'make a launch plan' },
  ], { complete: true });

  const actionItems = [
    { assignee: 'Dana', task: 'write notes' },
    { assignee: 'Dana & Omar', task: 'pair on tests' },
    { assignee: 'Guest', task: 'remove me' },
    { assignee: null, task: 'pick a name' },
    { assignee: 'Omar', task: 'auto task' },
  ];
  db.saveSummary(first, { title: 'Launch', tldr: 'A fixture summary.', topics: [{ title: 'Planning' }],
    decisions: ['Ship it'], actionItems }, [
    { displayName: 'Dana Reyes', ms: 500, words: 12 },
    { displayName: 'Omar', ms: 300, words: 6 },
    { displayName: 'Guest', ms: 25, words: 1 },
  ], 'fixture:model', endedAt, { transcribeMs: 20, summarizeMs: 4, tracks: 2 });
  db.seedTodos(first, 'fixture', actionItems, endedAt);
  const todo = (task) => db.listTodos('fixture').find((t) => t.task === task).id;
  db.updateTodo(todo('write notes'), { task: 'publish notes', assignees: [{ userId: 'dana' }, { name: 'Guest' }] });
  db.setTodoDone(todo('pair on tests'), true);
  db.deleteTodo(todo('remove me'));
  db.restoreTodo(todo('auto task'));

  const now = new Date();
  now.setHours(12, 0, 0, 0);
  const second = meeting('fixture', 'Rename', now.toISOString());
  db.addAttendee(second, 'dana', 'Dee R');
  db.setMeetingStatus(second, 'summary_failed');
  db.setTranscriptionComplete(second, false);
  db.saveSummary(second, { title: '', topics: {}, decisions: [] }, [
    { displayName: 'Dee R', ms: 250, words: 7 },
  ], 'fixture:model', endedAt);

  const source = meeting('fixture', 'Merge source');
  db.addAttendee(source, 'luis', 'Luis');
  say(source, 'luis', 'Luis', 'merged fixture utterance');
  db.seedTodos(source, 'fixture', [{ assignee: 'Luis', task: 'keep me' },
    { assignee: 'Luis', task: 'drop me' }], endedAt);
  db.setTodoDone(todo('keep me'), true);
  db.mergeMeetings(first, [source]);

  const removed = meeting('fixture', 'Delete source');
  db.addAttendee(removed, 'removed', 'Removed');
  say(removed, 'removed', 'Removed', 'erased fixture utterance');
  db.saveSummary(removed, {}, [], 'fixture:model', endedAt);
  db.seedTodos(removed, 'fixture', [{ assignee: 'Removed', task: 'erase me' }], endedAt);
  db.deleteMeeting(removed);

  const recording = meeting('other', 'In progress');
  const processing = meeting('other', 'Wrapping up');
  db.setMeetingStatus(processing, 'processing');
  say(recording, 'dana', 'Dana Reyes', 'launch another guild');
  db.upsertGuild('fixture', 'Fixture Guild');
  db.upsertGuild('names-only', 'Names Only');
  db.upsertGuild('unnamed', null);
  setGuildConfig(db, 'fixture', { summarizerProvider: 'ollama', summarizerModel: 'example',
    summarizerFallbackProvider: 'gemini', summarizerFallbackModel: 'fallback',
    notesChannelId: 'notes', sttProvider: 'openai', sttModel: 'whisper-1',
    useThread: false, autoJoin: false, language: 'es', summaryLanguage: 'de',
    summaryPrompt: 'Summarize the fixture.' });
  setGuildConfig(db, 'config-only', { summaryLanguage: 'fr' });

  const user = users.createUser({ username: '  FiXtUrE  ', email: 'test@example.invalid',
    password: fixturePassword, mustChangePassword: true });
  const session = users.createSession(user.id);
  const expired = users.createSession(user.id, -1000);
  db.sql.close();
  return { first, second, source, removed, userId: user.id, session: session.token, expired: expired.token };
}

export function seed(dir = fixtureDir()) {
  const ids = seedModern(join(dir, 'node.db'));
  seedLegacy(join(dir, 'legacy.db'));
  seedLegacy(join(dir, 'node-migrated.db'));
  seedLegacy(join(dir, 'interrupted.db'), true);
  seedLegacy(join(dir, 'node-interrupted.db'), true);
  return { dir, ids };
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href && process.argv.includes('--generate')) {
  process.stdout.write(`${seed().dir}\n`);
}

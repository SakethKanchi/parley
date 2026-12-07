import { test } from 'node:test';
import assert from 'node:assert/strict';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { DatabaseSync } from 'node:sqlite';
import { openDb } from '../src/store/db.js';

function seed() {
  const db = openDb(':memory:');
  const m = db.createMeeting({ guildId: 'g', channelId: 'c', channelName: 'general', startedAt: '2026-06-01T10:00:00Z' });
  db.addAttendee(m, 'u1', 'Dana Reyes');
  db.addAttendee(m, 'u2', 'Omar');
  return { db, m };
}

const byTask = (db, task) => db.listTodos('g').find((t) => t.task === task);

test('seedTodos links assignee names to attendee user ids', () => {
  const { db, m } = seed();
  db.seedTodos(m, 'g', [
    { assignee: 'Dana', task: 'ship api' },
    { assignee: 'Dana, Omar', task: 'pair on tests' },
    { assignee: 'Marcus', task: 'book venue' },
    { assignee: null, task: 'nobody' },
  ]);
  assert.deepEqual(byTask(db, 'ship api').assignees, [{ userId: 'u1', name: 'Dana Reyes' }]);
  assert.deepEqual(byTask(db, 'pair on tests').assignees.map((a) => a.userId), ['u1', 'u2']);
  assert.deepEqual(byTask(db, 'book venue').assignees, [{ userId: null, name: 'Marcus' }]);
  assert.deepEqual(byTask(db, 'nobody').assignees, []);
});

test('assignees show the user\'s latest display name', () => {
  const { db, m } = seed();
  db.seedTodos(m, 'g', [{ assignee: 'Dana', task: 'ship api' }]);
  const m2 = db.createMeeting({ guildId: 'g', channelId: 'c', channelName: 'general', startedAt: '2026-06-02T10:00:00Z' });
  db.addAttendee(m2, 'u1', 'Dee R');
  assert.equal(byTask(db, 'ship api').assignees[0].name, 'Dee R');
});

test('replaceAutoTodos replaces untouched items and keeps touched ones', () => {
  const { db, m } = seed();
  db.seedTodos(m, 'g', [
    { assignee: 'Dana', task: 'auto one' },
    { assignee: 'Dana', task: 'checked' },
    { assignee: 'Dana', task: 'original text' },
    { assignee: 'Omar', task: 'removed' },
  ]);
  db.setTodoDone(byTask(db, 'checked').id, true);
  db.updateTodo(byTask(db, 'original text').id, { task: 'edited text' });
  db.deleteTodo(byTask(db, 'removed').id);

  db.replaceAutoTodos(m, 'g', [
    { assignee: 'Dana', task: 'brand new' },
    { assignee: 'Dana', task: 'checked' },
    { assignee: 'Dana', task: 'original text' },
    { assignee: 'Omar', task: 'removed' },
  ], '2026-06-01T10:00:00Z');

  const tasks = db.listTodos('g').map((t) => t.task).sort();
  assert.deepEqual(tasks, ['brand new', 'checked', 'edited text']);
  assert.equal(byTask(db, 'checked').done, 1);
});

test('backfillTodos never brings back an edited or deleted item', () => {
  const { db, m } = seed();
  db.saveSummary(m, { actionItems: [{ assignee: 'Dana', task: 'a' }, { assignee: 'Dana', task: 'b' }] }, [], 'test:m');
  db.backfillTodos();
  db.updateTodo(byTask(db, 'a').id, { task: 'a, reworded' });
  db.deleteTodo(byTask(db, 'b').id);
  assert.equal(db.backfillTodos(), 0);
  assert.deepEqual(db.listTodos('g').map((t) => t.task), ['a, reworded']);
});

test('updateTodo reassigns to known users and free-text names', () => {
  const { db, m } = seed();
  db.seedTodos(m, 'g', [{ assignee: 'Dana', task: 'ship api' }]);
  const id = byTask(db, 'ship api').id;
  const out = db.updateTodo(id, { assignees: [{ userId: 'u2' }, { name: 'Marcus' }] });
  assert.deepEqual(out.assignees, [{ userId: 'u2', name: 'Omar' }, { userId: null, name: 'Marcus' }]);
  assert.equal(out.assignee, 'Omar, Marcus');
  assert.equal(out.touched, 1);
  assert.deepEqual(db.updateTodo(id, { assignees: [] }).assignees, []);
});

test('updateTodo rejects empty text and duplicates in the same meeting', () => {
  const { db, m } = seed();
  db.seedTodos(m, 'g', [{ assignee: 'Dana', task: 'one' }, { assignee: 'Dana', task: 'two' }]);
  assert.throws(() => db.updateTodo(byTask(db, 'one').id, { task: '  ' }), { code: 'INVALID' });
  assert.throws(() => db.updateTodo(byTask(db, 'two').id, { task: 'one' }), { code: 'DUPLICATE' });
  assert.equal(byTask(db, 'two').task, 'two');
});

test('deleteTodo hides the item from lists and counts; restoreTodo brings it back', () => {
  const { db, m } = seed();
  db.seedTodos(m, 'g', [{ assignee: 'Marcus', task: 'gone' }, { assignee: 'Dana', task: 'stays' }]);
  const id = byTask(db, 'gone').id;
  assert.equal(db.deleteTodo(id), true);
  assert.equal(db.deleteTodo(id), false);
  assert.deepEqual(db.listTodos('g').map((t) => t.task), ['stays']);
  assert.equal(db.guildStats('g').todos.total, 1);
  assert.equal(db.listRecentRich('g', 10)[0].action_count, 1);
  assert.equal(db.listRecentRich('g', 10)[0].open_action_count, 1);
  assert.deepEqual(db.listAssignees('g').map((r) => r.assignee), ['Dana']);
  db.restoreTodo(id);
  assert.equal(db.listTodos('g').length, 2);
});

test('mergeTodos keeps the oldest item with every assignee', () => {
  const { db, m } = seed();
  db.seedTodos(m, 'g', [{ assignee: 'Dana', task: 'fix login' }, { assignee: 'Omar', task: 'Fix the login bug' }]);
  const a = byTask(db, 'fix login');
  const b = byTask(db, 'Fix the login bug');
  db.setTodoDone(b.id, true);
  const kept = db.mergeTodos([b.id, a.id]);
  assert.equal(kept.id, a.id);
  assert.equal(kept.done, 0); // open, because not every merged item was done
  assert.deepEqual(kept.assignees.map((x) => x.userId), ['u1', 'u2']);
  assert.deepEqual(db.listTodos('g').map((t) => t.id), [a.id]);
  assert.throws(() => db.mergeTodos([a.id]), { code: 'INVALID' });
});

test('talkTimeLeaderboard groups a renamed member under one user', () => {
  const { db, m } = seed();
  db.saveSummary(m, {}, [{ displayName: 'Dana Reyes', ms: 1000, words: 10 }], 'test:m');
  const m2 = db.createMeeting({ guildId: 'g', channelId: 'c', channelName: 'general', startedAt: '2026-06-02T10:00:00Z' });
  db.addAttendee(m2, 'u1', 'Dee R');
  db.saveSummary(m2, {}, [{ displayName: 'Dee R', ms: 2000, words: 20 }], 'test:m');
  const lb = db.talkTimeLeaderboard('g');
  assert.equal(lb.length, 1);
  assert.deepEqual(lb[0], { userId: 'u1', displayName: 'Dee R', ms: 3000, words: 30, meetings: 2 });
});

for (const [label, extraSql] of [
  ['a fresh upgrade', ''],
  // An earlier first boot created the table and then failed before linking.
  ['an interrupted earlier upgrade', 'CREATE TABLE todo_assignees (todo_id INTEGER NOT NULL, user_id TEXT, display_name TEXT NOT NULL);'],
]) test(`opening an older database links assignees and marks done items touched (${label})`, () => {
  const dir = mkdtempSync(join(tmpdir(), 'parley-migrate-'));
  const path = join(dir, 'old.db');
  try {
    const old = new DatabaseSync(path);
    old.exec(extraSql);
    old.exec(`
      CREATE TABLE meetings (id INTEGER PRIMARY KEY AUTOINCREMENT, guild_id TEXT, channel_id TEXT, channel_name TEXT,
        started_at TEXT, ended_at TEXT, status TEXT NOT NULL DEFAULT 'recording');
      CREATE TABLE attendees (meeting_id INTEGER, user_id TEXT, display_name TEXT, UNIQUE(meeting_id, user_id));
      CREATE TABLE todos (id INTEGER PRIMARY KEY AUTOINCREMENT, guild_id TEXT NOT NULL, meeting_id INTEGER,
        assignee TEXT, task TEXT NOT NULL, done INTEGER NOT NULL DEFAULT 0, created_at TEXT NOT NULL);
      INSERT INTO meetings (guild_id, started_at) VALUES ('g', '2026-01-01');
      INSERT INTO attendees VALUES (1, 'u1', 'Dana Reyes'), (1, 'u2', 'Omar');
      INSERT INTO todos (guild_id, meeting_id, assignee, task, done, created_at) VALUES
        ('g', 1, 'Dana, Omar', 'pair', 1, '2026-01-01'),
        ('g', 1, 'Marcus', 'venue', 0, '2026-01-01');
    `);
    old.close();

    const db = openDb(path);
    const pair = byTask(db, 'pair');
    assert.deepEqual(pair.assignees.map((a) => a.userId), ['u1', 'u2']);
    assert.equal(pair.touched, 1);
    assert.equal(pair.source_task, 'pair');
    assert.deepEqual(byTask(db, 'venue').assignees, [{ userId: null, name: 'Marcus' }]);
    assert.equal(byTask(db, 'venue').touched, 0);
    db.sql.close();

    // A second open must not link the assignees again.
    const again = openDb(path);
    assert.equal(byTask(again, 'pair').assignees.length, 2);
    again.sql.close();
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

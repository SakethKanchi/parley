import assert from 'node:assert/strict';
import { randomBytes } from 'node:crypto';
import { readFileSync, writeFileSync } from 'node:fs';
import * as modules from 'node:module';
import { join } from 'node:path';
import { pathToFileURL } from 'node:url';
import { openDb } from '../../../src/store/db.js';
import { getGuildConfig, setGuildConfig } from '../../../src/store/config.js';
import { installUsers } from '../../../src/store/users.js';
import { matchAttendee, resolveAssignees, splitAssigneeNames } from '../../../src/store/people.js';
import { resolve } from './isolated-env.mjs';
import { seed, startedAt, endedAt, fixturePassword } from './seed.mjs';

function schema(db) {
  return db.sql.prepare('SELECT type, name, tbl_name, sql FROM sqlite_master ORDER BY type, name').all();
}

function snapshot(db, guild, id) {
  return {
    meeting: db.getMeeting(id),
    recent: db.listRecent(guild),
    orphaned: db.findOrphanedMeetings(),
    attendees: db.listAttendees(id),
    utterances: db.listUtterances(id),
    search: db.searchUtterances(guild, 'launch'),
    summary: db.getSummary(id),
    todos: db.listTodos(guild),
    open: db.listTodos(guild, { open: true }),
    filtered: db.listTodos(guild, { assignee: 'Dana & Omar' }),
    unassigned: db.listTodos(guild, { assignee: null }),
    deleted: db.listTodos(guild, { includeDeleted: true }),
    todo: db.getTodo(1),
    assignees: db.listAssignees(guild),
    people: db.listPeople(guild),
    guilds: db.listGuilds(),
    guildNames: db.getGuildNames(),
    rich: db.listRecentRich(guild),
    stats: db.guildStats(guild),
    emptyStats: db.guildStats('missing'),
    leaderboard: db.talkTimeLeaderboard(guild),
    timeline: db.meetingsTimeline(guild, 3),
    config: getGuildConfig(db, guild),
    defaults: getGuildConfig(db, 'missing'),
  };
}

async function settingsGolden(dir) {
  const hook = modules.registerHooks?.({ resolve });
  if (!hook) modules.register(new URL('./isolated-env.mjs', import.meta.url));
  const secrets = await import('../../../src/store/secrets.js').finally(() => hook?.deregister());
  const { connectionStatus, isSecretProvider, secretStatus, setConnection, setProviderKey, upsertEnvLine } = secrets;
  const env = { gemini: {}, openai: {}, opencode: {}, openrouter: {}, sttUrl: 'http://127.0.0.1:8000' };
  const envPath = join(dir, 'node-settings.txt');
  const initial = { providers: secretStatus(env), connection: connectionStatus(env) };
  const providers = await setProviderKey('openai', ' synthetic ', { env, envPath });
  const connection = await setConnection({
    discordToken: ' synthetic ', discordClientId: ' 42 ', sttUrl: 'http://192.168.1.2:8000/',
  }, { env, envPath });
  return {
    initial, providers, connection,
    upsert: upsertEnvLine('# APP.X=comment\nAPP.X=old\nOTHER=value', 'APP.X', 'updated'),
    providerNames: ['gemini', 'ollama', 'openai', 'constructor'].map(isSecretProvider),
  };
}

async function writeGoldens() {
  // npm pretest generates the Node fixtures and goldens first; cargo test also runs this step in a fresh directory.
  const { dir, ids } = seed();
  const db = openDb(join(dir, 'node.db'));
  const users = installUsers(db);
  const migrated = openDb(join(dir, 'node-migrated.db'));
  installUsers(migrated);
  const interrupted = openDb(join(dir, 'node-interrupted.db'));
  installUsers(interrupted);
  const attendees = db.listAttendees(ids.first);
  const input = 'Dana, Dana Reyes / Guest AND @Omar';
  const golden = {
    ids,
    modern: snapshot(db, 'fixture', ids.first),
    legacy: snapshot(migrated, 'legacy', 1),
    schema: schema(db),
    legacySchema: schema(migrated),
    interruptedSchema: schema(interrupted),
    split: splitAssigneeNames(input),
    match: matchAttendee('Dana', attendees),
    resolve: resolveAssignees(input, attendees),
    fixturePassword,
    userCount: users.countUsers(),
    adminCount: users.countAdmins(),
    defaultPassword: users.defaultPasswordActive(),
    users: users.listUsers(),
    user: users.getUser(ids.userId),
    rawUser: users.getUserByUsername(' FiXtUrE '),
    auth: users.authenticate(' FiXtUrE ', fixturePassword),
    sessionUser: users.getSessionUser(ids.session),
    settings: await settingsGolden(dir),
    missing: {
      meeting: db.getMeeting(ids.removed) ?? null,
      merged: db.getMeeting(ids.source) ?? null,
      todo: db.getTodo(99999),
      summary: db.getSummary(ids.removed),
      user: users.getUser(99999),
      rawUser: users.getUserByUsername('missing') ?? null,
      expired: users.getSessionUser(ids.expired),
      session: users.getSessionUser(''),
    },
  };
  // Keep the expired row so the Rust read also has to remove it.
  db.sql.prepare('INSERT INTO sessions VALUES (?, ?, ?, ?)').run(ids.expired, ids.userId, startedAt, startedAt);
  db.sql.close();
  migrated.sql.close();
  interrupted.sql.close();
  writeFileSync(join(dir, 'goldens.json'), JSON.stringify(golden, null, 2), { mode: 0o600 });
  return dir;
}

function crossRuntime(dir) {
  const metadata = JSON.parse(readFileSync(join(dir, 'rust-write.json'), 'utf8'));
  const db = openDb(join(dir, 'rust.db'));
  const users = installUsers(db);
  assert.deepEqual({ ...db.getMeeting(metadata.id) }, {
    id: metadata.id, guild_id: 'cross', channel_id: 'voice', channel_name: 'Rust meeting',
    started_at: startedAt, ended_at: endedAt, status: 'done', transcription_complete: 1,
  });
  assert.deepEqual(db.listAttendees(metadata.id).map((a) => a.display_name), ['Dana', 'Omar']);
  assert.deepEqual(db.listUtterances(metadata.id).map((u) => u.text), ['rust launch', 'merged launch']);
  assert.equal(db.searchUtterances('cross', 'launch').length, 2);
  assert.equal(db.searchUtterances('cross', 'discarded').length, 0);
  assert.equal(db.getSummary(metadata.id).notes.title, 'Rust title');
  assert.equal(db.getSummary(metadata.id).timings.tracks, 1);
  assert.equal(db.listTodos('cross').length, 1);
  const todo = db.getTodo(metadata.todo);
  assert.equal(todo.task, 'rust edited');
  assert.equal(todo.touched, 1);
  assert.equal(todo.done, 1);
  assert.deepEqual(todo.assignees, [{ userId: 'dana', name: 'Dana' }]);
  assert.equal(db.getMeeting(metadata.removed), undefined);
  assert.equal(db.getMeeting(metadata.source), undefined);
  assert.equal(getGuildConfig(db, 'cross').summaryLanguage, 'fr');
  assert.equal(users.authenticate(' RUST ', metadata.password)?.username, 'rust');
  assert.equal(users.getSessionUser(metadata.session)?.username, 'rust');
  assert.equal(users.getSessionUser(metadata.expired), null);
  assert.equal(db.sql.prepare('SELECT COUNT(*) AS n FROM sessions WHERE token = ?').get(metadata.expired).n, 0);

  const create = (channelName) => db.createMeeting({
    guildId: 'cross', channelId: 'voice', channelName, startedAt,
  });
  const id = create('Node meeting');
  const source = create('Node source');
  const removed = create('Node deleted');
  db.addAttendee(id, 'ivy', 'Ivy');
  db.addAttendee(source, 'jo', 'Jo');
  db.replaceUtterances(id, [
    { userId: 'ivy', displayName: 'Ivy', startMs: 0, endMs: 1, text: 'node launch' },
  ], { complete: true });
  db.addUtterance({ meetingId: source, userId: 'jo', displayName: 'Jo', startMs: 1, endMs: 2, text: 'node merged' });
  db.addUtterance({ meetingId: removed, userId: 'jo', displayName: 'Jo', startMs: 2, endMs: 3, text: 'node deleted' });
  db.setMeetingStatus(id, 'processing', endedAt);
  db.setMeetingStatus(id, 'done', startedAt);
  db.saveSummary(id, { title: 'Node title' }, [{ displayName: 'Ivy', ms: 1, words: 2 }], 'node:model', endedAt, { tracks: 2 });
  db.seedTodos(id, 'cross', [{ task: 'node task' }, { task: 'node hidden' }], endedAt);
  const edited = db.listTodos('cross').find((t) => t.task === 'node task');
  db.updateTodo(edited.id, { task: 'node edited', done: true, assignees: [{ userId: 'ivy' }] });
  db.deleteTodo(db.listTodos('cross').find((t) => t.task === 'node hidden').id);
  db.mergeMeetings(id, [source]);
  db.deleteMeeting(removed);
  setGuildConfig(db, 'cross', { summaryLanguage: 'de' });
  const nodePassword = randomBytes(24).toString('hex');
  const user = users.createUser({ username: 'node', password: nodePassword, email: 'node@example.invalid' });
  const session = users.createSession(user.id);
  const expired = users.createSession(user.id, -1000);
  const cross = { id, source, removed, todo: edited.id, session: session.token, expired: expired.token };
  const expected = snapshot(db, 'cross', id);
  const publicUser = users.getUser(user.id);
  db.sql.close();
  writeFileSync(join(dir, 'node-write.json'), JSON.stringify({ cross, expected, publicUser, password: nodePassword }), { mode: 0o600 });
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  if (process.argv[2] === '--generate') {
    process.stdout.write(await writeGoldens());
  } else if (process.argv[2] === '--cross-runtime') {
    crossRuntime(process.argv[3]);
  }
}

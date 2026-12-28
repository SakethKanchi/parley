import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { randomBytes } from 'node:crypto';
import { copyFileSync, existsSync, mkdirSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';

const guild = 'rollback-drill';
const username = 'rollback-drill';
const originalTask = 'do thing';
const editedTask = 'Check the rollback';
// Seeding runs in a separate process inside the container, so the password
// is made once here and passed to it by name through the environment.
const passwordVar = 'PARLEY_DRILL_PASSWORD';

async function seed(dbPath) {
  assert.ok(!existsSync(dbPath), 'Expected a new fixture database');
  // The archived Node image supplies its own schema, migrations, and password hashing.
  const legacyStore = new URL('file:///app/src/');
  const { openDb } = await import(new URL('store/db.js', legacyStore));
  const { setGuildConfig } = await import(new URL('store/config.js', legacyStore));
  const { installUsers } = await import(new URL('store/users.js', legacyStore));
  const startedAt = '2026-06-12T10:00:00.000Z';
  const db = openDb(dbPath);
  const password = process.env[passwordVar];
  assert.ok(password, `${passwordVar} is required to seed`);
  installUsers(db).createUser({ username, password, isAdmin: true });
  db.upsertGuild(guild, 'Rollback Drill');
  setGuildConfig(db, guild, {
    summarizerProvider: 'fake', summarizerModel: 'fixture',
    sttProvider: 'openai', sttModel: 'whisper-1', language: 'en',
  });
  // Node's boot reconcile turns the interrupted recording into a retryable meeting.
  const id = db.createMeeting({ guildId: guild, channelId: 'voice', channelName: 'Drill', startedAt });
  db.addAttendee(id, '123456789012345678', 'Alice');
  const pcm = '123456789012345678_1796688000123.pcm';
  const audio = join(dirname(dbPath), 'audio', String(id));
  mkdirSync(audio, { recursive: true });
  copyFileSync(new URL(`./capture-spike/${pcm}`, import.meta.url), join(audio, pcm));
  db.sql.close();
  return id;
}

async function run(rustImage, [docker, ...composeArgs]) {
  assert.ok(process.env.GITHUB_ACTIONS === 'true' && process.env.RUNNER_ENVIRONMENT === 'github-hosted',
    'The drill requires a GitHub-hosted Actions runner');
  process.env[passwordVar] = randomBytes(24).toString('hex');
  const nodeImage = process.env.PARLEY_DRILL_IMAGE;
  let image = nodeImage;
  let base;

  function compose(args, capture = false) {
    return execFileSync(docker, [...composeArgs, ...args], {
      env: { ...process.env, PARLEY_DRILL_IMAGE: image },
      encoding: 'utf8',
      stdio: ['ignore', capture ? 'pipe' : 'inherit', 'inherit'],
    })?.trim();
  }

  async function start(nextImage) {
    image = nextImage;
    console.log(`Starting ${image}`);
    compose(['up', '-d', '--no-build', '--wait', '--wait-timeout', '30']);
    const container = compose(['ps', '-q', 'bot'], true);
    assert.match(container, /^[a-f0-9]{64}$/, 'Expected exactly one running bot service');
    const runningImage = execFileSync(docker, ['inspect', '--format', '{{.Config.Image}}', container], { encoding: 'utf8' });
    assert.equal(runningImage.trim(), image);
    base = `http://${compose(['port', 'bot', '3000'], true)}/api`;

    for (let attempt = 0; attempt < 30; attempt++) {
      const response = await fetch(`${base}/auth/me`, { signal: AbortSignal.timeout(1000) }).catch(() => null);
      if (response?.ok && (await response.json()).authEnabled) return;
      await delay(1000);
    }
    throw new Error(`${image} did not start its HTTP API`);
  }

  async function request(path, { cookie, method = 'GET', body } = {}) {
    const headers = {};
    if (cookie) headers.Cookie = cookie;
    if (body !== undefined) headers['Content-Type'] = 'application/json';
    const response = await fetch(`${base}${path}`, {
      method, headers, body: JSON.stringify(body), signal: AbortSignal.timeout(130_000),
    });
    assert.ok(response.ok, `${method} ${path} returned HTTP ${response.status}`);
    return response;
  }

  async function get(path, cookie) {
    return (await request(path, { cookie })).json();
  }

  async function login() {
    const response = await request('/auth/login', { method: 'POST', body: { username, password: process.env[passwordVar] } });
    const result = await response.json();
    assert.equal(result.user?.username, username);
    assert.equal(result.user?.isAdmin, true);
    const cookie = response.headers.getSetCookie().find((header) => header.startsWith('parley_session='));
    assert.ok(cookie, 'Login did not issue a session cookie');
    return cookie.split(';', 1)[0];
  }

  async function verifySession(cookie) {
    const { user } = await get('/auth/me', cookie);
    assert.equal(user?.username, username, 'Session did not survive the image switch');
  }

  const worktree = process.cwd();
  const seedOutput = compose([
    'run', '--rm', '--no-deps', '-T', '--entrypoint', 'node', '-e', passwordVar,
    '-v', `${resolve(worktree, 'e2e/rollback-drill/drill.mjs')}:/fixture/drill.mjs:ro`,
    '-v', `${resolve(worktree, 'test/fixtures/capture-spike')}:/fixture/capture-spike:ro`,
    'bot', '/fixture/drill.mjs', 'seed', '/data/meetings.db',
  ], true);
  assert.match(seedOutput, /^[1-9]\d*$/, 'Expected the seeded meeting ID');
  const meetingId = Number(seedOutput);
  const meetingPath = `/meetings/${meetingId}`;
  const todosPath = `/guilds/${guild}/todos`;

  await start(nodeImage);
  const nodeSession = await login();
  const failed = await get(meetingPath, nodeSession);
  assert.equal(failed.meeting.status, 'transcription_failed');
  assert.equal(failed.retry.eligible, true);
  assert.equal(failed.retry.action, 'retranscribe');

  await start(rustImage);
  await verifySession(nodeSession);
  const rustSession = await login();
  const result = await (await request(`${meetingPath}/retry`, { method: 'POST', cookie: rustSession })).json();
  assert.equal(result.action, 'retranscribe');
  assert.equal(result.status, 'done');
  const todos = await get(todosPath, rustSession);
  const todo = todos.find((item) => item.meeting_id === meetingId && item.task === originalTask);
  assert.ok(todo, 'The Rust summary did not create its action item');
  const patch = await request(`/todos/${todo.id}`, {
    method: 'PATCH', cookie: rustSession, body: { task: editedTask, done: true },
  });
  assert.equal((await patch.json()).todo.task, editedTask);

  async function verifySaved(cookie) {
    const { meeting, utterances, summary } = await get(meetingPath, cookie);
    assert.equal(meeting.status, 'done');
    assert.equal(meeting.transcription_complete, 1);
    assert.deepEqual(utterances.map((utterance) => utterance.text), ['synthetic fixture speech']);
    assert.equal(summary.model_used, 'fake:fixture');
    assert.equal(summary.notes.tldr, 'Fake summary.');
    assert.deepEqual(summary.notes.actionItems, [{ assignee: 'Alice', task: originalTask }]);
    const saved = (await get(todosPath, cookie)).find((item) => item.id === todo.id);
    assert.equal(saved?.meeting_id, meetingId);
    assert.equal(saved.task, editedTask);
    assert.equal(saved.done, 1);
  }

  await start(nodeImage);
  await verifySession(nodeSession);
  await verifySession(rustSession);
  const rollbackSession = await login();
  await verifySaved(rollbackSession);

  await start(rustImage);
  await verifySession(rollbackSession);
  await verifySaved(rollbackSession);
  console.log('The transcript, notes, todo edit, and sessions survived both image switches.');
}

const [mode, first, ...rest] = process.argv.slice(2);
if (mode === 'seed') {
  console.log(await seed(first));
} else if (mode === 'run') {
  await run(first, rest);
} else {
  throw new Error('Expected seed or run');
}

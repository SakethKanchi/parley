import assert from 'node:assert/strict';
import { copyFileSync, mkdirSync, mkdtempSync, readFileSync, writeFileSync } from 'node:fs';
import { createServer } from 'node:http';
import { join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { secret, seedAdminPassword } from './credentials.mjs';

const parent = fileURLToPath(new URL('../../../target/web-api-fixtures/', import.meta.url));
mkdirSync(parent, { recursive: true });
const reverse = process.argv[2] === '--verify-rust';
const dir = process.argv[reverse ? 3 : 2] ? resolve(process.argv[reverse ? 3 : 2]) : mkdtempSync(join(parent, 'node-'));
assert.ok(dir.startsWith(`${parent.replace(/\/$/, '')}/`), 'use a fixture directory under target');
mkdirSync(dir, { recursive: true });
const dataDir = join(dir, reverse ? 'rust' : 'node');
mkdirSync(dataDir, { recursive: true });
process.chdir(dataDir);
const envPath = join(dataDir, '.env');
process.env.DATA_DIR = dataDir;
process.env.PARLEY_ENV_FILE = envPath;
process.env.TRUSTED_PROXY = 'loopback';
process.env.DOTENV_CONFIG_QUIET = 'true';
process.env.NODE_ENV = 'test';
for (const key of ['DISCORD_TOKEN', 'DISCORD_CLIENT_ID', 'GEMINI_API_KEY', 'OPENAI_API_KEY',
  'OPENCODE_API_KEY', 'OPENROUTER_API_KEY', 'STT_URL', 'OLLAMA_URL', 'ALLOW_REMOTE_STT']) {
  delete process.env[key];
}

const { openDb } = await import('../../../src/store/db.js');
const { createWebServer } = await import('../../../src/web/server.js');
const { config: env } = await import('../../../src/config/env.js');

async function listen(server) {
  await new Promise((resolve, reject) => server.listen(0, '127.0.0.1', resolve).once('error', reject));
  return `http://127.0.0.1:${server.address().port}`;
}

function logoutExpired() {
  return 'Thu, 01 Jan 1970 00:00:00 GMT';
}

function normalizedCookie(header, db) {
  if (header === null) return null;
  const [cookie, ...attributes] = header.split('; ');
  const token = cookie.split('=')[1];
  if (!token) return header;
  assert.ok(/^parley_session=[0-9a-f]{64}$/.test(cookie));
  const row = db.sql.prepare('SELECT expires_at FROM sessions WHERE token = ?').get(token);
  assert.ok(row);
  const expiry = new Date(row.expires_at).toUTCString();
  assert.ok(attributes.includes(`Expires=${expiry}`));
  return ['parley_session=<token>', ...attributes.map(attr => attr === `Expires=${expiry}` ? 'Expires=<expiry>' : attr)].join('; ');
}

function normalizedJson(value) {
  if (Array.isArray(value)) return value.map(normalizedJson);
  if (value && typeof value === 'object') return Object.fromEntries(Object.entries(value).map(([key, item]) => [
    key, ['createdAt', 'created_at', 'deleted_at', 'expires_at', 'fetchedAt'].includes(key) && item != null
      ? '<time>' : normalizedJson(item),
  ]));
  return value;
}

if (reverse) {
  const handoff = JSON.parse(readFileSync(join(dir, 'rust-session.json'), 'utf8'));
  const db = openDb(join(dataDir, 'fixture.db'));
  const server = createServer(createWebServer({ db }));
  const base = await listen(server);
  try {
    const me = await fetch(`${base}/api/auth/me`, { headers: { cookie: handoff.cookie } });
    assert.equal(me.status, 200);
    assert.equal((await me.json()).user.username, 'rust-parity');
    const login = await fetch(`${base}/api/auth/login`, {
      method: 'POST', headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ username: 'rust-parity', password: handoff.password }),
    });
    assert.equal(login.status, 200);
    assert.ok(login.headers.has('set-cookie'));
  } finally {
    server.close();
    db.sql.close();
  }
} else {
  const { seedModern, startedAt } = await import('../store/seed.mjs');
  const { setGuildConfig } = await import('../../../src/store/config.js');
  const ids = seedModern(join(dir, 'seed.db'));
  const seed = openDb(join(dir, 'seed.db'));
  const initialPassword = secret();
  const memberPassword = secret();
  setGuildConfig(seed, 'fixture', { summarizerProvider: 'fake', summarizerFallbackProvider: null });
  const createMeeting = (guildId, channelName) => seed.createMeeting({ guildId, channelId: 'voice', channelName, startedAt });
  const source = createMeeting('fixture', 'Second merge source');
  seed.addAttendee(source, 'alex', 'Alex');
  seed.addUtterance({ meetingId: source, userId: 'alex', displayName: 'Alex', text: 'merge fixture', startMs: 1000, endMs: 1500 });
  const empty = createMeeting('fixture', 'No transcript');
  const doomed = createMeeting('fixture', 'Delete fixture');
  const broken = createMeeting('broken', 'Unavailable summarizer');
  const brokenSource = createMeeting('broken', 'Merge despite unavailable summarizer');
  seed.addUtterance({ meetingId: broken, userId: 'alex', displayName: 'Alex', text: 'fixture transcript', startMs: 0, endMs: 1000 });
  const todo = task => seed.listTodos('fixture', { includeDeleted: true }).find(t => t.task === task).id;
  const ownTodo = todo('publish notes');
  const pairTodo = todo('pair on tests');
  const otherTodo = todo('auto task');
  const removedTodo = todo('remove me');
  const users = seedAdminPassword(seed, initialPassword);
  const member = users.createUser({ username: 'route-member', password: memberPassword });
  const secondAdmin = users.createUser({ username: 'second-admin', password: secret(), isAdmin: true });
  seed.sql.close();
  copyFileSync(join(dir, 'seed.db'), join(dataDir, 'fixture.db'));
  writeFileSync(envPath, '# synthetic web API fixture\nOPENAI_API_KEY=\n');
  const baseline = openDb(join(dataDir, 'fixture.db'));

  const models = createServer((req, res) => {
    res.setHeader('content-type', 'application/json');
    res.end(JSON.stringify({ data: [{ id: 'gpt-4o-mini' }, { id: 'fixture-model' }] }));
  });
  const modelBase = await listen(models);
  env.ollama.url = 'http://127.0.0.1:1';
  for (const provider of [env.openai, env.opencode, env.openrouter]) provider.baseUrl = modelBase;
  const server = createServer(createWebServer({ db: baseline }));
  const base = await listen(server);

  const api = '/api';
  const g = `${api}/guilds/fixture`;
  const meeting = id => `${api}/meetings/${id}`;
  const user = id => `${api}/users/${id}`;
  const todoUrl = id => `${api}/todos/${id}`;
  const login = `${api}/auth/login`;
  const change = `${api}/auth/password`;
  const system = `${api}/system`;
  const adminPassword = secret();
  const routePassword = secret();
  const key = secret();
  const discord = secret();
  const requests = [];
  const put = (method, path, body, options = {}) => requests.push({ method, path, body, cookie: 'admin', ...options });
  const get = (path, options) => put('GET', path, undefined, options);

  get(`${api}/auth/me`, { cookie: null });
  get(`${api}/guilds`, { cookie: null });
  get(`${api}/users`, { cookie: null });
  put('POST', change, {}, { cookie: null });
  put('POST', login, { username: {}, password: 0 }, { cookie: null });
  put('POST', login, { username: '', password: true }, { cookie: null });
  put('POST', login, { username: 'admin', password: initialPassword }, { cookie: null, headers: { origin: 'https://another.invalid' } });
  put('POST', login, { username: 'admin', password: initialPassword }, { cookie: null, headers: { origin: 'bad-origin' } });
  put('POST', login, undefined, { cookie: null, raw: '{', headers: { 'content-type': 'application/json' } });
  put('POST', login, undefined, { cookie: null, raw: '{}', headers: { 'content-type': 'text/plain' } });
  put('POST', login, undefined, { cookie: null, raw: JSON.stringify({ padding: 'x'.repeat(102400) }), headers: { 'content-type': 'application/json' } });
  for (let i = 0; i < 6; i++) put('POST', login, { username: ['rate-limited'], password: secret() }, { cookie: null });
  put('POST', login, { username: [' ADMIN '], password: initialPassword }, { cookie: null, save: 'default', headers: { 'x-forwarded-proto': 'https, http' } });
  get(`${api}/auth/me`, { cookie: 'default' });
  get(`${api}/guilds`, { cookie: 'default' });
  get(`${api}/users`, { cookie: 'default' });
  put('POST', change, { newPassword: secret().slice(0, 3) }, { cookie: 'default' });
  put('POST', change, { newPassword: adminPassword }, { cookie: 'default', save: 'admin' });
  put('POST', change, { currentPassword: secret(), newPassword: adminPassword });
  get(`${api}/auth/me`, { cookie: 'default' });
  get(`${api}/auth/me`);
  get(`${api}/auth/me`, { cookie: null, headers: { cookie: `parley_session=${secret()}` } });
  get(`${api}/not-a-route`);

  for (const path of [
    `${api}/guilds`, `${g}/meetings`, `${g}/live`, `${g}/stats`, `${g}/todos`, `${g}/todos?open=1&assignee=__unassigned__`,
    `${g}/assignees`, `${g}/people`, `${g}/search`, `${g}/search?q=launch`, `${g}/config`,
    meeting(ids.first), meeting(ids.second), `${meeting(ids.first)}/export`, `${meeting(ids.first)}/export?format=md`,
    `${api}/providers/gemini/models`, `${api}/providers/openai/models`, `${api}/providers/opencode/models`,
    `${api}/providers/openrouter/models`, `${api}/providers/ollama/models?refresh=1`, `${api}/providers/bogus/models`,
    `${api}/commands`, `${system}/status`, `${api}/users`,
    meeting('bad-number'), `${meeting(9999)}/export`,
  ]) get(path);
  put('POST', `${g}/live/voice/stop`);
  put('POST', `${g}/meetings/${ids.first}/ask`, { question: '  What did we plan? ' });
  put('POST', `${g}/meetings/${ids.first}/ask`, {});
  put('POST', `${g}/meetings/${ids.first}/ask`, { question: true });
  put('POST', `${g}/meetings/9999/ask`, {});
  put('POST', `${g}/meetings/${broken}/ask`, { question: 'fixture question' });
  put('POST', `${meeting(9999)}/retry`);
  put('POST', `${meeting(empty)}/retry`);
  put('POST', `${meeting(broken)}/retry`);
  put('POST', `${meeting(ids.first)}/retry`);
  put('DELETE', meeting(9999));
  put('DELETE', meeting(doomed));
  put('POST', `${meeting(9999)}/merge`, {});
  put('POST', `${meeting(ids.first)}/merge`, { sourceIds: [ids.first, 0, 'NaN'] });
  put('POST', `${meeting(ids.first)}/merge`, { sourceIds: [[9999]] });
  put('POST', `${meeting(ids.first)}/merge`, { sourceIds: [5] });
  put('POST', `${meeting(ids.first)}/merge`, { sourceIds: [String(source)] });
  put('POST', `${meeting(broken)}/merge`, { sourceIds: [brokenSource] });

  put('PATCH', todoUrl(ownTodo), { assignees: 'x' });
  put('PATCH', todoUrl(ownTodo), { task: '  ' });
  put('PATCH', todoUrl(ownTodo), { task: 'pair on tests', assignees: [{ userId: 'dana' }, { userId: 'omar' }] });
  put('PATCH', todoUrl(9999), { done: 'yes' });
  put('PATCH', todoUrl(ownTodo), { done: [], task: 42, assignees: [{ userId: 'dana' }, { name: 123 }] });
  put('DELETE', todoUrl(9999));
  put('DELETE', todoUrl(otherTodo));
  put('POST', `${todoUrl(9999)}/restore`);
  put('POST', `${todoUrl(removedTodo)}/restore`);
  put('POST', `${todoUrl(otherTodo)}/restore`);
  put('POST', `${api}/todos/merge`, { ids: 3 });
  put('POST', `${api}/todos/merge`, { ids: [ownTodo, 0] });
  put('POST', `${api}/todos/merge`, { ids: [ownTodo, 9999] });
  put('POST', `${api}/todos/merge`, { ids: [String(ownTodo), [pairTodo]] });

  put('PATCH', `${g}/config`, { provider: 'fake' });
  put('PATCH', `${g}/config`, { sttProvider: 'openai' });
  put('PATCH', `${g}/config`, { provider: 'ollama', model: 314, notesChannelId: 9, summaryPrompt: '  Fixture prompt  ', useThread: [], autoJoin: '' });
  get(`${g}/config`);
  put('PUT', `${api}/providers/ollama/key`, { key });
  put('PUT', `${api}/providers/openai/key`, { key: secret() });
  put('PUT', `${api}/providers/openai/key`, { key });
  get(`${api}/providers/openai/models?refresh=1`);
  put('PATCH', `${g}/config`, { sttProvider: 'openai', sttModel: 'gpt-transcribe', summaryPrompt: null });
  put('PUT', `${api}/providers/openai/key`, { key: [] });
  put('PUT', `${api}/providers/opencode/key`, { key });
  put('PUT', `${system}/connection`, { discordToken: 17 });
  put('PUT', `${system}/connection`, { sttUrl: 'not a url' });
  put('PUT', `${system}/connection`, { sttUrl: 'ftp://127.0.0.1' });
  put('PUT', `${system}/connection`, { sttUrl: 'http://0.0.0.0' });
  put('PUT', `${system}/connection`, { discordToken: discord, discordClientId: '1234', sttUrl: 'http://127.0.0.1:1' });
  get(`${system}/status`);
  put('POST', `${system}/bot/start`);
  put('POST', `${system}/sidecar/status`);

  put('POST', login, { username: 'route-member', password: memberPassword }, { cookie: null, save: 'member' });
  get(`${api}/users`, { cookie: 'member' });
  put('DELETE', meeting(ids.first), undefined, { cookie: 'member' });
  put('PATCH', `${g}/config`, {}, { cookie: 'member' });
  put('POST', `${api}/users`, { username: '' });
  put('POST', `${api}/users`, { username: 'temp', password: secret().slice(0, 5) });
  put('POST', `${api}/users`, { username: ' NEW-FIXTURE ', email: 42, password: routePassword, isAdmin: false });
  put('POST', `${api}/users`, { username: 'new-fixture', password: routePassword });
  const newUser = secondAdmin.id + 1;
  put('POST', `${user(9999)}/password`, { password: routePassword });
  put('POST', `${user(newUser)}/password`, { password: secret().slice(0, 5) });
  put('POST', login, { username: 'new-fixture', password: routePassword }, { cookie: null, save: 'created' });
  put('POST', `${user(newUser)}/password`, { password: `${routePassword}-rotated` });
  get(`${api}/auth/me`, { cookie: 'created' });
  put('PATCH', user(9999), {});
  put('PATCH', user(newUser), { email: false, isAdmin: [] });
  put('DELETE', user(9999));
  put('DELETE', user(1));
  put('DELETE', user(secondAdmin.id));
  put('DELETE', user(newUser));
  put('PATCH', user(1), { isAdmin: false });
  put('PATCH', user(member.id), { email: ' fixture@example.invalid ' });
  put('POST', `${api}/auth/logout`, undefined, { cookie: 'member', headers: { 'x-forwarded-proto': 'https' } });
  get(`${api}/auth/me`, { cookie: 'member' });

  try {
    const fixedNow = Date.now();
    Date.now = () => fixedNow;
    const cookies = new Map();
    const expected = [];
    for (const { method, path, body, cookie, save, raw, headers } of requests) {
      const res = await fetch(base + path, {
        method,
        headers: { ...(body === undefined ? {} : { 'content-type': 'application/json' }),
          ...(cookie ? { cookie: cookies.get(cookie) } : {}), ...headers },
        body: raw ?? (body === undefined ? undefined : JSON.stringify(body)),
      });
      const contentType = res.headers.get('content-type')?.split(';')[0] ?? null;
      const setCookie = res.headers.get('set-cookie');
      if (save) {
        assert.ok(setCookie);
        cookies.set(save, setCookie.split(';')[0]);
      }
      const text = await res.text();
      assert.ok(![key, discord].some(secret => text.includes(secret)), 'a Node response exposed a secret');
      const payload = contentType === 'application/json' ? JSON.parse(text) : contentType === 'text/markdown' ? text : null;
      const cookieAttrs = normalizedCookie(setCookie, baseline);
      if (setCookie?.startsWith('parley_session=;')) assert.ok(setCookie.includes(logoutExpired()));
      expected.push({
        status: res.status, contentType,
        disposition: res.headers.get('content-disposition'), retryAfter: res.headers.get('retry-after'),
        cookie: cookieAttrs, body: normalizedJson(payload),
      });
    }
    writeFileSync(join(dir, 'requests.json'), JSON.stringify(requests));
    writeFileSync(join(dir, 'expected.json'), JSON.stringify(expected));
    writeFileSync(join(dir, 'node-session.json'), JSON.stringify({ cookie: cookies.get('admin'), password: adminPassword, providerKey: key, discordToken: discord }));
    if (!process.argv[2]) process.stdout.write(`${dir}\n`);
  } finally {
    server.close();
    models.close();
    baseline.sql.close();
  }
}

// Test scripts/update.sh with a bare origin, a user clone, and stub build commands.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { execFileSync, spawnSync } from 'node:child_process';
import { mkdtempSync, mkdirSync, copyFileSync, writeFileSync, readFileSync, symlinkSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';

const SCRIPT = new URL('../scripts/update.sh', import.meta.url).pathname;
// Throwaway fixture repos: ignore the developer's global/system git config
// (hooks, signing, identity) so the test behaves the same on every machine.
const ENV = { ...process.env, GIT_CONFIG_GLOBAL: '/dev/null', GIT_CONFIG_NOSYSTEM: '1' };
const git = (cwd, ...args) => execFileSync('git', ['-c', 'user.name=t', '-c', 'user.email=t@t', ...args], { cwd, env: ENV, encoding: 'utf8' });

function setup({ docker = 'none', cargo = true, node = 'none' } = {}) {
  const root = mkdtempSync(join(tmpdir(), 'parley-update-'));
  const origin = join(root, 'origin.git');
  const seed = join(root, 'seed');
  const user = join(root, 'user');
  const bin = join(root, 'bin');
  const log = join(root, 'calls');
  mkdirSync(bin);
  writeFileSync(log, '');
  for (const command of ['bash', 'dirname', 'git', 'grep']) {
    const path = execFileSync('sh', ['-c', 'command -v "$1"', 'sh', command], { encoding: 'utf8' }).trim();
    symlinkSync(path, join(bin, command));
  }
  function stub(command, body = '') {
    writeFileSync(join(bin, command), `#!/bin/sh\n${body}\n`, { mode: 0o755 });
  }
  for (const command of ['docker', 'npm', ...(cargo ? ['cargo'] : [])]) {
    const record = `printf '%s %s\\n' '${command}' "$*" >> "$PARLEY_UPDATE_TEST_LOG"`;
    stub(command, command === 'docker' ? `${record}
case "$*" in
  'compose ps --services --status running') [ '${docker}' = running ] && echo bot ;;
  'compose ps --all --services') [ '${docker}' != none ] && echo bot ;;
esac` : record);
  }
  const legacyEntry = join('src', 'index.js');
  stub('pgrep', node === 'none' ? 'exit 1' : `echo "123 node --env-file=.env ${legacyEntry}"`);
  stub('readlink', `[ "$1" = /proc/123/cwd ] && printf '%s\\n' "$PARLEY_UPDATE_TEST_NODE_CWD"`);
  git(root, 'init', '-q', '--bare', '-b', 'master', origin);
  git(root, 'clone', '-q', origin, seed);
  mkdirSync(join(seed, 'scripts'));
  copyFileSync(SCRIPT, join(seed, 'scripts/update.sh'));
  writeFileSync(join(seed, '.gitignore'), '*.db\n');
  writeFileSync(join(seed, 'app.js'), 'v1\n');
  git(seed, 'add', '.');
  git(seed, 'commit', '-q', '-m', 'v1');
  git(seed, 'push', '-q', 'origin', 'master');
  git(root, 'clone', '-q', origin, user);
  function run(...args) {
    const result = spawnSync('bash', ['scripts/update.sh', ...args], {
      cwd: user,
      env: {
        ...ENV,
        PATH: bin,
        PARLEY_UPDATE_TEST_LOG: log,
        PARLEY_UPDATE_TEST_NODE_CWD: node === 'here' ? user : seed,
      },
      encoding: 'utf8',
    });
    const calls = readFileSync(log, 'utf8').trimEnd();
    return { ...result, calls: calls ? calls.split('\n') : [] };
  }
  return { seed, user, run };
}

function pushNewVersion(seed) {
  writeFileSync(join(seed, 'app.js'), 'v2\n');
  git(seed, 'commit', '-q', '-am', 'v2');
  git(seed, 'push', '-q', 'origin', 'master');
}

test('update.sh exits cleanly when already up to date, ignoring runtime files', () => {
  const { user, run } = setup();
  writeFileSync(join(user, 'meetings.db'), 'meeting data');
  const r = run();
  assert.equal(r.status, 0, r.stderr);
  assert.match(r.stdout, /already up to date/);
  assert.deepEqual(r.calls, []);
  assert.equal(readFileSync(join(user, 'meetings.db'), 'utf8'), 'meeting data');
});

test('update.sh --rebuild rebuilds an up-to-date checkout', () => {
  const { run } = setup();
  const r = run('--rebuild');
  assert.equal(r.status, 0, r.stderr);
  assert.deepEqual(r.calls, [
    'docker compose ps --services --status running',
    'docker compose ps --all --services',
    'cargo build --release --locked -p parley',
    'npm run web:build',
  ]);
});

test('update.sh replaces running Docker containers and removes orphans', () => {
  const { run } = setup({ docker: 'running' });
  const r = run('--rebuild');
  assert.equal(r.status, 0, r.stderr);
  assert.deepEqual(r.calls, [
    'docker compose ps --services --status running',
    'docker compose up -d --build --remove-orphans',
  ]);
});

test('update.sh rebuilds stopped Docker containers without starting them', () => {
  const { run } = setup({ docker: 'stopped' });
  const r = run('--rebuild');
  assert.equal(r.status, 0, r.stderr);
  assert.deepEqual(r.calls, [
    'docker compose ps --services --status running',
    'docker compose ps --all --services',
    'docker compose build',
  ]);
});

test('update.sh points to the prebuilt release when cargo is unavailable', () => {
  const { run } = setup({ cargo: false });
  const r = run('--rebuild');
  assert.equal(r.status, 1);
  assert.match(r.stderr, /cargo is unavailable.*README\.md/);
  assert.deepEqual(r.calls, [
    'docker compose ps --services --status running',
    'docker compose ps --all --services',
  ]);
});

test('update.sh warns when the legacy bot is running from this checkout', () => {
  const { run } = setup({ node: 'here' });
  const r = run('--rebuild');
  assert.equal(r.status, 0, r.stderr);
  assert.match(r.stderr, /stop the Node bot before you start Parley/);
});

test('update.sh ignores a relative Node bot command from another checkout', () => {
  const { run } = setup({ node: 'elsewhere' });
  const r = run('--rebuild');
  assert.equal(r.status, 0, r.stderr);
  assert.equal(r.stderr, '');
});

test('update.sh fast-forwards to the new version and prints how to roll back', () => {
  const { seed, user, run } = setup();
  pushNewVersion(seed);
  const prev = git(user, 'rev-parse', '--short', 'HEAD').trim();
  const r = run();
  assert.equal(r.status, 0, r.stderr);
  assert.equal(readFileSync(join(user, 'app.js'), 'utf8'), 'v2\n');
  assert.match(r.stdout, new RegExp(`previous checkout was ${prev}`));
  assert.match(r.stdout, /git reset --hard v2\.1\.0/);
});

test('update.sh hands off the rebuild to the merged script', () => {
  const { seed, user, run } = setup();
  const prev = git(user, 'rev-parse', '--short', 'HEAD').trim();
  writeFileSync(join(seed, 'scripts/update.sh'), '#!/usr/bin/env bash\nprintf "%s\\n" "$@"\n');
  pushNewVersion(seed);
  const r = run();
  assert.equal(r.status, 0, r.stderr);
  assert.deepEqual(r.stdout.trimEnd().split('\n').slice(-2), ['--rebuild', prev]);
  assert.deepEqual(r.calls, []);
});

test('update.sh refuses to update over local edits to tracked files', () => {
  const { seed, user, run } = setup();
  pushNewVersion(seed);
  // Edit a file the update does not touch, so git alone would merge over it.
  writeFileSync(join(user, '.gitignore'), '*.db\nmine\n');
  const before = git(user, 'rev-parse', 'HEAD');
  const r = run();
  assert.equal(r.status, 1);
  assert.match(r.stderr, /local changes; commit or stash/);
  assert.equal(git(user, 'rev-parse', 'HEAD'), before);
});

test('update.sh refuses when the checkout has local commits', () => {
  const { seed, user, run } = setup();
  pushNewVersion(seed);
  writeFileSync(join(user, 'mine.txt'), 'x\n');
  git(user, 'add', 'mine.txt');
  git(user, 'commit', '-q', '-m', 'local');
  const before = git(user, 'rev-parse', 'HEAD');
  const r = run();
  assert.equal(r.status, 1);
  assert.match(r.stderr, /local commit/);
  assert.equal(git(user, 'rev-parse', 'HEAD'), before);
});

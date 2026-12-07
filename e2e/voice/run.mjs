#!/usr/bin/env node
// Voice e2e runner: starts the recorder under test with the e2e bot token and a
// throwaway DATA_DIR, plays each scenario through the feeder bots, waits for the
// meeting to finish processing, and scores the transcripts in its database.
// Usage: npm run e2e:voice -- [--scenario name ...] [--runtime node|rust] [--soak]
import { spawn } from 'node:child_process';
import { existsSync, mkdtempSync, mkdirSync, readFileSync, rmSync, writeFileSync, createWriteStream } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { parseArgs, parseEnv } from 'node:util';
import { DatabaseSync } from 'node:sqlite';
import { openDb } from '../../src/store/db.js';
import { setGuildConfig } from '../../src/store/config.js';
import { Feeders } from './feeders.mjs';
import { SCENARIOS, soakScenario, expectedSpeech } from './scenarios.mjs';
import { scoreMeeting, passes } from './score.mjs';

const ROOT = new URL('../..', import.meta.url).pathname;
const HERE = new URL('.', import.meta.url).pathname;
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

const { values: args } = parseArgs({ options: {
  scenario: { type: 'string', multiple: true },
  runtime: { type: 'string', default: 'node' },
  soak: { type: 'boolean', default: false },
  'max-wer': { type: 'string', default: '0.25' },
  'max-misattribution': { type: 'string', default: '0.02' },
  keep: { type: 'boolean', default: false },
} });

function loadE2eEnv() {
  const path = join(ROOT, '.env.e2e');
  if (!existsSync(path)) throw new Error('.env.e2e is missing; see e2e/voice/README.md for the one-time setup.');
  const env = parseEnv(readFileSync(path, 'utf8'));
  const required = ['E2E_GUILD_ID', 'E2E_VOICE_CHANNEL_ID', 'E2E_RECORDER_TOKEN', 'E2E_RECORDER_CLIENT_ID', 'E2E_FEEDER_TOKENS'];
  const missing = required.filter((k) => !env[k]);
  if (missing.length) throw new Error(`.env.e2e is missing: ${missing.join(', ')}`);
  // Never record with the production bot: refuse if the e2e recorder token is the repo's DISCORD_TOKEN.
  const repoEnv = join(ROOT, '.env');
  if (existsSync(repoEnv) && parseEnv(readFileSync(repoEnv, 'utf8')).DISCORD_TOKEN === env.E2E_RECORDER_TOKEN) {
    throw new Error('E2E_RECORDER_TOKEN matches the production DISCORD_TOKEN in .env; use a separate test bot.');
  }
  env.feederTokens = env.E2E_FEEDER_TOKENS.split(',').map((t) => t.trim()).filter(Boolean);
  if (env.feederTokens.length < 3) throw new Error('E2E_FEEDER_TOKENS needs 3 comma-separated feeder bot tokens.');
  return env;
}

function recorderCommand(runtime) {
  if (runtime === 'node') return [process.execPath, [join(ROOT, 'src/index.js')]];
  if (runtime === 'rust') {
    const bin = process.env.E2E_RUST_BIN || join(ROOT, 'target/release/parley');
    if (!existsSync(bin)) throw new Error(`Rust recorder not found at ${bin}; build it or set E2E_RUST_BIN.`);
    return [bin, []];
  }
  throw new Error(`unknown --runtime ${runtime}`);
}

// Starts the recorder in the empty DATA_DIR. Its cwd is DATA_DIR too, because
// src/config/env.js loads ./.env with override, and the repo .env holds the
// production token.
async function startRecorder({ e2e, dataDir, feederIds, logPath }) {
  const [cmd, cmdArgs] = recorderCommand(args.runtime);
  const env = {
    PATH: process.env.PATH, HOME: process.env.HOME,
    DISCORD_TOKEN: e2e.E2E_RECORDER_TOKEN, DISCORD_CLIENT_ID: e2e.E2E_RECORDER_CLIENT_ID,
    DATA_DIR: dataDir, WEB_UI: '0', E2E_SPEAKER_BOT_IDS: feederIds.join(','),
    // Its own sidecar port, so the test never shares or stops a production sidecar on 8000.
    STT_URL: 'http://127.0.0.1:8765', STT_IDLE_UNLOAD_SECONDS: '0',
  };
  // Own process group, so stopping it also stops the sidecar it spawned.
  const child = spawn(cmd, cmdArgs, { cwd: dataDir, env, stdio: ['ignore', 'pipe', 'pipe'], detached: true });
  const log = createWriteStream(logPath);
  child.stdout.pipe(log); child.stderr.pipe(log);
  // Readiness contract for any runtime: print "Logged in as" once the gateway is ready.
  await new Promise((resolve, reject) => {
    const timer = setTimeout(() => reject(new Error(`recorder not ready in 60 s; see ${logPath}`)), 60_000);
    child.stdout.on('data', (d) => { if (String(d).includes('Logged in as')) { clearTimeout(timer); resolve(); } });
    child.on('exit', (code) => { clearTimeout(timer); reject(new Error(`recorder exited (${code}); see ${logPath}`)); });
  });
  return child;
}

function latestMeeting(dbPath) {
  const db = new DatabaseSync(dbPath, { readOnly: true });
  try { return db.prepare('SELECT id, status FROM meetings ORDER BY id DESC LIMIT 1').get(); } finally { db.close(); }
}

function utterancesOf(dbPath, meetingId) {
  const db = new DatabaseSync(dbPath, { readOnly: true });
  try { return db.prepare('SELECT user_id, start_ms, text FROM utterances WHERE meeting_id = ?').all(meetingId); } finally { db.close(); }
}

async function runScenario(name, scenario, { feeders, dbPath, references }) {
  const before = latestMeeting(dbPath)?.id ?? 0;
  const t0 = Date.now();
  const plays = [];
  for (const step of [...scenario.steps].sort((a, b) => a.at - b.at)) {
    await sleep(Math.max(0, t0 + step.at * 1000 - Date.now()));
    if (step.do === 'join') await feeders.join(step.f);
    else if (step.do === 'leave') feeders.leave(step.f);
    else plays.push(feeders.play(step.f, step.seg));
  }
  await Promise.all(plays);

  // Wait for the recorder to finish transcribing (CPU transcription can take minutes).
  const deadline = Date.now() + 20 * 60_000;
  let meeting;
  for (;;) {
    meeting = latestMeeting(dbPath);
    if (meeting && meeting.id > before && !['recording', 'processing'].includes(meeting.status)) break;
    if (Date.now() > deadline) throw new Error(`${name}: no finished meeting after 20 min (last: ${JSON.stringify(meeting)})`);
    await sleep(2000);
  }

  const expected = expectedSpeech(scenario, references);
  const speakers = [...expected].map(([f, reference]) => ({ f, userId: feeders.userId(f), reference }));
  const score = scoreMeeting({ speakers, utterances: utterancesOf(dbPath, meeting.id) });
  const unscored = new Set((scenario.unscored || []).map((f) => feeders.userId(f)));
  const gated = { ...score, perSpeaker: score.perSpeaker.filter((p) => !unscored.has(p.userId)) };
  const ok = passes(gated, { maxWer: Number(args['max-wer']), maxMisattribution: Number(args['max-misattribution']) });
  return { name, about: scenario.about, meetingId: meeting.id, status: meeting.status, ok, ...score,
    perSpeaker: score.perSpeaker.map((p) => ({ ...p, feeder: speakers.find((s) => s.userId === p.userId).f, gated: !unscored.has(p.userId) })) };
}

function printTable(results) {
  for (const r of results) {
    console.log(`\n${r.ok ? 'PASS' : 'FAIL'}  ${r.name}: ${r.about} (meeting ${r.meetingId}, ${r.status})`);
    console.log(`      misattributed words: ${(r.misattributionRate * 100).toFixed(1)}%`);
    for (const p of r.perSpeaker) {
      console.log(`      feeder ${p.feeder}: WER ${(p.wer * 100).toFixed(1)}%, ${p.recordedWords}/${p.referenceWords} words${p.gated ? '' : ' (not gated)'}`);
    }
  }
}

async function main() {
  const e2e = loadE2eEnv();
  const names = args.scenario?.length ? args.scenario : Object.keys(SCENARIOS);
  const scenarios = names.map((n) => [n, SCENARIOS[n] ?? (() => { throw new Error(`unknown scenario ${n}`); })()]);
  if (args.soak) scenarios.push(['soak', soakScenario(30)]);

  const references = JSON.parse(readFileSync(join(HERE, 'clips/references.json'), 'utf8'));
  const stamp = new Date().toISOString().replace(/[:.]/g, '-');
  const reportsDir = join(HERE, 'reports');
  mkdirSync(reportsDir, { recursive: true });
  const dataDir = mkdtempSync(join(tmpdir(), 'parley-e2e-'));
  const dbPath = join(dataDir, 'meetings.db');

  // Seed the test server's config: auto-join, a fast model, and the fake
  // summarizer (the suite scores transcripts, so it needs no API key).
  const db = openDb(dbPath);
  setGuildConfig(db, e2e.E2E_GUILD_ID, {
    autoJoin: true, whisperModel: 'base', language: 'en', notesChannelId: e2e.E2E_TEXT_CHANNEL_ID || null,
    summarizerProvider: 'fake', summarizerFallbackProvider: null,
  });
  db.sql.close();

  const feeders = new Feeders({ tokens: e2e.feederTokens.slice(0, 3), guildId: e2e.E2E_GUILD_ID,
    channelId: e2e.E2E_VOICE_CHANNEL_ID, clipsDir: join(HERE, 'clips') });
  let recorder;
  const results = [];
  try {
    const feederIds = await feeders.login();
    recorder = await startRecorder({ e2e, dataDir, feederIds, logPath: join(reportsDir, `${stamp}-${args.runtime}.log`) });
    for (const [name, sc] of scenarios) {
      console.log(`running ${name}...`);
      results.push(await runScenario(name, sc, { feeders, dbPath, references }));
      await sleep(5000); // let the recorder settle before the next meeting
    }
  } finally {
    await feeders.destroy().catch(() => {});
    if (recorder?.exitCode === null) { try { process.kill(-recorder.pid, 'SIGTERM'); } catch {} }
    if (!args.keep) rmSync(dataDir, { recursive: true, force: true });
    else console.log(`kept data dir: ${dataDir}`);
  }

  const report = { runtime: args.runtime, at: new Date().toISOString(),
    thresholds: { maxWer: Number(args['max-wer']), maxMisattribution: Number(args['max-misattribution']) }, results };
  const reportPath = join(reportsDir, `${stamp}-${args.runtime}.json`);
  writeFileSync(reportPath, JSON.stringify(report, null, 2));
  printTable(results);
  console.log(`\nreport: ${reportPath}`);
  process.exitCode = results.every((r) => r.ok) ? 0 : 1;
}

main().catch((e) => { console.error(`e2e:voice: ${e.message}`); process.exitCode = 1; });

#!/usr/bin/env node
// Voice e2e runner: starts the recorder under test with the e2e bot token and a
// throwaway DATA_DIR, plays each scenario through the feeder bots, waits for the
// meetings to finish processing, and scores the transcripts in its database.
// Usage: npm run e2e:voice -- [--scenario name ...] [--runtime rust|rust-capture] [--soak [--soak-minutes N]] [--repeat N] [--keep-audio]
// rust-capture runs the recorder example and uses the Rust retry pipeline.
import { spawn } from 'node:child_process';
import { existsSync, mkdtempSync, mkdirSync, readFileSync, rmSync, writeFileSync, createWriteStream } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { createInterface } from 'node:readline';
import { parseArgs, parseEnv } from 'node:util';
import { DatabaseSync } from 'node:sqlite';
import { Feeders } from './feeders.mjs';
import { SCENARIOS, soakScenario, expectedSpeech } from './scenarios.mjs';
import { scoreMeeting, passes } from './score.mjs';
import { sampleGroup, sampleIdleRecorderMb, isHealLine, parseMemAvailableMb } from './memory.mjs';
import { capturedAudio } from './captured-audio.mjs';

const ROOT = new URL('../..', import.meta.url).pathname;
const HERE = new URL('.', import.meta.url).pathname;
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

const { values: args } = parseArgs({ options: {
  scenario: { type: 'string', multiple: true },
  runtime: { type: 'string', default: 'rust' },
  soak: { type: 'boolean', default: false },
  'soak-minutes': { type: 'string', default: '30' },
  'max-wer': { type: 'string', default: '0.25' },
  'max-misattribution': { type: 'string', default: '0.02' },
  keep: { type: 'boolean', default: false },
  'keep-audio': { type: 'boolean', default: false },
  repeat: { type: 'string', default: '1' },
  'idle-seconds': { type: 'string', default: '20' },
  'min-free-mb': { type: 'string', default: '3000' },
} });

function loadE2eEnv() {
  const path = join(ROOT, '.env.e2e');
  if (!existsSync(path)) throw new Error('.env.e2e is missing; see e2e/voice/README.md for the one-time setup.');
  const env = parseEnv(readFileSync(path, 'utf8'));
  const required = ['E2E_GUILD_ID', 'E2E_VOICE_CHANNEL_ID', 'E2E_RECORDER_TOKEN', 'E2E_RECORDER_CLIENT_ID', 'E2E_FEEDER_TOKENS'];
  const missing = required.filter((k) => !env[k]);
  if (missing.length) throw new Error(`.env.e2e is missing: ${missing.join(', ')}`);
  env.channelIds = [env.E2E_VOICE_CHANNEL_ID, env.E2E_VOICE_CHANNEL_2_ID];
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
  if (runtime === 'rust' || runtime === 'rust-capture') {
    const bin = process.env.E2E_RUST_BIN || join(ROOT, 'target/release', runtime === 'rust' ? 'parley' : 'examples/e2e_recorder');
    if (!existsSync(bin)) throw new Error(`Rust recorder not found at ${bin}; build it or set E2E_RUST_BIN.`);
    return [bin, []];
  }
  throw new Error(`unknown --runtime ${runtime}`);
}

// A temporary working directory keeps the recorder away from the production .env.
async function startRecorder({ e2e, dataDir, feederIds, logPath }) {
  const [cmd, cmdArgs] = recorderCommand(args.runtime);
  const env = {
    PATH: process.env.PATH, HOME: process.env.HOME,
    DISCORD_TOKEN: e2e.E2E_RECORDER_TOKEN, DISCORD_CLIENT_ID: e2e.E2E_RECORDER_CLIENT_ID,
    DATA_DIR: dataDir, WEB_UI: '0', E2E_SPEAKER_BOT_IDS: feederIds.join(','),
    // Its own sidecar port, so the test never shares or stops a production sidecar on 8000.
    STT_URL: 'http://127.0.0.1:8765', STT_IDLE_UNLOAD_SECONDS: '0',
  };
  if (args.runtime === 'rust') env.RUST_LOG = 'info,voice_capture=debug';
  // Own process group, so stopping it also stops the sidecar it spawned.
  const child = spawn(cmd, cmdArgs, { cwd: dataDir, env, stdio: ['ignore', 'pipe', 'pipe'], detached: true });
  const log = createWriteStream(logPath);
  child.stdout.pipe(log); child.stderr.pipe(log);
  child.heals = 0;
  for (const s of [child.stdout, child.stderr]) {
    createInterface({ input: s }).on('line', (line) => { if (isHealLine(line)) child.heals++; });
  }
  // Readiness contract for any runtime: print "Logged in as" once the gateway is ready.
  await new Promise((resolve, reject) => {
    const timer = setTimeout(() => reject(new Error(`recorder not ready in 60 s; see ${logPath}`)), 60_000);
    child.stdout.on('data', (d) => { if (String(d).includes('Logged in as')) { clearTimeout(timer); resolve(); } });
    child.on('exit', (code) => { clearTimeout(timer); reject(new Error(`recorder exited (${code}); see ${logPath}`)); });
  });
  return child;
}

function seedConfig(dbPath, e2e) {
  const db = new DatabaseSync(dbPath);
  try {
    db.exec(readFileSync(join(ROOT, 'crates/store/src/schema.sql'), 'utf8'));
    db.prepare(`INSERT INTO guild_config
      (guild_id, auto_join, stt_provider, whisper_model, language, notes_channel_id, summarizer_provider)
      VALUES (?, 1, 'sidecar', 'base', 'en', ?, 'fake')`)
      .run(e2e.E2E_GUILD_ID, e2e.E2E_TEXT_CHANNEL_ID || null);
  } finally {
    db.close();
  }
}

function latestMeetingId(dbPath) {
  const db = new DatabaseSync(dbPath, { readOnly: true });
  try { return db.prepare('SELECT COALESCE(MAX(id), 0) AS id FROM meetings').get().id; } finally { db.close(); }
}

function meetingsAfter(dbPath, id) {
  const db = new DatabaseSync(dbPath, { readOnly: true });
  try {
    return db.prepare('SELECT id, channel_id, status, ended_at FROM meetings WHERE id > ? ORDER BY id').all(id);
  } finally { db.close(); }
}

function utterancesOf(dbPath, meetingId) {
  const db = new DatabaseSync(dbPath, { readOnly: true });
  try { return db.prepare('SELECT user_id, start_ms, text FROM utterances WHERE meeting_id = ?').all(meetingId); } finally { db.close(); }
}

function transcribeCaptured(meetingId, dataDir) {
  const bin = join(ROOT, 'target/release/examples/e2e_transcribe');
  return new Promise((resolve, reject) => {
    // The Rust example reads only the explicit test settings and finds the sidecar in ROOT.
    const child = spawn(bin, [String(meetingId)], {
      cwd: ROOT, stdio: 'inherit',
      env: { PATH: process.env.PATH, HOME: process.env.HOME, DATA_DIR: dataDir, STT_URL: 'http://127.0.0.1:8765' },
    });
    child.on('error', reject);
    child.on('exit', (code, signal) => {
      if (code === 0) resolve();
      else reject(new Error(`transcribe meeting ${meetingId} exited with ${signal ?? code}`));
    });
  });
}

async function runScenario(name, scenario, { feeders, dbPath, dataDir, references, recorder, memory, keepAudioDir }) {
  const before = latestMeetingId(dbPath);
  const expected = [...expectedSpeech(scenario, references)];
  const steps = [...scenario.steps].sort((a, b) => a.at - b.at);
  const healsBefore = recorder.heals;
  memory.scenario = [];
  const t0 = Date.now();
  const plays = [];
  for (const step of steps) {
    await sleep(Math.max(0, t0 + step.at * 1000 - Date.now()));
    if (step.do === 'join') await feeders.join(step.f);
    else if (step.do === 'move') await feeders.move(step.f, step.channel);
    else if (step.do === 'leave') feeders.leave(step.f);
    else plays.push(feeders.play(step.f, step.seg));
  }
  await Promise.all(plays);

  // Wait for the recorder to finish transcribing (CPU transcription can take minutes).
  const deadline = Date.now() + 20 * 60_000;
  const errors = [];
  const audio = new Map();
  const finished = (m) => !['recording', 'processing'].includes(m.status);
  let meetings;
  for (;;) {
    meetings = meetingsAfter(dbPath, before);
    if (meetings.length && meetings.every(finished)) break;
    if (Date.now() > deadline) {
      errors.push('Timed out after 20 min waiting for new meetings to finish.');
      break;
    }
    const captured = args.runtime === 'rust-capture' && meetings.find((m) => m.status === 'processing' && m.ended_at);
    if (captured) {
      const id = String(captured.id);
      const keepDir = keepAudioDir && (expected.length > 1 ? join(keepAudioDir, name, id) : join(keepAudioDir, name));
      audio.set(captured.id, await capturedAudio(join(dataDir, 'audio', id), keepDir));
      await transcribeCaptured(captured.id, dataDir);
      continue;
    }
    await sleep(2000);
  }

  if (meetings.length !== expected.length) {
    errors.push(`Expected ${expected.length} new meeting(s), found ${meetings.length}.`);
  }
  const lastStepTime = t0 + steps.at(-1).at * 1000;
  const unscored = new Set((scenario.unscored || []).map((f) => feeders.userId(f)));
  const thresholds = { maxWer: Number(args['max-wer']), maxMisattribution: Number(args['max-misattribution']) };
  const scores = meetings.map((meeting, i) => {
    const result = { meetingId: meeting.id, status: meeting.status, channelId: meeting.channel_id };
    if (i >= expected.length) return result;
    const [channel, speech] = expected[i];
    const channelId = feeders.channelIds[channel - 1];
    if (meeting.channel_id !== channelId) {
      errors.push(`Meeting ${meeting.id} used channel ${meeting.channel_id}, expected ${channelId}.`);
    }
    if (i < expected.length - 1 && !(Date.parse(meeting.ended_at) < lastStepTime)) {
      errors.push(`Meeting ${meeting.id} did not end before the final step.`);
    }
    if (!finished(meeting)) return result;
    const speakers = [...speech].map(([f, reference]) => ({ f, userId: feeders.userId(f), reference }));
    const score = scoreMeeting({ speakers, utterances: utterancesOf(dbPath, meeting.id) });
    const gated = { ...score, perSpeaker: score.perSpeaker.filter((p) => !unscored.has(p.userId)) };
    if (!passes(gated, thresholds)) errors.push(`Meeting ${meeting.id} did not meet the speech thresholds.`);
    return { ...result, ...score, perSpeaker: score.perSpeaker.map((p) => ({
      ...p,
      feeder: speakers.find((s) => s.userId === p.userId).f,
      gated: !unscored.has(p.userId),
      ...(args.runtime === 'rust-capture' && (audio.get(meeting.id)?.get(p.userId) ?? { pcmSeconds: 0, turns: 0 })),
    })) };
  });
  const peak = (k) => Math.round(Math.max(0, ...memory.scenario.map((s) => s[k])));
  return { name, about: scenario.about, ok: errors.length === 0, errors,
    heals: recorder.heals - healsBefore, peakRecorderMb: peak('recorderMb'), peakSidecarMb: peak('sidecarMb'),
    ...(expected.length === 1 && scores.length === 1 ? scores[0] : { meetings: scores }) };
}

function printTable(results) {
  for (const r of results) {
    const single = r.meetings ? '' : ` (meeting ${r.meetingId}, ${r.status})`;
    console.log(`\n${r.ok ? 'PASS' : 'FAIL'}  ${r.name}: ${r.about}${single}`);
    const resources = `heals: ${r.heals}, peak RSS recorder ${r.peakRecorderMb} MB, sidecar ${r.peakSidecarMb} MB`;
    if (r.meetings || !r.perSpeaker) console.log(`      ${resources}`);
    for (const error of r.errors) console.log(`      ${error}`);
    for (const m of r.meetings ?? [r]) {
      if (r.meetings) console.log(`      meeting ${m.meetingId} (${m.status}), channel ${m.channelId}`);
      if (!m.perSpeaker) continue;
      console.log(`      misattributed words: ${(m.misattributionRate * 100).toFixed(1)}%${single ? `, ${resources}` : ''}`);
      for (const p of m.perSpeaker) {
        const audio = p.pcmSeconds === undefined ? '' : `, ${p.pcmSeconds.toFixed(2)} s PCM in ${p.turns} turns`;
        console.log(`      feeder ${p.feeder}: WER ${(p.wer * 100).toFixed(1)}%, ${p.recordedWords}/${p.referenceWords} words${audio}${p.gated ? '' : ' (not gated)'}`);
      }
    }
  }
}

async function main() {
  const e2e = loadE2eEnv();
  // --soak alone runs only the soak; add --scenario flags to run others with it.
  const names = args.scenario?.length ? args.scenario : args.soak ? [] : Object.keys(SCENARIOS);
  const once = [];
  for (const name of names) {
    const scenario = SCENARIOS[name];
    if (!scenario) throw new Error(`unknown scenario ${name}`);
    if (scenario.needsChannel2 && !e2e.channelIds[1]) {
      console.log(`SKIP  ${name}: E2E_VOICE_CHANNEL_2_ID is not set in .env.e2e`);
    } else {
      once.push([name, scenario]);
    }
  }
  if (args.soak) once.push(['soak', soakScenario(Number(args['soak-minutes']))]);
  if (!once.length) return;
  if (args.runtime === 'rust-capture' && !existsSync(join(ROOT, 'target/release/examples/e2e_transcribe'))) {
    throw new Error('Build the e2e_transcribe example for --runtime rust-capture.');
  }
  // The sidecar needs about 1.2 GB while transcribing; refuse to start on a
  // machine that is already short, instead of pushing it into the OOM killer.
  const freeMb = parseMemAvailableMb(readFileSync('/proc/meminfo', 'utf8'));
  if (freeMb < Number(args['min-free-mb'])) {
    throw new Error(`only ${freeMb} MB available, need ${args['min-free-mb']} (--min-free-mb); stop other heavy jobs first`);
  }
  const repeat = Math.max(1, Number(args.repeat) || 1);
  const scenarios = Array.from({ length: repeat }, (_, i) => once.map(([n, sc]) => [repeat > 1 ? `${n}#${i + 1}` : n, sc])).flat();

  const references = JSON.parse(readFileSync(join(HERE, 'clips/references.json'), 'utf8'));
  const stamp = new Date().toISOString().replace(/[:.]/g, '-');
  const reportsDir = join(HERE, 'reports');
  mkdirSync(reportsDir, { recursive: true });
  const keepAudioDir = args['keep-audio'] && join(reportsDir, `${stamp}-${args.runtime}-audio`);
  const dataDir = mkdtempSync(join(tmpdir(), 'parley-e2e-'));
  const dbPath = join(dataDir, 'meetings.db');

  seedConfig(dbPath, e2e);

  const feeders = new Feeders({ tokens: e2e.feederTokens.slice(0, 3), guildId: e2e.E2E_GUILD_ID,
    channelIds: e2e.channelIds, clipsDir: join(HERE, 'clips') });
  const idleMs = Number(args['idle-seconds']) * 1000;
  let recorder, sampler, idleRecorderMb, idleAfterRecorderMb;
  const results = [];
  const memory = { scenario: [] };
  try {
    const feederIds = await feeders.login();
    recorder = await startRecorder({ e2e, dataDir, feederIds, logPath: join(reportsDir, `${stamp}-${args.runtime}.log`) });
    idleRecorderMb = await sampleIdleRecorderMb(recorder.pid, idleMs);
    sampler = setInterval(() => memory.scenario.push(sampleGroup(recorder.pid)), 2000);
    for (const [name, sc] of scenarios) {
      console.log(`running ${name}...`);
      results.push(await runScenario(name, sc, { feeders, dbPath, dataDir, references, recorder, memory, keepAudioDir }));
      await sleep(5000); // let the recorder settle before the next meeting
    }
    clearInterval(sampler);
    idleAfterRecorderMb = await sampleIdleRecorderMb(recorder.pid, idleMs);
  } finally {
    clearInterval(sampler);
    await feeders.destroy().catch(() => {});
    if (recorder?.exitCode === null) { try { process.kill(-recorder.pid, 'SIGTERM'); } catch {} }
    if (!args.keep) rmSync(dataDir, { recursive: true, force: true });
    else console.log(`kept data dir: ${dataDir}`);
  }

  const report = { runtime: args.runtime, at: new Date().toISOString(), idleRecorderMb, idleAfterRecorderMb,
    thresholds: { maxWer: Number(args['max-wer']), maxMisattribution: Number(args['max-misattribution']) }, results };
  const reportPath = join(reportsDir, `${stamp}-${args.runtime}.json`);
  writeFileSync(reportPath, JSON.stringify(report, null, 2));
  printTable(results);
  console.log(`\nidle RSS (logged in, not in a call): recorder ${idleRecorderMb} MB before, ${idleAfterRecorderMb} MB after`);
  console.log(`\nreport: ${reportPath}`);
  process.exitCode = results.every((r) => r.ok) ? 0 : 1;
}

main().catch((e) => { console.error(`e2e:voice: ${e.message}`); process.exitCode = 1; });

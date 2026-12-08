#!/usr/bin/env node
// Transcribes a meeting recorded by a capture-only recorder (the Rust spike),
// using the Node pipeline's retry path, so both runtimes are scored by the same
// transcription. The runner spawns it with cwd and DATA_DIR set to the temp data
// dir and STT_URL set, so no repo .env is ever loaded.
// Usage: node e2e/voice/transcribe.mjs <meetingId>
import { join } from 'node:path';
import { openDb } from '../../src/store/db.js';
import { SidecarController } from '../../src/sidecar-controller.js';
import { useSidecarLease } from '../../src/adapters/stt/sidecar.js';
import { retryMeeting } from '../../src/pipeline/retry.js';

const meetingId = Number(process.argv[2]);
const dataDir = process.env.DATA_DIR;
const db = openDb(join(dataDir, 'meetings.db'));
const sidecar = new SidecarController({ sttUrl: process.env.STT_URL });
useSidecarLease(sidecar);
try {
  const r = await retryMeeting(db, meetingId, { dataDir });
  console.log(`transcribe: meeting ${meetingId} ${r.ok ? r.status : `failed: ${r.reason}`}`);
  // No audio captured is a capture failure to score, not a runner error: mark
  // the meeting 'empty' as Node does, so the scenario fails on missing speakers.
  if (!r.ok && r.action === 'none') db.setMeetingStatus(meetingId, 'empty');
  process.exitCode = r.ok || r.action === 'none' ? 0 : 1;
} finally {
  await sidecar.stop();
  db.sql.close();
}

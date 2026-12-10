import { test } from 'node:test';
import assert from 'node:assert/strict';
import express from 'express';
import { mkdtempSync, mkdirSync, writeFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { openDb } from '../src/store/db.js';
import { registerCompareRoutes } from '../src/web/compare-routes.js';

async function listen(app) {
  return new Promise((resolve) => {
    const server = app.listen(0, '127.0.0.1', () => {
      const { port } = server.address();
      resolve({ base: `http://127.0.0.1:${port}`, close: () => server.close() });
    });
  });
}

test('compare-transcribe benchmarks multiple models non-destructively and reports status', async () => {
  const dir = mkdtempSync(join(tmpdir(), 'parley-cmp-test-'));
  const db = openDb(':memory:');
  const id = db.createMeeting({ guildId: 'g1', channelId: 'c1', channelName: 'gen', startedAt: '2026-01-01T00:00:00Z' });
  db.addAttendee(id, 'u1', 'Alice');
  const mDir = join(dir, String(id));
  mkdirSync(mDir, { recursive: true });
  writeFileSync(join(mDir, 'u1_1000.pcm'), Buffer.alloc(100));

  const app = express();
  app.use(express.json());
  const r = express.Router();
  registerCompareRoutes(r, {
    db,
    audioDir: (mid) => join(dir, String(mid)),
    transcribe: async (tracks, cfg) => ({
      utterances: tracks.map((t) => ({
        userId: t.userId,
        displayName: t.displayName,
        startMs: t.startMs,
        endMs: t.startMs + 1000,
        text: `from ${cfg.whisperModel || cfg.sttModel}`,
      })),
      failures: [],
    }),
  });
  app.use('/api', r);
  const { base, close } = await listen(app);
  try {
    const empty = await fetch(`${base}/api/meetings/${id}/compare-transcribe`, {
      method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ models: [] }),
    });
    assert.equal(empty.status, 400);

    const res = await fetch(`${base}/api/meetings/${id}/compare-transcribe`, {
      method: 'POST', headers: { 'content-type': 'application/json' },
      body: JSON.stringify({
        models: [
          { sttProvider: 'sidecar', model: 'small', label: 'Whisper Small' },
          { sttProvider: 'sidecar', model: 'medium', label: 'Whisper Medium' },
        ],
      }),
    });
    assert.equal(res.status, 200);
    const body = await res.json();
    assert.equal(body.ok, true);
    assert.equal(body.runs.length, 2);
    assert.equal(body.runs[0].utterances[0].text, 'from small');
    assert.equal(body.runs[1].utterances[0].text, 'from medium');
    // Stored transcript untouched
    assert.equal(db.listUtterances(id).length, 0);

    const status = await (await fetch(`${base}/api/meetings/${id}/compare-status`)).json();
    assert.equal(status.active, false);
    assert.equal(status.runs.length, 2);
  } finally {
    close();
    rmSync(dir, { recursive: true, force: true });
  }
});

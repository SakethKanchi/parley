import assert from 'node:assert/strict';
import { copyFileSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
import { capturedAudio } from '../e2e/voice/captured-audio.mjs';

const pcmName = (userId, startMs) => `${userId}_${startMs}.pcm`;

test('groups finalized PCM per speaker and optionally keeps the original files', async (t) => {
  const dir = mkdtempSync(join(tmpdir(), 'parley-e2e-audio-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const tracks = join(dir, 'tracks');
  const kept = join(dir, 'run-audio', 'overlap-3#1');
  mkdirSync(tracks);
  assert.deepEqual(await capturedAudio(join(dir, 'missing')), new Map());

  const fixture = new URL('./fixtures/capture-spike/123456789012345678_1796688000123.pcm', import.meta.url);
  for (const name of [pcmName('111', 1000), pcmName('111', 2000), pcmName('222', 1000)]) {
    copyFileSync(fixture, join(tracks, name));
  }
  writeFileSync(join(tracks, 'ignore.txt'), 'unrelated');
  const expected = new Map([
    ['111', { pcmSeconds: 0.04, turns: 2 }],
    ['222', { pcmSeconds: 0.02, turns: 1 }],
  ]);
  assert.deepEqual(await capturedAudio(tracks), expected);
  assert.deepEqual(await capturedAudio(tracks, kept), expected);
  rmSync(tracks, { recursive: true });
  assert.deepEqual(readFileSync(join(kept, pcmName('111', 1000))), readFileSync(fixture));
});

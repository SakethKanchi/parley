import assert from 'node:assert/strict';
import { stat } from 'node:fs/promises';
import { test } from 'node:test';
import { getPcmDurationMs, parsePcmName, wavHeader } from '../src/voice/audio.js';

test('Node can parse and wrap a Rust capture-spike PCM turn', async () => {
  const name = '123456789012345678_1796688000123.pcm';
  const pcm = new URL(`./fixtures/capture-spike/${name}`, import.meta.url);

  assert.deepEqual(parsePcmName(name), { userId: '123456789012345678', startMs: 1796688000123 });
  assert.equal(await getPcmDurationMs(pcm), 20);

  const { size } = await stat(pcm);
  const header = wavHeader(size);
  assert.equal(header.readUInt16LE(22), 1);
  assert.equal(header.readUInt32LE(24), 16000);
  assert.equal(header.readUInt16LE(34), 16);
  assert.equal(header.readUInt32LE(40) / header.readUInt32LE(28) * 1000, 20);
});

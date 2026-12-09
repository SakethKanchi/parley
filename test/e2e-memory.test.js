import { test } from 'node:test';
import assert from 'node:assert/strict';
import { mkdtempSync, mkdirSync, writeFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { parseRssKb, parsePgrp, sampleGroup, sampleIdleRecorderMb, median, isHealLine, parseMemAvailableMb } from '../e2e/voice/memory.mjs';

test('parseRssKb reads VmRSS from /proc status text', () => {
  assert.equal(parseRssKb('Name:\tnode\nVmRSS:\t   96512 kB\nVmSwap:\t0 kB\n'), 96512);
  assert.equal(parseRssKb('Name:\tzombie\n'), 0);
});

test('parsePgrp handles a command name with spaces and parentheses', () => {
  assert.equal(parsePgrp('123 (tokio rt (w)) S 1 777 777 0 -1'), 777);
});

test('recorder and sidecar RSS are separate, including across idle windows', async () => {
  const proc = mkdtempSync(join(tmpdir(), 'proc-'));
  const fake = (pid, pgrp, kb, cmd) => {
    mkdirSync(join(proc, String(pid)));
    writeFileSync(join(proc, String(pid), 'stat'), `${pid} (x) S 1 ${pgrp} ${pgrp} 0`);
    writeFileSync(join(proc, String(pid), 'status'), `VmRSS:\t${kb} kB\n`);
    writeFileSync(join(proc, String(pid), 'cmdline'), cmd.replaceAll(' ', '\0'));
  };
  fake(10, 10, 2048, '/repo/target/release/parley');
  fake(11, 10, 4096, '/repo/stt_sidecar/.venv/bin/python /repo/stt_sidecar/server.py');
  fake(12, 99, 8192, 'unrelated');
  try {
    assert.deepEqual(sampleGroup(10, proc), { recorderMb: 2, sidecarMb: 4 });
    const idleMs = 2500;
    assert.equal(await sampleIdleRecorderMb(10, idleMs, proc), 2);
    writeFileSync(join(proc, '10', 'status'), 'VmRSS:\t3072 kB\n');
    assert.equal(await sampleIdleRecorderMb(10, idleMs, proc), 3);
  } finally { rmSync(proc, { recursive: true, force: true }); }
});

test('median of odd, even, and empty lists', () => {
  assert.equal(median([3, 1, 2]), 2);
  assert.equal(median([4, 1, 2, 3]), 2.5);
  assert.equal(median([]), 0);
});

test('isHealLine matches heal messages and ignores the module path', () => {
  assert.equal(isHealLine('2026-12-07T10:00:00Z  WARN capture_spike::heal: heal: no audio from 123 for 5s'), true);
  assert.equal(isHealLine('heal: rejoin 1/3'), true);
  assert.equal(isHealLine('2026-12-07T10:00:00Z DEBUG capture_spike::heal: watchdog tick'), false);
});

test('parseMemAvailableMb reads MemAvailable in MB', () => {
  assert.equal(parseMemAvailableMb('MemTotal: 16163000 kB\nMemAvailable:    3072000 kB\n'), 3000);
  assert.equal(parseMemAvailableMb('MemTotal: 1 kB\n'), 0);
});

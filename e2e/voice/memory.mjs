// Memory sampling for the recorder under test (Linux /proc only). The recorder
// runs in its own process group; the STT sidecar it may spawn is in that group
// too, so it is split out by its command line.
import { readdirSync, readFileSync } from 'node:fs';
import { setTimeout as sleep } from 'node:timers/promises';

export function parseRssKb(statusText) {
  const m = /^VmRSS:\s+(\d+)\s+kB/m.exec(statusText);
  return m ? Number(m[1]) : 0;
}

// The process group id is field 5 of /proc/<pid>/stat; field 2 (comm) may
// contain spaces, so parse after its closing parenthesis.
export function parsePgrp(statText) {
  return Number(statText.slice(statText.lastIndexOf(')') + 2).split(' ')[2]);
}

export const isSidecar = (cmdline) => cmdline.includes('stt_sidecar') || cmdline.includes('server.py');

// One sample: RSS in MB of the recorder's processes and of the sidecar in its group.
export function sampleGroup(pgid, proc = '/proc') {
  const out = { recorderMb: 0, sidecarMb: 0 };
  for (const pid of readdirSync(proc).filter((d) => /^\d+$/.test(d))) {
    try {
      if (parsePgrp(readFileSync(`${proc}/${pid}/stat`, 'utf8')) !== pgid) continue;
      const mb = parseRssKb(readFileSync(`${proc}/${pid}/status`, 'utf8')) / 1024;
      const cmd = readFileSync(`${proc}/${pid}/cmdline`, 'utf8').replaceAll('\0', ' ');
      out[isSidecar(cmd) ? 'sidecarMb' : 'recorderMb'] += mb;
    } catch { /* the process exited between listing and reading */ }
  }
  return out;
}

export const median = (xs) => {
  if (!xs.length) return 0;
  const s = [...xs].sort((a, b) => a - b);
  const mid = s.length >> 1;
  return s.length % 2 ? s[mid] : (s[mid - 1] + s[mid]) / 2;
};

export async function sampleIdleRecorderMb(pgid, idleMs, proc) {
  const samples = [];
  // Let the recorder settle for the first half of the window.
  const sampleFrom = Date.now() + idleMs / 2;
  const sampler = setInterval(() => {
    if (Date.now() >= sampleFrom) samples.push(sampleGroup(pgid, proc).recorderMb);
  }, 2000);
  await sleep(idleMs);
  clearInterval(sampler);
  return Math.round(median(samples));
}

// A recorder log line that reports a heal (leave and rejoin after a silent
// receive failure). Matches the "heal:" message, not a "::heal:" module path.
export const isHealLine = (line) => /(^|\s)heal:\s/.test(line);

// Available memory in MB, from /proc/meminfo text.
export function parseMemAvailableMb(meminfo) {
  const m = /^MemAvailable:\s+(\d+)\s+kB/m.exec(meminfo);
  return m ? Math.round(Number(m[1]) / 1024) : 0;
}

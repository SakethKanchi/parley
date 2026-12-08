import { cpSync, existsSync, readdirSync } from 'node:fs';
import { join } from 'node:path';
import { getPcmDurationMs, parsePcmName } from '../../src/voice/audio.js';

// Read finalized tracks before the Node pipeline deletes them on success.
export async function capturedAudio(audioDir, keepDir) {
  const speakers = new Map();
  if (!existsSync(audioDir)) return speakers;
  if (keepDir) cpSync(audioDir, keepDir, { recursive: true });
  for (const entry of readdirSync(audioDir, { withFileTypes: true })) {
    if (!entry.isFile() || !entry.name.endsWith('.pcm')) continue;
    const { userId, startMs } = parsePcmName(entry.name);
    if (!userId || !Number.isSafeInteger(startMs)) continue;
    const totals = speakers.get(userId) ?? { pcmMs: 0, turns: 0 };
    totals.pcmMs += await getPcmDurationMs(join(audioDir, entry.name));
    totals.turns++;
    speakers.set(userId, totals);
  }
  return new Map([...speakers].map(([userId, { pcmMs, turns }]) => [userId, { pcmSeconds: pcmMs / 1000, turns }]));
}

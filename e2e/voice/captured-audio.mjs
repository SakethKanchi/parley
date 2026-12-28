import { cpSync, existsSync, readdirSync } from 'node:fs';
import { join } from 'node:path';
import { stat } from 'node:fs/promises';

// Read finalized s16le mono tracks (16 kHz, 32 bytes per millisecond).
export async function capturedAudio(audioDir, keepDir) {
  const speakers = new Map();
  if (!existsSync(audioDir)) return speakers;
  if (keepDir) cpSync(audioDir, keepDir, { recursive: true });
  for (const entry of readdirSync(audioDir, { withFileTypes: true })) {
    if (!entry.isFile() || !entry.name.endsWith('.pcm')) continue;
    const base = entry.name.slice(0, -4);
    const separator = base.lastIndexOf('_');
    if (separator < 1) continue;
    const userId = base.slice(0, separator);
    const startMs = Number(base.slice(separator + 1));
    if (!userId || !Number.isSafeInteger(startMs)) continue;
    const totals = speakers.get(userId) ?? { pcmMs: 0, turns: 0 };
    totals.pcmMs += (await stat(join(audioDir, entry.name))).size / 32;
    totals.turns++;
    speakers.set(userId, totals);
  }
  return new Map([...speakers].map(([userId, { pcmMs, turns }]) => [userId, { pcmSeconds: pcmMs / 1000, turns }]));
}

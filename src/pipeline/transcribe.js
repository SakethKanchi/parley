import { convertPcmToWav, getPcmDurationMs } from '../voice/audio.js';
import { getSTT, resolveSttModel } from '../adapters/stt/index.js';
import { unlink } from 'node:fs/promises';

// Pin a speaker's language only when detection on their longest track is at
// least this sure. Below it, their other tracks keep per-track detection.
const LANGUAGE_PIN_MIN_PROBABILITY = 0.8;

// Transcribes each track through a small worker pool instead of one at a
// time. Cloud STT (openai) tolerates much higher concurrency than the local
// sidecar, which is why the default differs by provider (S3 in the speed
// plan). Concurrency is always injectable via deps for tests/tuning.
//
// A failed track (bad PCM, STT hiccup, etc.) must not sink the whole
// meeting (audit A2): failures are caught per-track and collected instead
// of thrown, and the good utterances are still returned. Callers decide
// whether "some/all tracks failed" is fatal.
//
// With language 'auto', language detection costs ~30% of every sidecar call
// and guesses worst on the many sub-second tracks. So each speaker's longest
// track goes first, and a confident detection there (the sidecar reports
// language_probability) pins the language for the rest of their tracks.
export async function transcribeTracks(tracks, cfg = {}, deps = {}) {
  const convert = deps.convert || convertPcmToWav;
  // Resolve the configured STT provider (sidecar | openai) once per
  // meeting. The provider default can be overridden via deps.stt in tests.
  const transcribe = getSTT(cfg, deps.env, deps.sttDeps);
  const model = resolveSttModel(cfg);
  const stt = deps.stt || ((wav, language) => transcribe(wav, { model, language }));
  const cleanup = deps.cleanup || (async (p) => { try { await unlink(p); } catch { /* ignore */ } });
  const concurrency = Math.max(1, deps.concurrency ?? (cfg.sttProvider === 'openai' ? 4 : 2));
  // undefined, not 0, on a failed read: a fallback below retries it instead of saving 0 talk time.
  const durations = await Promise.all(tracks.map((t) => getPcmDurationMs(t.pcmPath).catch(() => undefined)));

  // Results are written by index so track order is preserved regardless of
  // which worker finishes first.
  const results = new Array(tracks.length);
  const failures = [];

  async function transcribeOne(i, language) {
    const t = tracks[i];
    const wavPath = t.pcmPath.replace(/\.pcm$/, '.wav');
    try {
      await convert(t.pcmPath, wavPath);
      const res = await stt(wavPath, language);
      const clean = (res.text || '').trim();
      if (!clean) return res; // silent track — not a failure, just nothing said
      const durationMs = res.words && res.words.length
        ? res.words[res.words.length - 1].end * 1000
        : durations[i] ?? await getPcmDurationMs(t.pcmPath);
      results[i] = {
        userId: t.userId,
        displayName: t.displayName,
        startMs: t.startMs,
        endMs: t.startMs + Math.round(durationMs),
        text: clean,
      };
      return res;
    } catch (err) {
      failures.push({ userId: t.userId, displayName: t.displayName, error: err.message || String(err) });
    } finally {
      await cleanup(wavPath);
    }
  }

  async function runPool(indexes, languageFor, onResult = () => {}) {
    let next = 0;
    const worker = async () => {
      while (next < indexes.length) {
        const i = indexes[next++];
        onResult(i, await transcribeOne(i, languageFor(tracks[i])));
      }
    };
    await Promise.all(Array.from({ length: Math.min(concurrency, indexes.length) }, worker));
  }

  const all = tracks.map((_, i) => i);
  // Only the sidecar reports language_probability, so only it can pin. Other
  // providers and an explicit language keep one pool, which stays saturated.
  const sidecar = (cfg.sttProvider || 'sidecar') === 'sidecar';
  if (!sidecar || (cfg.language && cfg.language !== 'auto')) {
    await runPool(all, () => cfg.language);
  } else {
    const longest = new Map(); // userId -> index of that speaker's longest track
    for (const i of all) {
      const j = longest.get(tracks[i].userId);
      if (j === undefined || (durations[i] ?? 0) > (durations[j] ?? 0)) longest.set(tracks[i].userId, i);
    }
    const first = [...longest.values()].sort((a, b) => a - b);
    const pinned = new Map(); // userId -> language detected on their longest track
    await runPool(first, () => 'auto', (i, res) => {
      // A silent or failed probe can still carry a guessed language; never pin from it.
      if (res?.text?.trim() && res.language && res.language_probability >= LANGUAGE_PIN_MIN_PROBABILITY) {
        pinned.set(tracks[i].userId, res.language);
      }
    });
    const firstSet = new Set(first);
    await runPool(all.filter((i) => !firstSet.has(i)), (t) => pinned.get(t.userId) ?? 'auto');
  }

  const utterances = results.filter(Boolean);
  return { utterances, failures };
}

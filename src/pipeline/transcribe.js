import { convertPcmToWav, getPcmDurationMs } from '../voice/audio.js';
import { getSTT, resolveSttModel } from '../adapters/stt/index.js';
import { unlink } from 'node:fs/promises';

// Transcribes each track through a small worker pool instead of one at a
// time. Cloud STT (openai) tolerates much higher concurrency than the local
// sidecar, which is why the default differs by provider (S3 in the speed
// plan). Concurrency is always injectable via deps for tests/tuning.
//
// A failed track (bad PCM, STT hiccup, etc.) must not sink the whole
// meeting (audit A2): failures are caught per-track and collected instead
// of thrown, and the good utterances are still returned. Callers decide
// whether "some/all tracks failed" is fatal.
export async function transcribeTracks(tracks, cfg = {}, deps = {}) {
  const convert = deps.convert || convertPcmToWav;
  // Resolve the configured STT provider (sidecar | openai) once per
  // meeting. The provider default can be overridden via deps.stt in tests.
  const transcribe = getSTT(cfg, deps.env, deps.sttDeps);
  const model = resolveSttModel(cfg);
  const stt = deps.stt || ((wav) => transcribe(wav, { model, language: cfg.language, signal: deps.signal }));
  const cleanup = deps.cleanup || (async (p) => { try { await unlink(p); } catch { /* ignore */ } });
  const concurrency = Math.max(1, deps.concurrency ?? (cfg.sttProvider === 'openai' ? 4 : 2));

  // Results are written by index so track order is preserved regardless of
  // which worker finishes first.
  const results = new Array(tracks.length);
  const failures = [];
  let completedTracks = 0;
  let consecutiveFailures = 0;
  // Circuit breaker: after this many consecutive track failures we stop
  // retrying the rest. A dead STT endpoint fails every track, so without
  // this the worker pool keeps hitting it forever (one fetch per track, but
  // the loop never breaks) — the user can't interrupt it via cancel/delete.
  // We allow at least double concurrency so concurrent in-flight tracks don't trip prematurely.
  const maxConsecutiveFailures = Math.max(deps.maxConsecutiveFailures ?? 6, concurrency * 2);
  const startTime = Date.now();

  deps.onProgress?.({ completed: 0, total: tracks.length, percent: 0, elapsedSeconds: 0, etaSeconds: null });

  async function worker(start) {
    for (let i = start; i < tracks.length; i += concurrency) {
      if (deps.signal?.aborted) return;
      // Circuit breaker tripped: the endpoint is consistently failing, so
      // don't burn more requests on a dead backend. The caller (orchestrator)
      // sees the failures array and decides whether the meeting is recoverable.
      if (consecutiveFailures >= maxConsecutiveFailures) {
        if (consecutiveFailures === maxConsecutiveFailures) {
          console.warn(`[transcribe] Circuit breaker tripped after ${consecutiveFailures} consecutive track failures; skipping remaining tracks.`);
        }
        return;
      }
      const t = tracks[i];
      const wavPath = t.pcmPath.replace(/\.pcm$/, '.wav');
      try {
        await convert(t.pcmPath, wavPath);
        if (deps.signal?.aborted) return;
        const { text, words } = await stt(wavPath, cfg);
        consecutiveFailures = 0;
        const clean = (text || '').trim();
        if (!clean) continue; // silent track — not a failure, just nothing said
        const durationMs = words && words.length
          ? words[words.length - 1].end * 1000
          : await getPcmDurationMs(t.pcmPath);
        results[i] = {
          userId: t.userId,
          displayName: t.displayName,
          startMs: t.startMs,
          endMs: t.startMs + Math.round(durationMs),
          text: clean,
        };
      } catch (err) {
        consecutiveFailures++;
        failures.push({ userId: t.userId, displayName: t.displayName, error: err.message || String(err) });
      } finally {
        completedTracks++;
        const elapsedSeconds = Math.max(0, Math.round((Date.now() - startTime) / 1000));
        const etaSeconds = completedTracks > 0 && tracks.length > completedTracks
          ? Math.round((tracks.length - completedTracks) * (elapsedSeconds / completedTracks))
          : null;
        const percent = tracks.length > 0 ? Math.min(99, Math.round((completedTracks / tracks.length) * 100)) : 100;
        deps.onProgress?.({ completed: completedTracks, total: tracks.length, percent, elapsedSeconds, etaSeconds });
        await cleanup(wavPath);
      }
    }
  }

  const workerCount = Math.min(concurrency, tracks.length);
  await Promise.all(Array.from({ length: workerCount }, (_, i) => worker(i)));

  deps.onProgress?.({
    completed: tracks.length,
    total: tracks.length,
    percent: 100,
    elapsedSeconds: Math.max(0, Math.round((Date.now() - startTime) / 1000)),
    etaSeconds: 0,
  });

  const utterances = results.filter(Boolean);
  return { utterances, failures };
}

import { convertPcmToWav, getPcmDurationMs, isVoicedPcm, mergeSpeakerTracks } from '../voice/audio.js';
import { getSTT, resolveSttModel } from '../adapters/stt/index.js';
import { isHallucination } from '../voice/hallucinations.js';
import { dedup } from '../adapters/stt/openai-compatible.js';
import { unlink } from 'node:fs/promises';

// Transcribes each track through a small worker pool instead of one at a
// time. Cloud STT tolerates higher concurrency than the local sidecar.
//
// A failed track (bad PCM, STT hiccup, etc.) must not sink the whole
// meeting (audit A2): failures are caught per-track and collected instead
// of thrown, and the good utterances are still returned. Callers decide
// whether "some/all tracks failed" is fatal.
export async function transcribeTracks(rawTracks, cfg = {}, deps = {}) {
  const convert = deps.convert || convertPcmToWav;
  const isVoiced = deps.isVoiced || (deps.convert ? (async () => true) : isVoicedPcm);
  const mergeTracks = deps.mergeTracks || (deps.convert ? (async (tr) => tr) : mergeSpeakerTracks);

  // 1. Merge consecutive tracks from the same speaker (gap <= 2.5s)
  const merged = await mergeTracks(rawTracks, {
    gapThresholdMs: cfg.mergeGapMs ?? 2500,
    maxDurationMs: cfg.maxTrackMs ?? 30000,
  });

  // 2. Filter unvoiced / empty audio segments to eliminate silence hallucinations
  const tracks = [];
  for (const t of merged) {
    if (await isVoiced(t.pcmPath)) {
      tracks.push(t);
    }
  }

  // Resolve the configured STT provider (sidecar | openai | custom DB provider).
  const transcribe = deps.transcribe || (!deps.stt ? (deps.db ? getSTT(cfg, deps.db, deps.env, deps.sttDeps) : getSTT(cfg, deps.env, deps.sttDeps)) : null);
  const model = resolveSttModel(cfg, cfg?.sttProvider, deps.db);
  const stt = deps.stt || ((wav, runtimeCfg = {}) => transcribe(wav, {
    model,
    language: runtimeCfg.language || cfg.language,
    prompt: runtimeCfg.sttPrompt || cfg.sttPrompt,
    signal: deps.signal,
  }));
  const cleanup = deps.cleanup || (async (p) => { try { await unlink(p); } catch { /* ignore */ } });
  const concurrency = Math.max(1, deps.concurrency ?? (cfg.sttProvider === 'sidecar' ? 2 : 4));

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
  const maxConsecutiveFailures = Math.max(1, deps.maxConsecutiveFailures ?? 3);
  const startTime = Date.now();

  deps.onProgress?.({
    completed: 0,
    total: tracks.length,
    percent: 0,
    elapsedSeconds: 0,
    etaSeconds: null,
  });

  async function worker(start) {
    for (let i = start; i < tracks.length; i += concurrency) {
      if (deps.signal?.aborted) return;
      // Circuit breaker tripped: the endpoint is consistently failing, so
      // don't burn more requests on a dead backend. The caller (orchestrator)
      // sees the failures array and decides whether the meeting is recoverable.
      if (consecutiveFailures >= maxConsecutiveFailures) return;
      const t = tracks[i];
      const wavPath = t.pcmPath.replace(/\.pcm$/, '.wav');
      try {
        await convert(t.pcmPath, wavPath);
        if (deps.signal?.aborted) return;
        const { text, words, duration } = await stt(wavPath, {
          model,
          language: cfg.language,
          prompt: cfg.sttPrompt,
          signal: deps.signal,
          ...cfg,
        });
        // Successful (or silent/hallucinated) track resets the breaker.
        const clean = dedup((text || '').trim());
        consecutiveFailures = 0; // silent/hallucinated track still reached STT — reset the breaker
        if (!clean || isHallucination(clean)) continue; // silent or hallucinated track
        const durationMs = words && words.length
          ? words[words.length - 1].end * 1000
          : (typeof duration === 'number' && duration > 0 ? duration * 1000 : await getPcmDurationMs(t.pcmPath));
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
        let etaSeconds = null;
        if (completedTracks > 0 && tracks.length > completedTracks) {
          const rate = elapsedSeconds / completedTracks;
          etaSeconds = Math.max(0, Math.round((tracks.length - completedTracks) * rate));
        }
        const percent = tracks.length > 0
          ? Math.min(99, Math.round((completedTracks / tracks.length) * 100))
          : 100;
        deps.onProgress?.({
          completed: completedTracks,
          total: tracks.length,
          percent,
          elapsedSeconds,
          etaSeconds,
        });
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

import { convertPcmToWav, getPcmDurationMs, isVoicedPcm, mergeSpeakerTracks } from '../voice/audio.js';
import { getSTT, resolveSttModel } from '../adapters/stt/index.js';
import { dedup } from '../adapters/stt/openai-compatible.js';
import { isHallucination } from '../voice/hallucinations.js';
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
  const checkVoiced = deps.isVoiced || deps.isVoicedPcm || (deps.convert ? null : isVoicedPcm);
  const mergeTracks = deps.mergeTracks || (deps.convert ? null : mergeSpeakerTracks);

  let activeTracks = tracks;
  if (mergeTracks && activeTracks.length > 1) {
    activeTracks = await mergeTracks(activeTracks);
  }
  if (checkVoiced) {
    const voiced = [];
    for (const t of activeTracks) {
      if (await checkVoiced(t.pcmPath)) voiced.push(t);
    }
    activeTracks = voiced;
  }

  // Resolve the configured STT provider (sidecar | openai) once per
  // meeting. The provider default can be overridden via deps.stt in tests.
  const transcribe = getSTT(cfg, deps.env, deps.sttDeps);
  const model = resolveSttModel(cfg);
  const stt = deps.stt || ((wav) => transcribe(wav, { model, language: cfg.language }));
  const cleanup = deps.cleanup || (async (p) => { try { await unlink(p); } catch { /* ignore */ } });
  const concurrency = Math.max(1, deps.concurrency ?? (cfg.sttProvider === 'openai' ? 4 : 2));

  // Results are written by index so track order is preserved regardless of
  // which worker finishes first.
  const results = new Array(activeTracks.length);
  const failures = [];

  async function worker(start) {
    for (let i = start; i < activeTracks.length; i += concurrency) {
      const t = activeTracks[i];
      const wavPath = t.pcmPath.replace(/\.pcm$/, '.wav');
      try {
        await convert(t.pcmPath, wavPath);
        const { text, words, duration } = await stt(wavPath, cfg);
        const clean = dedup((text || '').trim());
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
        failures.push({ userId: t.userId, displayName: t.displayName, error: err.message || String(err) });
      } finally {
        await cleanup(wavPath);
      }
    }
  }

  const workerCount = Math.min(concurrency, activeTracks.length);
  await Promise.all(Array.from({ length: workerCount }, (_, i) => worker(i)));

  const utterances = results.filter(Boolean);
  return { utterances, failures };
}

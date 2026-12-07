import { readdirSync } from 'node:fs';
import { join } from 'node:path';
import { getGuildConfig } from '../store/config.js';
import { config as env } from '../config/env.js';
import { transcribeTracks } from '../pipeline/transcribe.js';
import { parsePcmName } from '../voice/audio.js';
import { setMeetingProgress, getMeetingProgress, clearMeetingProgress } from '../pipeline/progress.js';

// STT model benchmark ("compare") endpoints. Runs several STT models over a
// meeting's raw audio without touching the stored transcript, and exposes
// status / cancel so the dashboard can re-attach to a running benchmark.
export function registerCompareRoutes(r, { db, audioDir }) {
  const compareJobs = new Map();

  r.get('/meetings/:id/compare-status', (req, res) => {
    const id = Number(req.params.id);
    const job = compareJobs.get(id);
    const progress = getMeetingProgress(id);
    res.json({
      ok: true,
      active: !!(job?.active),
      progress: progress || null,
      runs: job?.runs || null,
      error: job?.error || null,
    });
  });

  r.post('/meetings/:id/compare-cancel', (req, res) => {
    const id = Number(req.params.id);
    const job = compareJobs.get(id);
    if (job?.active) {
      job.active = false;
      job.abortCtrl?.abort();
      clearMeetingProgress(id);
      console.log(`[compare] Meeting ${id}: Benchmark cancelled explicitly by user.`);
    }
    res.json({ ok: true });
  });

  r.post('/meetings/:id/compare-transcribe', async (req, res) => {
    const id = Number(req.params.id);
    const meeting = db.getMeeting(id);
    if (!meeting) return res.status(404).json({ error: 'meeting not found' });

    // If a benchmark is already actively running for this meeting, attach to it!
    const existingJob = compareJobs.get(id);
    if (existingJob?.active && existingJob.promise) {
      console.log(`[compare] Meeting ${id}: Client attached to ongoing benchmark.`);
      try {
        const resultRuns = await existingJob.promise;
        return res.json({ ok: true, runs: resultRuns });
      } catch (err) {
        return res.status(500).json({ error: err.message || 'Comparison failed' });
      }
    }

    const dir = audioDir(id);
    let files = [];
    try {
      files = readdirSync(dir).filter((f) => f.endsWith('.pcm'));
    } catch {}
    if (files.length === 0) {
      return res.status(400).json({ error: 'No audio recordings remain on disk for this meeting.' });
    }

    const requestedModels = Array.isArray(req.body?.models) ? req.body.models : [];
    if (requestedModels.length === 0) {
      return res.status(400).json({ error: 'Please select at least 2 models to compare.' });
    }

    const cfg = getGuildConfig(db, meeting.guild_id);
    const attendees = db.listAttendees(id);
    const nameMap = new Map(attendees.map((a) => [a.user_id, a.display_name]));

    let tracks = files.map((f) => {
      const { userId, startMs } = parsePcmName(f);
      return {
        userId,
        displayName: nameMap.get(userId) || userId,
        startMs,
        pcmPath: join(dir, f),
      };
    });

    // Order by recording timeline
    tracks.sort((a, b) => a.startMs - b.startMs);

    // Limit time window from start of recording if requested
    const durationLimitSec = Number(req.body?.durationLimit || 0);
    if (durationLimitSec > 0 && tracks.length > 0) {
      const originMs = tracks[0].startMs;
      const cutoffMs = originMs + (durationLimitSec * 1000);
      const filtered = tracks.filter((t) => t.startMs <= cutoffMs);
      tracks = filtered.length > 0 ? filtered : tracks.slice(0, 10);
    }

    const isParallel = req.body?.executionMode === 'parallel';
    const chunkConcurrency = isParallel ? 2 : 1;

    const abortCtrl = new AbortController();
    const job = {
      active: true,
      abortCtrl,
      runs: null,
      error: null,
      startedAt: Date.now(),
      promise: null,
    };
    compareJobs.set(id, job);

    res.on('close', () => {
      if (!res.writableEnded) {
        console.log(`[compare] Meeting ${id}: Client socket disconnected; benchmark continuing in background.`);
      }
    });

    async function executeBenchmark() {
      console.log(`[compare] Meeting ${id}: benchmarking ${requestedModels.length} models across ${tracks.length} tracks (mode: ${isParallel ? 'PARALLEL' : 'SEQUENTIAL'}, chunkConcurrency: ${chunkConcurrency})...`);

      const totalSteps = requestedModels.length * tracks.length;
      let completedSteps = 0;
      const compareStartTime = Date.now();

      setMeetingProgress(id, {
        phase: 'comparing',
        currentModel: requestedModels[0]?.label || requestedModels[0]?.model || 'Model 1',
        modelIndex: 1,
        totalModels: requestedModels.length,
        completed: 0,
        total: totalSteps,
        percent: 0,
        startedAt: compareStartTime,
      });

      async function runModel(m, modelIndex = 0) {
        if (abortCtrl.signal.aborted) return null;
        const runCfg = {
          ...cfg,
          sttProvider: m.sttProvider || cfg.sttProvider,
          sttModel: m.model || null,
          whisperModel: m.model || 'small',
          sttPrompt: req.body?.sttPrompt ?? cfg.sttPrompt,
        };
        const modelLabel = m.label || `${runCfg.sttProvider}:${runCfg.sttModel || runCfg.whisperModel}`;
        console.log(`[compare] Starting model: ${modelLabel}...`);

        setMeetingProgress(id, {
          phase: 'comparing',
          currentModel: modelLabel,
          modelIndex: modelIndex + 1,
          totalModels: requestedModels.length,
          completed: completedSteps,
          total: totalSteps,
          percent: totalSteps > 0 ? Math.min(99, Math.round((completedSteps / totalSteps) * 100)) : 0,
          startedAt: compareStartTime,
        });

        try {
          const { utterances, failures } = await transcribeTracks(tracks, runCfg, {
            db,
            env,
            signal: abortCtrl.signal,
            concurrency: chunkConcurrency,
            mergeTracks: async (tr) => tr, // Non-destructive: compare without modifying raw disk audio
            onProgress: ({ completed: modelTrackDone }) => {
              const currentDone = isParallel
                ? completedSteps + 1
                : (modelIndex * tracks.length) + modelTrackDone;
              const pct = totalSteps > 0
                ? Math.min(99, Math.round((currentDone / totalSteps) * 100))
                : 0;
              const elapsed = Math.max(0, Math.round((Date.now() - compareStartTime) / 1000));
              let eta = null;
              if (currentDone > 0 && totalSteps > currentDone) {
                const rate = elapsed / currentDone;
                eta = Math.max(0, Math.round((totalSteps - currentDone) * rate));
              }
              setMeetingProgress(id, {
                phase: 'comparing',
                currentModel: modelLabel,
                modelIndex: modelIndex + 1,
                totalModels: requestedModels.length,
                completed: currentDone,
                total: totalSteps,
                percent: pct,
                elapsedSeconds: elapsed,
                etaSeconds: eta,
                startedAt: compareStartTime,
              });
            },
          });
          completedSteps = isParallel ? completedSteps + tracks.length : (modelIndex + 1) * tracks.length;
          console.log(`[compare] Finished model: ${modelLabel} (${utterances.length} utterances, ${failures.length} errors)`);
          const enrichedUtterances = utterances.map((u) => ({
            ...u,
            audioUrl: `/api/meetings/${id}/audio-clip?userId=${encodeURIComponent(u.userId)}&startMs=${u.startMs}`,
          }));
          return {
            provider: runCfg.sttProvider,
            model: runCfg.sttModel || runCfg.whisperModel,
            label: modelLabel,
            utterances: enrichedUtterances,
            failures,
          };
        } catch (err) {
          if (abortCtrl.signal.aborted) {
            console.log(`[compare] Model ${modelLabel} aborted.`);
            return null;
          }
          console.error(`[compare] Model error for ${modelLabel}:`, err);
          return {
            provider: runCfg.sttProvider,
            model: runCfg.sttModel || runCfg.whisperModel,
            label: modelLabel,
            utterances: [],
            failures: [{ error: err.message || String(err) }],
          };
        }
      }

      let runs = [];
      try {
        if (isParallel) {
          const results = await Promise.all(requestedModels.map((m, idx) => runModel(m, idx)));
          runs = results.filter(Boolean);
        } else {
          for (let i = 0; i < requestedModels.length; i++) {
            if (abortCtrl.signal.aborted) break;
            const result = await runModel(requestedModels[i], i);
            if (result) runs.push(result);
          }
        }
      } finally {
        clearMeetingProgress(id);
      }
      return runs;
    }

    job.promise = executeBenchmark();

    try {
      const runs = await job.promise;
      job.runs = runs;
      job.active = false;
      if (!res.writableEnded) {
        res.json({ ok: true, runs });
      }
    } catch (err) {
      job.error = err.message || String(err);
      job.active = false;
      if (!res.writableEnded) {
        res.status(500).json({ error: job.error });
      }
    }
  });

  return { compareJobs };
}

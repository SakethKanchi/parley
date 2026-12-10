import { test } from 'node:test';
import assert from 'node:assert/strict';
import { registerJob, getJob, cancelJob, removeJob, listActiveJobs } from '../src/pipeline/jobs.js';
import { setMeetingProgress, getMeetingProgress, clearMeetingProgress, formatEta } from '../src/pipeline/progress.js';
import { transcribeTracks } from '../src/pipeline/transcribe.js';

test('jobs registry registers, lists, cancels, and removes jobs', () => {
  const job = registerJob(901, { phase: 'transcribing' });
  assert.equal(getJob(901), job);
  assert.equal(listActiveJobs().some((j) => j.meetingId === 901), true);
  assert.equal(cancelJob(901), true);
  assert.equal(job.controller.signal.aborted, true);
  assert.equal(listActiveJobs().some((j) => j.meetingId === 901), false);
  removeJob(901);
  assert.equal(getJob(901), null);
});

test('progress registry tracks completion, ETA, and clears cleanly', () => {
  setMeetingProgress(902, { phase: 'transcribing', completed: 2, total: 4 });
  const p = getMeetingProgress(902);
  assert.equal(p.completed, 2);
  assert.equal(p.total, 4);
  assert.equal(p.percent, 50);
  clearMeetingProgress(902);
  assert.equal(getMeetingProgress(902), null);
  assert.equal(formatEta(3), 'almost done');
  assert.equal(formatEta(45), '~45s remaining');
  assert.equal(formatEta(125), '~2m 5s remaining');
});

test('transcribeTracks stops early on abort signal and trips circuit breaker after consecutive failures', async () => {
  const tracks = Array.from({ length: 6 }, (_, i) => ({
    userId: `u${i}`, displayName: `User${i}`, startMs: i * 1000, pcmPath: `/t${i}.pcm`,
  }));

  // Abort mid-run
  const ctrl = new AbortController();
  let calls = 0;
  await transcribeTracks(tracks, {}, {
    concurrency: 1,
    signal: ctrl.signal,
    convert: async (p, w) => w,
    stt: async () => {
      calls++;
      if (calls === 2) ctrl.abort();
      return { text: 'ok', words: [{ start: 0, end: 1 }] };
    },
    cleanup: () => {},
  });
  assert.equal(calls, 2);

  // Circuit breaker trips after maxConsecutiveFailures
  let failCalls = 0;
  const { failures } = await transcribeTracks(tracks, {}, {
    concurrency: 1,
    maxConsecutiveFailures: 2,
    convert: async (p, w) => w,
    stt: async () => {
      failCalls++;
      throw new Error('backend dead');
    },
    cleanup: () => {},
  });
  assert.equal(failCalls, 2);
  assert.equal(failures.length, 2);
});

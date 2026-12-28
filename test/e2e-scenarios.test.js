import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { SCENARIOS, soakScenario, expectedSpeech } from '../e2e/voice/scenarios.mjs';

const references = JSON.parse(readFileSync(new URL('../e2e/voice/clips/references.json', import.meta.url)));

// Every play must happen while its feeder is in the channel and finish before it
// leaves or moves, or the expected text would include speech the recorder never got.
function checkTimeline(name, scenario) {
  const inCall = new Map();
  const busyUntil = new Map();
  for (const s of [...scenario.steps].sort((a, b) => a.at - b.at)) {
    if (s.do === 'join') {
      assert.ok(!inCall.has(s.f), `${name}: feeder ${s.f} joins while already in the call`);
      inCall.set(s.f, 1);
    }
    if (s.do === 'move') {
      assert.ok(inCall.has(s.f), `${name}: feeder ${s.f} moves without joining`);
      assert.ok([1, 2].includes(s.channel), `${name}: invalid channel ${s.channel}`);
      assert.notEqual(inCall.get(s.f), s.channel, `${name}: feeder ${s.f} moves to its current channel`);
      assert.ok((busyUntil.get(s.f) ?? 0) <= s.at, `${name}: feeder ${s.f} moves at ${s.at}s mid-play`);
      if (s.channel === 2) assert.ok(scenario.needsChannel2, `${name}: channel 2 must be marked as required`);
      inCall.set(s.f, s.channel);
    }
    if (s.do === 'leave') {
      assert.ok(inCall.has(s.f), `${name}: feeder ${s.f} leaves without joining`);
      assert.ok((busyUntil.get(s.f) ?? 0) <= s.at, `${name}: feeder ${s.f} leaves at ${s.at}s mid-play`);
      inCall.delete(s.f);
    }
    if (s.do === 'play') {
      assert.ok(inCall.has(s.f), `${name}: feeder ${s.f} plays at ${s.at}s while not in the call`);
      assert.ok((busyUntil.get(s.f) ?? 0) <= s.at, `${name}: feeder ${s.f} plays over itself at ${s.at}s`);
      busyUntil.set(s.f, s.at + references[`feeder${s.f}-seg${s.seg}.ogg`].seconds);
    }
  }
  assert.equal(inCall.size, 0, `${name}: feeders still in the call at the end`);
}

test('every scenario timeline is valid against the clip lengths', () => {
  for (const [name, sc] of Object.entries(SCENARIOS)) checkTimeline(name, sc);
  checkTimeline('soak', soakScenario(30));
  checkTimeline('soak-12', soakScenario(12));
});

test('the soak scenario runs about 30 minutes and includes rejoins', () => {
  const sc = soakScenario(30);
  const last = Math.max(...sc.steps.map((s) => s.at));
  assert.ok(last > 29 * 60 && last <= 30 * 60, `ends at ${last}s`);
  assert.ok(sc.steps.filter((s) => s.do === 'join').length > 3);
});

test('expectedSpeech joins each feeder\'s played segments in order', () => {
  const sc = { steps: [{ at: 0, f: 1, do: 'join' }, { at: 1, f: 1, do: 'play', seg: 1 }, { at: 30, f: 1, do: 'play', seg: 0 }] };
  const exp = expectedSpeech(sc, references).get(1);
  assert.equal(exp.get(1), `${references['feeder1-seg1.ogg'].text} ${references['feeder1-seg0.ogg'].text}`);
  assert.equal(exp.has(2), false);
});

test('channel-move scores each feeder against the clip played in that channel', () => {
  const sc = SCENARIOS['channel-move'];
  assert.deepEqual(sc.steps.filter((s) => s.do === 'move').map(({ f, channel }) => [f, channel]), [[1, 2], [2, 2]]);
  assert.deepEqual(expectedSpeech(sc, references), new Map([
    [1, new Map([[1, references['feeder1-seg0.ogg'].text], [2, references['feeder2-seg0.ogg'].text]])],
    [2, new Map([[1, references['feeder1-seg1.ogg'].text], [2, references['feeder2-seg1.ogg'].text]])],
  ]));
});

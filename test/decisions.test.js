import { test } from 'node:test';
import assert from 'node:assert/strict';
import { shouldAutoJoin, shouldAutoLeave, countsAsPerson, parseSpeakerBotIds } from '../src/voice/decisions.js';

test('shouldAutoJoin true when >1 human and autoJoin enabled and not connected', () => {
  assert.equal(shouldAutoJoin({ humanCount: 2, autoJoin: true, connected: false }), true);
});

test('shouldAutoJoin false when autoJoin disabled', () => {
  assert.equal(shouldAutoJoin({ humanCount: 5, autoJoin: false, connected: false }), false);
});

test('shouldAutoJoin false when already connected', () => {
  assert.equal(shouldAutoJoin({ humanCount: 5, autoJoin: true, connected: true }), false);
});

test('shouldAutoJoin false when <=1 human', () => {
  assert.equal(shouldAutoJoin({ humanCount: 1, autoJoin: true, connected: false }), false);
});

test('shouldAutoLeave true when connected and <=1 human', () => {
  assert.equal(shouldAutoLeave({ humanCount: 1, connected: true }), true);
  assert.equal(shouldAutoLeave({ humanCount: 2, connected: true }), false);
  assert.equal(shouldAutoLeave({ humanCount: 0, connected: false }), false);
});

test('countsAsPerson: humans count, bots do not, unless listed as e2e speaker bots', () => {
  const human = { id: '1', bot: false };
  const feeder = { id: '2', bot: true };
  const otherBot = { id: '3', bot: true };
  assert.equal(countsAsPerson(human), true);
  assert.equal(countsAsPerson(feeder), false);
  const e2e = parseSpeakerBotIds(' 2, 9 ');
  assert.equal(countsAsPerson(feeder, e2e), true);
  assert.equal(countsAsPerson(otherBot, e2e), false);
  assert.equal(parseSpeakerBotIds(undefined).size, 0);
});

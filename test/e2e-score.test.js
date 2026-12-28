import { test } from 'node:test';
import assert from 'node:assert/strict';
import { normalizeWords, wordErrorRate, scoreMeeting, passes } from '../e2e/voice/score.mjs';

test('normalizeWords lowercases and drops punctuation', () => {
  assert.deepEqual(normalizeWords('Hello, World! It\'s me.'), ['hello', 'world', "it's", 'me']);
});

test('wordErrorRate counts substitutions, deletions, and insertions', () => {
  assert.equal(wordErrorRate('the cat sat', 'the cat sat'), 0);
  assert.equal(wordErrorRate('the cat sat', 'the dog sat'), 1 / 3);
  assert.equal(wordErrorRate('the cat sat', 'the cat'), 1 / 3);
  assert.equal(wordErrorRate('the cat sat', 'the cat sat down'), 1 / 3);
  assert.equal(wordErrorRate('the cat sat', ''), 1);
});

const speakers = [
  { userId: 'a', reference: 'alpha bravo charlie delta the' },
  { userId: 'b', reference: 'echo foxtrot golf hotel the' },
];

test('scoreMeeting scores a clean recording as passing', () => {
  const s = scoreMeeting({ speakers, utterances: [
    { user_id: 'a', start_ms: 0, text: 'Alpha bravo charlie delta the.' },
    { user_id: 'b', start_ms: 10, text: 'echo foxtrot golf hotel the' },
  ] });
  assert.deepEqual(s.perSpeaker.map((p) => p.wer), [0, 0]);
  assert.deepEqual(s.missingSpeakers, []);
  assert.equal(s.misattributionRate, 0);
  assert.equal(passes(s), true);
});

test('scoreMeeting catches a dropped speaker', () => {
  const s = scoreMeeting({ speakers, utterances: [{ user_id: 'a', start_ms: 0, text: 'alpha bravo charlie delta the' }] });
  assert.deepEqual(s.missingSpeakers, ['b']);
  assert.equal(passes(s), false);
});

test('scoreMeeting catches words credited to the wrong speaker', () => {
  const s = scoreMeeting({ speakers, utterances: [
    { user_id: 'a', start_ms: 0, text: 'alpha bravo charlie delta the' },
    { user_id: 'a', start_ms: 5, text: 'echo foxtrot golf hotel the' },
  ] });
  assert.equal(s.misattributionRate, 0.5);
  assert.equal(passes(s), false);
});

test('scoreMeeting joins a speaker\'s utterances in time order', () => {
  const s = scoreMeeting({ speakers: [speakers[0]], utterances: [
    { user_id: 'a', start_ms: 20, text: 'delta the' },
    { user_id: 'a', start_ms: 0, text: 'alpha bravo charlie' },
  ] });
  assert.equal(s.perSpeaker[0].wer, 0);
});

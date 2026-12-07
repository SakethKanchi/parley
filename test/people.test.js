import { test } from 'node:test';
import assert from 'node:assert/strict';
import { splitAssigneeNames, matchAttendee, resolveAssignees } from '../src/store/people.js';

const attendees = [
  { user_id: 'u1', display_name: 'Dana Reyes' },
  { user_id: 'u2', display_name: 'Omar' },
  { user_id: 'u3', display_name: 'Priya S' },
  { user_id: 'u4', display_name: 'Sam Lee' },
  { user_id: 'u5', display_name: 'Sam Ortiz' },
];

test('splitAssigneeNames splits on commas, ampersands, slashes and "and"', () => {
  assert.deepEqual(splitAssigneeNames('Dana, Omar'), ['Dana', 'Omar']);
  assert.deepEqual(splitAssigneeNames('Dana & @Omar / Priya and Sam'), ['Dana', 'Omar', 'Priya', 'Sam']);
  assert.deepEqual(splitAssigneeNames('Andrew'), ['Andrew']);
  assert.deepEqual(splitAssigneeNames(null), []);
  assert.deepEqual(splitAssigneeNames(' , '), []);
});

test('matchAttendee resolves exact, first-name, and over-long names', () => {
  assert.equal(matchAttendee('dana reyes', attendees).userId, 'u1');
  assert.equal(matchAttendee('Dana', attendees).userId, 'u1');
  assert.equal(matchAttendee('Omar Kumar', attendees).userId, 'u2');
  assert.equal(matchAttendee('Dana', attendees).displayName, 'Dana Reyes');
});

test('matchAttendee leaves ambiguous and unknown names unlinked', () => {
  assert.deepEqual(matchAttendee('Sam', attendees), { userId: null, displayName: 'Sam' });
  assert.deepEqual(matchAttendee('Marcus', attendees), { userId: null, displayName: 'Marcus' });
});

test('resolveAssignees collapses two spellings of the same person', () => {
  const out = resolveAssignees('Dana, Dana Reyes, Marcus', attendees);
  assert.deepEqual(out, [
    { userId: 'u1', displayName: 'Dana Reyes' },
    { userId: null, displayName: 'Marcus' },
  ]);
});

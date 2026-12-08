import { mkdirSync, renameSync, writeFileSync } from 'node:fs';
import { renderNotes, chunk } from '../../../src/delivery/discord-notes.js';
import { threadName } from '../../../src/delivery/post.js';

const meeting = { channel_name: 'general', started_at: '2026-06-04T10:00:00.000Z' };
const meta = { channelName: meeting.channel_name, date: meeting.started_at };
const notes = {
  tldr: 'We discussed the launch.',
  topics: [{ title: 'Launch', points: ['date set', 'owners assigned'] }],
  decisions: ['Launch on Friday'],
  openQuestions: ['Who writes the post?'],
  actionItems: [
    { assignee: 'Alice', task: 'finish API' },
    { assignee: 'Bob', task: 'check the schedule' },
    { assignee: 'Alice', task: 'write tests' },
    { assignee: null, task: 'book venue' },
  ],
};
const talktime = [
  { displayName: 'Alice', ms: 60000, words: 120, pct: 75 },
  { displayName: 'Bob', ms: 20000, words: 40, pct: 25 },
];
const cases = [
  { name: 'normal', notes, talktime },
  { name: 'empty', notes: {}, talktime: [], meta: { channelName: '', date: '' } },
  { name: 'titled', notes: { ...notes, title: 'Launch plan' }, talktime },
  { name: 'untitled', notes: { ...notes, title: '' }, talktime: [] },
  {
    name: 'odd shapes',
    notes: {
      title: { unexpected: true },
      tldr: ['hi', null, [true, null, 'bye'], {}],
      topics: ['plain topic', 9, { title: null, points: 'A🇯🇵é' }, { points: [null, 8, {}] }],
      decisions: [null, 1, true, {}],
      openQuestions: 'ok',
      actionItems: [
        { assignee: 0, task: 3 },
        { assignee: 1, task: null },
        { assignee: false, task: {} },
        { assignee: '1', task: 'a different key' },
        { assignee: 'Unassigned' },
        { assignee: '', task: ['later', null] },
        { assignee: 1, task: 'same numeric key' },
        { assignee: {}, task: 'first object' },
        { assignee: {}, task: 'second object' },
      ],
    },
    talktime: [
      { displayName: null, pct: 1e-7, words: 1e21 },
      { displayName: ['Ola', null], pct: 0.000001, words: 1000000000000000100 },
      { displayName: 'Lin', pct: 42.5, words: -0 },
      { pct: 1.2345678901234567, words: 9007199254740992 },
    ],
  },
  { name: 'non-ASCII', notes: { title: 'Réunion 東京', tldr: 'Ça marche! 你好' }, talktime: [] },
  { name: 'emoji', notes: { title: ' ' + '😀'.repeat(49), tldr: '😀😀😀😀😀😀😀😀' }, talktime: [] },
];

if (process.argv.includes('--write')) {
  const goldens = cases.map((input) => {
    const inputMeta = input.meta ?? meta;
    const markdown = renderNotes(input.notes, input.talktime, inputMeta);
    return {
      ...input,
      meta: inputMeta,
      meeting,
      markdown,
      threadName: threadName(input.notes, meeting),
      chunks: [8, 16, 64, 1900].map((limit) => ({ limit, parts: chunk(markdown, limit) })),
    };
  });

  const dir = new URL('../../../target/', import.meta.url);
  mkdirSync(dir, { recursive: true });
  const temp = new URL('delivery-goldens-' + process.pid + '.json', dir);
  writeFileSync(temp, JSON.stringify(goldens, null, 2) + '\n');
  renameSync(temp, new URL('delivery-goldens.json', dir));
}

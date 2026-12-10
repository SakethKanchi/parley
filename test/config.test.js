import { test } from 'node:test';
import assert from 'node:assert/strict';
import { openDb } from '../src/store/db.js';
import { getGuildConfig, setGuildConfig, DEFAULTS } from '../src/store/config.js';

test('getGuildConfig returns defaults for unknown guild', () => {
  const db = openDb(':memory:');
  assert.deepEqual(getGuildConfig(db, 'g'), { guildId: 'g', ...DEFAULTS });
});

test('setGuildConfig merges and persists partial updates', () => {
  const db = openDb(':memory:');
  setGuildConfig(db, 'g', { summarizerProvider: 'ollama', whisperModel: 'medium' });
  const c = getGuildConfig(db, 'g');
  assert.equal(c.summarizerProvider, 'ollama');
  assert.equal(c.whisperModel, 'medium');
  assert.equal(c.autoJoin, DEFAULTS.autoJoin); // untouched default
});

test('setGuildConfig second update keeps prior values', () => {
  const db = openDb(':memory:');
  setGuildConfig(db, 'g', { summarizerProvider: 'ollama' });
  setGuildConfig(db, 'g', { language: 'es' });
  const c = getGuildConfig(db, 'g');
  assert.equal(c.summarizerProvider, 'ollama');
  assert.equal(c.language, 'es');
});

test('setGuildConfig round-trips boolean false', () => {
  const db = openDb(':memory:');
  setGuildConfig(db, 'g', { useThread: false, autoJoin: false });
  const c = getGuildConfig(db, 'g');
  assert.equal(c.useThread, false);
  assert.equal(c.autoJoin, false);
});

test('setGuildConfig ignores undefined patch values and pins guildId', () => {
  const db = openDb(':memory:');
  assert.doesNotThrow(() => setGuildConfig(db, 'g', { summarizerModel: undefined, language: 'es', guildId: 'evil' }));
  const c = getGuildConfig(db, 'g');
  assert.equal(c.language, 'es');
  assert.equal(c.guildId, 'g');               // not 'evil'
  assert.equal(c.summarizerModel, DEFAULTS.summarizerModel); // undefined patch ignored
});

test('setGuildConfig can reset notesChannelId back to null', () => {
  const db = openDb(':memory:');
  setGuildConfig(db, 'g', { notesChannelId: '123' });
  setGuildConfig(db, 'g', { notesChannelId: null });
  assert.equal(getGuildConfig(db, 'g').notesChannelId, null);
});

test('summaryLanguage defaults to en', () => {
  const db = openDb(':memory:');
  assert.equal(getGuildConfig(db, 'g').summaryLanguage, 'en');
});

test('setGuildConfig persists summaryLanguage', () => {
  const db = openDb(':memory:');
  setGuildConfig(db, 'g', { summaryLanguage: 'de' });
  assert.equal(getGuildConfig(db, 'g').summaryLanguage, 'de');
});

test('summary prompt stays NULL (built-in) until a guild writes its own', () => {
  const db = openDb(':memory:');
  const stored = (g) => db.sql.prepare(`SELECT summary_prompt FROM guild_config WHERE guild_id = ?`).get(g).summary_prompt;
  assert.equal(getGuildConfig(db, 'g1').summaryPrompt, null);
  // Saving an unrelated setting must not snapshot the built-in prompt into the row.
  setGuildConfig(db, 'g1', { language: 'de' });
  assert.equal(stored('g1'), null);
  setGuildConfig(db, 'g1', { summaryPrompt: 'Return concise JSON notes.' });
  setGuildConfig(db, 'g1', { language: 'fr' });
  assert.equal(getGuildConfig(db, 'g1').summaryPrompt, 'Return concise JSON notes.');
  setGuildConfig(db, 'g1', { summaryPrompt: null });
  assert.equal(stored('g1'), null);
});

test('sttProvider defaults to sidecar', () => {
  const db = openDb(':memory:');
  assert.equal(getGuildConfig(db, 'g').sttProvider, 'sidecar');
  assert.equal(getGuildConfig(db, 'g').sttModel, null);
});

test('setGuildConfig persists sttProvider + sttModel', () => {
  const db = openDb(':memory:');
  setGuildConfig(db, 'g', { sttProvider: 'openai', sttModel: 'whisper-1' });
  const c = getGuildConfig(db, 'g');
  assert.equal(c.sttProvider, 'openai');
  assert.equal(c.sttModel, 'whisper-1');
  assert.equal(c.whisperModel, DEFAULTS.whisperModel); // sidecar model untouched
});

test('setGuildConfig persists recordingRetention, summarizerEnabled, autoTranscribe, and sttPrompt', () => {
  const db = openDb(':memory:');
  const def = getGuildConfig(db, 'g');
  assert.equal(def.recordingRetention, 'immediately');
  assert.equal(def.summarizerEnabled, true);
  assert.equal(def.autoTranscribe, true);
  assert.equal(def.sttPrompt, null);

  setGuildConfig(db, 'g', { recordingRetention: '7d', summarizerEnabled: false, autoTranscribe: false, sttPrompt: 'Parley, Discord' });
  const c = getGuildConfig(db, 'g');
  assert.equal(c.recordingRetention, '7d');
  assert.equal(c.summarizerEnabled, false);
  assert.equal(c.autoTranscribe, false);
  assert.equal(c.sttPrompt, 'Parley, Discord');
});

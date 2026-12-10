export const DEFAULTS = {
  summarizerProvider: 'gemini',
  summarizerModel: 'gemini-2.5-flash',
  // null = no fallback; when set, getSummarizer wraps the primary so one
  // provider outage doesn't fail a meeting whose transcript is already intact.
  summarizerFallbackProvider: null,
  summarizerFallbackModel: null,
  sttProvider: 'sidecar',
  sttModel: null,
  whisperModel: 'small',
  notesChannelId: null,
  useThread: true,
  autoJoin: true,
  language: 'auto',
  summaryLanguage: 'en',
  recordingRetention: 'immediately',
  summarizerEnabled: true,
  autoTranscribe: true,
  // null = the built-in SUMMARY_PROMPT (notes.js), resolved at summarize time so
  // prompt improvements reach every server that hasn't written its own.
  summaryPrompt: null,
  sttPrompt: null,
};

const COLS = {
  summarizerProvider: 'summarizer_provider',
  summarizerModel: 'summarizer_model',
  summarizerFallbackProvider: 'summarizer_fallback_provider',
  summarizerFallbackModel: 'summarizer_fallback_model',
  sttProvider: 'stt_provider',
  sttModel: 'stt_model',
  whisperModel: 'whisper_model',
  notesChannelId: 'notes_channel_id',
  useThread: 'use_thread',
  autoJoin: 'auto_join',
  language: 'language',
  summaryLanguage: 'summary_language',
  recordingRetention: 'recording_retention',
  summarizerEnabled: 'summarizer_enabled',
  autoTranscribe: 'auto_transcribe',
  summaryPrompt: 'summary_prompt',
  sttPrompt: 'stt_prompt',
};

function fromRow(row) {
  return {
    summarizerProvider: row.summarizer_provider ?? DEFAULTS.summarizerProvider,
    summarizerModel: row.summarizer_model ?? DEFAULTS.summarizerModel,
    summarizerFallbackProvider: row.summarizer_fallback_provider ?? DEFAULTS.summarizerFallbackProvider,
    summarizerFallbackModel: row.summarizer_fallback_model ?? DEFAULTS.summarizerFallbackModel,
    sttProvider: row.stt_provider ?? DEFAULTS.sttProvider,
    sttModel: row.stt_model ?? DEFAULTS.sttModel,
    whisperModel: row.whisper_model ?? DEFAULTS.whisperModel,
    notesChannelId: row.notes_channel_id ?? DEFAULTS.notesChannelId,
    useThread: row.use_thread == null ? DEFAULTS.useThread : !!row.use_thread,
    autoJoin: row.auto_join == null ? DEFAULTS.autoJoin : !!row.auto_join,
    language: row.language ?? DEFAULTS.language,
    summaryLanguage: row.summary_language ?? DEFAULTS.summaryLanguage,
    recordingRetention: row.recording_retention ?? DEFAULTS.recordingRetention,
    summarizerEnabled: row.summarizer_enabled == null ? DEFAULTS.summarizerEnabled : !!row.summarizer_enabled,
    autoTranscribe: row.auto_transcribe == null ? DEFAULTS.autoTranscribe : !!row.auto_transcribe,
    summaryPrompt: row.summary_prompt ?? DEFAULTS.summaryPrompt,
    sttPrompt: row.stt_prompt ?? DEFAULTS.sttPrompt,
  };
}

export function getGuildConfig(db, guildId) {
  const row = db.sql.prepare(`SELECT * FROM guild_config WHERE guild_id = ?`).get(guildId);
  return { guildId, ...(row ? fromRow(row) : DEFAULTS) };
}

export function setGuildConfig(db, guildId, patch) {
  const current = getGuildConfig(db, guildId);
  // Drop undefined keys (node:sqlite cannot bind undefined) and pin guildId so a
  // stray patch key can't corrupt the row identity or the returned object.
  const safePatch = Object.fromEntries(Object.entries(patch).filter(([, v]) => v !== undefined));
  const merged = { ...current, ...safePatch, guildId };
  db.sql.prepare(
    `INSERT OR REPLACE INTO guild_config
       (guild_id, summarizer_provider, summarizer_model, summarizer_fallback_provider, summarizer_fallback_model, stt_provider, stt_model, whisper_model, notes_channel_id, use_thread, auto_join, language, summary_language, recording_retention, summarizer_enabled, auto_transcribe, summary_prompt, stt_prompt)
     VALUES (@guildId, @summarizerProvider, @summarizerModel, @summarizerFallbackProvider, @summarizerFallbackModel, @sttProvider, @sttModel, @whisperModel, @notesChannelId, @useThread, @autoJoin, @language, @summaryLanguage, @recordingRetention, @summarizerEnabled, @autoTranscribe, @summaryPrompt, @sttPrompt)`
  ).run({
    guildId,
    summarizerProvider: merged.summarizerProvider,
    summarizerModel: merged.summarizerModel,
    summarizerFallbackProvider: merged.summarizerFallbackProvider,
    summarizerFallbackModel: merged.summarizerFallbackModel,
    sttProvider: merged.sttProvider,
    sttModel: merged.sttModel,
    whisperModel: merged.whisperModel,
    notesChannelId: merged.notesChannelId,
    useThread: merged.useThread ? 1 : 0,
    autoJoin: merged.autoJoin ? 1 : 0,
    language: merged.language,
    summaryLanguage: merged.summaryLanguage,
    recordingRetention: merged.recordingRetention,
    summarizerEnabled: merged.summarizerEnabled ? 1 : 0,
    autoTranscribe: merged.autoTranscribe ? 1 : 0,
    summaryPrompt: merged.summaryPrompt,
    sttPrompt: merged.sttPrompt,
  });
  return merged;
}

export const CONFIG_COLS = COLS;

// src/web/api.js
import { Router } from 'express';
import { ChannelType } from 'discord.js';
import { rm } from 'node:fs/promises';
import { join } from 'node:path';
import { getGuildConfig, setGuildConfig } from '../store/config.js';
import { validateSetup, availableProviders, KNOWN_PROVIDERS } from '../commands/setup-logic.js';
import { config as env } from '../config/env.js';
import { askMeeting } from '../adapters/summarizer/ask.js';
import { getSummarizer } from '../adapters/summarizer/index.js';
import { buildTranscript, computeTalkTime } from '../pipeline/summarize.js';
import { resolveSummaryLanguage } from '../adapters/summarizer/languages.js';
import { SUMMARY_PROMPT } from '../adapters/summarizer/notes.js';
import { listModels, clearModelCache, DEFAULT_MODELS } from '../adapters/summarizer/models.js';
import { connectionStatus, setConnection, assertSafeHttpUrl } from '../store/secrets.js';
import { COMMAND_CATALOG } from '../commands/definitions.js';
import { retryMeeting, retryPlan, RETRYABLE_STATUSES } from '../pipeline/retry.js';
import { availableSttProviders } from '../adapters/stt/index.js';
import { requireAdmin } from './auth.js';

function audioDir(id) {
  return join(env.dataDir, 'audio', String(id));
}

function guildName(client, id, dbNames = {}) {
  return client?.guilds?.cache?.get(id)?.name || dbNames[id] || id;
}

// Does any configured guild still use the local sidecar for transcription?
// Default provider is 'sidecar', so an unconfigured guild counts as sidecar.
function anyGuildUsesSidecar(db) {
  try {
    const rows = db.sql.prepare(`SELECT stt_provider FROM guild_config`).all();
    if (rows.length === 0) return true;
    return rows.some((row) => (row.stt_provider ?? 'sidecar') === 'sidecar');
  } catch { return true; }
}

export function apiRouter({ db, bot = null, client = null, sidecar = null }) {
  const r = Router();
  // The live Discord client may not exist yet (bot starts lazily once creds are
  // set). Always resolve it fresh from the controller so routes pick it up the
  // moment the bot connects, without rebuilding the router. `client` is still
  // accepted directly for tests and the standalone server.
  const liveClient = () => bot?.client || client;

  // Active recordings for a guild, enriched with the voice channel's current
  // members (so the UI can show who's live). Reads in-memory bot sessions; empty
  // when no bot is attached (e.g. the standalone read-only server). Sessions
  // carry a `phase`: 'recording' (capture in progress) or 'processing'
  // (recording stopped, transcribe/summarize pipeline still running).
  function liveMeetings(guildId) {
    const sessions = (bot && typeof bot.liveMeetings === 'function' ? bot.liveMeetings() : [])
      .filter((s) => s.guildId === guildId);
    const c = liveClient();
    return sessions.map((s) => {
      let attendees = db.listAttendees(s.meetingId).map((a) => ({ id: a.user_id, displayName: a.display_name }));
      // Once the bot has left the channel (phase 'processing'), the live voice
      // roster is irrelevant — stick with the stored attendees.
      if (s.phase !== 'processing') {
        const channel = c?.guilds?.cache?.get(s.guildId)?.channels?.cache?.get(s.channelId);
        if (channel?.members) {
          // Prefer the live voice-channel roster (people who joined mid-meeting).
          const live = [...channel.members.values()].filter((m) => !m.user?.bot)
            .map((m) => ({ id: m.id, displayName: m.displayName }));
          if (live.length) attendees = live;
        }
      }
      return { ...s, attendees };
    });
  }

  r.get('/guilds', (_req, res) => {
    const c = liveClient();
    const fromDb = db.listGuilds().map(({ guild_id }) => guild_id);
    const fromCache = c ? [...c.guilds.cache.values()].map((g) => g.id) : [];
    const allIds = [...new Set([...fromDb, ...fromCache])];
    const dbNames = db.getGuildNames();
    res.json(allIds.map((id) => ({ id, name: guildName(c, id, dbNames) })));
  });

  r.get('/guilds/:g/meetings', (req, res) => {
    res.json(db.listRecentRich(req.params.g, 100));
  });

  // In-progress recordings for this guild, enriched with the channel's current
  // voice members (live attendees) when a Discord client is connected. The bot
  // holds active sessions in memory, so this is empty unless the bot is running.
  r.get('/guilds/:g/live', (req, res) => {
    res.json({ live: liveMeetings(req.params.g) });
  });

  // Stop a live recording from the dashboard. Finalizes the meeting (transcribe
  // + summarize + deliver) and disconnects the bot from the voice channel.
  r.post('/guilds/:g/live/:channelId/stop', async (req, res) => {
    if (!bot || typeof bot.stopMeeting !== 'function') {
      return res.status(400).json({ error: 'Live recording is not managed by this server.' });
    }
    try {
      const result = await bot.stopMeeting(req.params.g, req.params.channelId);
      if (!result.ok) return res.status(404).json(result);
      res.json({ ok: true });
    } catch (e) {
      res.status(500).json({ error: e.message });
    }
  });

  // Dashboard aggregates — headline stats, talk-time leaderboard, timeline.
  r.get('/guilds/:g/stats', (req, res) => {
    res.json({
      stats: db.guildStats(req.params.g),
      leaderboard: db.talkTimeLeaderboard(req.params.g),
      timeline: db.meetingsTimeline(req.params.g, 30),
    });
  });

  r.get('/meetings/:id', (req, res) => {
    const id = Number(req.params.id);
    const meeting = db.getMeeting(id);
    if (!meeting) return res.status(404).json({ error: 'meeting not found' });
    const plan = retryPlan(db, id, { dataDir: env.dataDir });
    res.json({
      meeting,
      summary: db.getSummary(id),
      attendees: db.listAttendees(id),
      utterances: db.listUtterances(id),
      retry: { eligible: RETRYABLE_STATUSES.has(meeting.status) && plan.ok, action: plan.action, reason: plan.reason || null },
    });
  });

  // Full export of a meeting for archiving/backup — the whole transcript (not the
  // 20-line preview /raw shows) plus notes. `?format=md` returns a self-contained
  // markdown document as a file download; the default returns JSON. Complements
  // the lack of any retention/backup story.
  r.get('/meetings/:id/export', async (req, res) => {
    const id = Number(req.params.id);
    const meeting = db.getMeeting(id);
    if (!meeting) return res.status(404).json({ error: 'meeting not found' });
    const summary = db.getSummary(id);
    const attendees = db.listAttendees(id).map((a) => a.display_name);
    const utterances = db.listUtterances(id);
    const date = (meeting.started_at || '').slice(0, 10);
    if (req.query.format === 'md') {
      const { renderNotes } = await import('../delivery/discord-notes.js');
      const lines = [`# ${summary?.notes?.title || meeting.channel_name || 'Meeting'} — ${date}`, ''];
      if (attendees.length) lines.push(`**Attendees:** ${attendees.join(', ')}`, '');
      if (summary?.notes) lines.push(renderNotes(summary.notes, summary.talktime || [],
        { channelName: meeting.channel_name, date: meeting.started_at }), '');
      lines.push('## Full transcript', '');
      for (const u of utterances) {
        const t = Math.floor((u.start_ms || 0) / 1000);
        const mm = String(Math.floor(t / 60)).padStart(2, '0');
        const ss = String(t % 60).padStart(2, '0');
        lines.push(`**[${mm}:${ss}] ${u.display_name}:** ${u.text}`);
      }
      const md = lines.join('\n');
      res.setHeader('Content-Type', 'text/markdown; charset=utf-8');
      res.setHeader('Content-Disposition', `attachment; filename="meeting-${id}-${date}.md"`);
      return res.send(md);
    }
    res.setHeader('Content-Disposition', `attachment; filename="meeting-${id}-${date}.json"`);
    res.json({ meeting, summary, attendees, utterances });
  });

  // Retry a failed/stuck meeting: re-summarize if the transcript survived, else
  // re-transcribe from the saved PCM. Posts to Discord too when a live client
  // is attached. Returns the new status so the UI can refresh.
  r.post('/meetings/:id/retry', async (req, res) => {
    const id = Number(req.params.id);
    const meeting = db.getMeeting(id);
    if (!meeting) return res.status(404).json({ error: 'meeting not found' });
    const c = liveClient();
    const deliver = c
      ? async (notes, talktime) => {
          const cfg = getGuildConfig(db, meeting.guild_id);
          const { postNotes } = await import('../delivery/post.js');
          await postNotes({ client: c, meeting, cfg, notes, talktime });
        }
      : null;
    try {
      const result = await retryMeeting(db, id, { dataDir: env.dataDir, deliver });
      if (!result.ok) return res.status(502).json({ error: result.reason || 'Retry failed.', ...result });
      res.json({ ok: true, ...result, meeting: db.getMeeting(id) });
    } catch (e) {
      res.status(500).json({ error: e.message });
    }
  });

  r.delete('/meetings/:id', requireAdmin, async (req, res) => {
    const id = Number(req.params.id);
    const meeting = db.getMeeting(id);
    if (!meeting) return res.status(404).json({ error: 'meeting not found' });
    db.deleteMeeting(id);
    await rm(audioDir(id), { recursive: true, force: true }).catch(() => {});
    res.json({ ok: true });
  });

  // Merge sourceIds into the target meeting, then re-summarize the combined
  // transcript. Sources must share the target's guild.
  r.post('/meetings/:id/merge', requireAdmin, async (req, res) => {
    const targetId = Number(req.params.id);
    const target = db.getMeeting(targetId);
    if (!target) return res.status(404).json({ error: 'meeting not found' });
    const sourceIds = (Array.isArray(req.body?.sourceIds) ? req.body.sourceIds : [])
      .map(Number).filter((s) => s && s !== targetId);
    if (sourceIds.length === 0) return res.status(400).json({ error: 'sourceIds required' });
    for (const sid of sourceIds) {
      const m = db.getMeeting(sid);
      if (!m) return res.status(404).json({ error: `meeting ${sid} not found` });
      if (m.guild_id !== target.guild_id) return res.status(400).json({ error: 'meetings belong to different guilds' });
    }

    const merged = db.mergeMeetings(targetId, sourceIds);

    // Re-summarize the now-combined transcript and replace the target's notes.
    const utterances = db.listUtterances(targetId).map((u) => ({
      displayName: u.display_name, userId: u.user_id, text: u.text,
      startMs: u.start_ms, endMs: u.end_ms,
    }));
    const cfg = getGuildConfig(db, target.guild_id);
    const transcript = buildTranscript(utterances);
    const talktime = computeTalkTime(utterances);
    const meta = {
      channelName: target.channel_name, date: target.started_at,
      attendees: db.listAttendees(targetId).map((a) => a.display_name),
      summaryLanguage: resolveSummaryLanguage(cfg),
      summaryPrompt: cfg.summaryPrompt,
    };
    try {
      const summarizer = getSummarizer(cfg);
      const notes = await summarizer.summarize(transcript, meta);
      db.clearSummary(targetId);
      db.saveSummary(targetId, notes, talktime, summarizer.lastUsed ?? `${cfg.summarizerProvider}:${cfg.summarizerModel || ''}`);
      db.replaceAutoTodos(targetId, target.guild_id, notes.actionItems || [], target.started_at);
    } catch (e) {
      // Data is already merged; surface the summarize failure but don't unwind.
      return res.status(502).json({ error: e.message, merged });
    }
    for (const sid of merged) await rm(audioDir(sid), { recursive: true, force: true }).catch(() => {});
    res.json({ ok: true, merged });
  });

  r.get('/guilds/:g/todos', (req, res) => {
    const { open, assignee } = req.query;
    const opts = { open: open === '1' };
    if (assignee !== undefined) opts.assignee = assignee === '__unassigned__' ? null : assignee;
    res.json(db.listTodos(req.params.g, opts));
  });

  r.get('/guilds/:g/assignees', (req, res) => {
    res.json(db.listAssignees(req.params.g));
  });

  // People who attended this server's meetings, for the reassign picker.
  r.get('/guilds/:g/people', (req, res) => {
    res.json(db.listPeople(req.params.g));
  });

  const TODO_ERROR_STATUS = { INVALID: 400, NOT_FOUND: 404, DUPLICATE: 409 };
  function todoError(res, e) {
    const status = TODO_ERROR_STATUS[e.code];
    if (!status) throw e;
    res.status(status).json({ error: e.message });
  }

  // Edit an action item: any of { done, task, assignees }.
  r.patch('/todos/:id', requireAdmin, (req, res) => {
    const body = req.body || {};
    const patch = {};
    if ('done' in body) patch.done = !!body.done;
    if ('task' in body) patch.task = body.task;
    if ('assignees' in body) {
      if (!Array.isArray(body.assignees)) return res.status(400).json({ error: 'assignees must be an array' });
      patch.assignees = body.assignees;
    }
    try {
      const todo = db.updateTodo(Number(req.params.id), patch);
      if (!todo) return res.status(404).json({ error: 'action item not found' });
      res.json({ ok: true, todo });
    } catch (e) { todoError(res, e); }
  });

  r.delete('/todos/:id', requireAdmin, (req, res) => {
    if (!db.deleteTodo(Number(req.params.id))) return res.status(404).json({ error: 'action item not found' });
    res.json({ ok: true });
  });

  r.post('/todos/:id/restore', requireAdmin, (req, res) => {
    if (!db.restoreTodo(Number(req.params.id))) return res.status(404).json({ error: 'action item not found' });
    res.json({ ok: true, todo: db.getTodo(Number(req.params.id)) });
  });

  // Fold duplicates into the oldest of `ids`.
  r.post('/todos/merge', requireAdmin, (req, res) => {
    try {
      res.json({ ok: true, todo: db.mergeTodos(req.body?.ids) });
    } catch (e) { todoError(res, e); }
  });

  r.get('/guilds/:g/search', (req, res) => {
    const q = (req.query.q || '').trim();
    res.json(q ? db.searchUtterances(req.params.g, q) : []);
  });

  r.get('/guilds/:g/config', (req, res) => {
    const guild = liveClient()?.guilds?.cache?.get(req.params.g);
    const channels = guild
      ? [...guild.channels.cache.filter((c) => c.type === ChannelType.GuildText).values()]
          .map((c) => ({ id: c.id, name: c.name }))
      : [];
    const provs = availableProviders(db);
    const secrets = {};
    for (const p of provs) secrets[p.id] = { set: !!p.hasKey };
    res.json({
      config: getGuildConfig(db, req.params.g),
      defaultSummaryPrompt: SUMMARY_PROMPT,
      providers: provs,
      sttProviders: availableSttProviders(db, env),
      channels,
      defaultModels: DEFAULT_MODELS,
      secrets,
    });
  });

  r.patch('/guilds/:g/config', async (req, res) => {
    const result = validateSetup(req.body, db);
    if (!result.ok) return res.status(400).json({ error: result.error });
    const config = setGuildConfig(db, req.params.g, result.patch);
    // Follow the transcription backend with the local sidecar process: start it
    // when a guild switches to the sidecar, and stop it when no guild needs it
    // anymore (switched everything to a cloud API). Best-effort, non-blocking.
    let sidecarStatus = sidecar ? sidecar.status() : null;
    if (sidecar && sidecar.managed() && result.patch.sttProvider !== undefined) {
      try {
        if (result.patch.sttProvider === 'sidecar') {
          await sidecar.start();
        } else if (!anyGuildUsesSidecar(db)) {
          await sidecar.stop();
        }
        sidecarStatus = sidecar.status();
      } catch { /* surface via status only */ }
    }
    res.json({ ok: true, config, sidecar: sidecarStatus });
  });

  // ── Provider registry CRUD ──────────────────────────────────────────────
  r.get('/providers', (_req, res) => {
    const rows = db.listProviders().map(({ api_key, ...rest }) => ({ ...rest, hasKey: !!api_key }));
    res.json({ providers: rows });
  });

  r.post('/providers', requireAdmin, (req, res) => {
    const { id, name, kind, caps, baseUrl, apiKey, models } = req.body || {};
    if (!id || !name) return res.status(400).json({ error: 'id and name are required.' });
    if (!/^[a-z0-9]([a-z0-9_-]*[a-z0-9])?$/.test(id)) {
      return res.status(400).json({ error: 'id must be lowercase alphanumeric with hyphens/underscores.' });
    }
    if (id === 'sidecar' || id === 'none' || id === 'fake') {
      return res.status(400).json({ error: `"${id}" is reserved.` });
    }
    const validKinds = ['gemini', 'openai-compatible', 'ollama'];
    if (kind && !validKinds.includes(kind)) {
      return res.status(400).json({ error: `kind must be one of: ${validKinds.join(', ')}.` });
    }
    const validCaps = ['summarizer', 'stt', 'both'];
    if (caps && !validCaps.includes(caps)) {
      return res.status(400).json({ error: `caps must be one of: ${validCaps.join(', ')}.` });
    }
    if (baseUrl) {
      try { assertSafeHttpUrl(String(baseUrl).trim(), 'Base URL'); } catch (e) {
        return res.status(400).json({ error: e.message });
      }
    }
    const row = db.upsertProvider({
      id,
      name,
      kind: kind || 'openai-compatible',
      caps: caps || 'both',
      baseUrl: baseUrl ? String(baseUrl).trim() : baseUrl,
      apiKey,
      models,
    });
    const { api_key, ...safe } = row;
    res.json({ ok: true, provider: { ...safe, hasKey: !!api_key } });
  });

  r.patch('/providers/:id', requireAdmin, (req, res) => {
    const existing = db.getProvider(req.params.id);
    if (!existing) return res.status(404).json({ error: 'provider not found' });
    const { name, kind, caps, baseUrl, apiKey, models } = req.body || {};
    const nextUrl = baseUrl !== undefined ? (baseUrl ? String(baseUrl).trim() : '') : (existing.base_url || '');
    if (nextUrl) {
      try { assertSafeHttpUrl(nextUrl, 'Base URL'); } catch (e) {
        return res.status(400).json({ error: e.message });
      }
    }
    const urlChanged = baseUrl !== undefined && nextUrl !== (existing.base_url || '');
    const hasNewKey = typeof apiKey === 'string' && apiKey.trim().length > 0;
    if (urlChanged && existing.api_key && !hasNewKey) {
      return res.status(400).json({ error: 'Provide apiKey when changing baseUrl for a provider with a saved key.' });
    }
    const row = db.upsertProvider({
      id: req.params.id,
      name: name ?? existing.name,
      kind: kind ?? existing.kind,
      caps: caps ?? existing.caps,
      baseUrl: baseUrl !== undefined ? (nextUrl || null) : existing.base_url,
      apiKey: apiKey !== undefined ? apiKey : null,
      models: models !== undefined ? models : existing.models,
    });
    const { api_key, ...safe } = row;
    clearModelCache(req.params.id);
    res.json({ ok: true, provider: { ...safe, hasKey: !!api_key } });
  });

  r.delete('/providers/:id', requireAdmin, (req, res) => {
    const existing = db.getProvider(req.params.id);
    if (!existing) return res.status(404).json({ error: 'provider not found' });
    db.deleteProvider(req.params.id);
    clearModelCache(req.params.id);
    res.json({ ok: true });
  });

  r.post('/providers/detect-models', requireAdmin, async (req, res) => {
    const { id, kind, baseUrl, apiKey } = req.body || {};
    const existing = id ? db.getProvider(id) : null;
    const existingKey = existing?.api_key || (id ? env[id]?.apiKey : null) || null;
    const savedUrl = (existing?.base_url || (id ? (env[id]?.baseUrl || env[id]?.url) : '') || '').trim();
    const requestedUrl = (baseUrl !== undefined && baseUrl !== '') ? String(baseUrl).trim() : '';
    const urlToUse = requestedUrl || savedUrl;
    if (urlToUse) {
      try { assertSafeHttpUrl(urlToUse, 'Base URL'); } catch (e) {
        return res.status(400).json({ error: e.message });
      }
    }
    const hasNewKey = !!(apiKey && String(apiKey).trim());
    const urlChanged = !!requestedUrl && requestedUrl !== savedUrl;
    if (urlChanged && existingKey && !hasNewKey) {
      return res.status(400).json({ error: 'Provide apiKey when testing a different baseUrl than the saved provider URL.' });
    }
    const keyToUse = hasNewKey ? String(apiKey).trim() : (urlChanged ? null : (existingKey || null));
    const kindToUse = kind || existing?.kind || 'openai-compatible';
    const result = await listModels(
      { id: id || 'tmp-detect', kind: kindToUse, base_url: urlToUse, api_key: keyToUse },
      { timeoutMs: 8000, refresh: true }
    );
    let savedModels = [];
    try {
      const parsed = JSON.parse(existing?.models || '[]');
      savedModels = Array.isArray(parsed) ? parsed : [];
    } catch { /* legacy */ }
    const savedById = new Map(savedModels.map((model) => {
      const modelId = typeof model === 'string' ? model : model?.id || model?.name;
      return [modelId, typeof model === 'object' && Array.isArray(model.caps) ? model.caps : null];
    }).filter(([modelId]) => modelId));
    res.json({
      ok: result.source === 'live',
      models: result.models.map((m) => m.id),
      modelCaps: Object.fromEntries([...savedById].filter(([, c]) => Array.isArray(c))),
      error: result.error,
    });
  });

  r.post('/providers/:id/test', requireAdmin, async (req, res) => {
    const row = db.getProvider(req.params.id);
    if (!row) return res.status(404).json({ error: 'provider not found' });
    const result = await listModels(row, { timeoutMs: 8000, refresh: true });
    res.json({ ok: result.source === 'live', count: result.models.length, models: result.models.map((m) => m.id), error: result.error });
  });

  r.get('/providers/:id/models', async (req, res) => {
    const p = req.params.id;
    const row = db.getProvider(p) || (KNOWN_PROVIDERS.includes(p)
      ? { id: p, kind: p === 'gemini' ? 'gemini' : p === 'ollama' ? 'ollama' : 'openai-compatible' }
      : null);
    if (!row) return res.status(400).json({ error: 'provider not found' });
    res.json(await listModels(row, { refresh: req.query.refresh === '1' }));
  });

  r.put('/providers/:provider/key', requireAdmin, (req, res) => {
    const p = req.params.provider;
    const key = req.body?.key ?? '';
    const existing = db.getProvider(p);
    if (!existing && !['gemini', 'openai', 'opencode', 'openrouter'].includes(p)) {
      return res.status(400).json({ error: 'Unknown provider' });
    }
    db.upsertProvider({
      id: p,
      name: existing?.name || p,
      kind: existing?.kind || (p === 'gemini' ? 'gemini' : 'openai-compatible'),
      caps: existing?.caps || 'both',
      baseUrl: existing?.base_url || null,
      apiKey: key || null,
    });
    clearModelCache(p);
    res.json({ ok: true });
  });

  // ── System / connection ─────────────────────────────────────────────────
  // The slash-command reference for the dashboard's Commands page.
  r.get('/commands', (_req, res) => {
    res.json({ commands: COMMAND_CATALOG });
  });

  // Overall onboarding + bot connection state for the UI. Never leaks secrets.
  r.get('/system/status', (_req, res) => {
    const c = liveClient();
    const provs = availableProviders(db);
    const secrets = {};
    for (const p of provs) secrets[p.id] = { set: !!p.hasKey };
    res.json({
      connection: connectionStatus(env),
      providers: provs,
      sttProviders: availableSttProviders(db, env),
      secrets,
      bot: bot
        ? bot.status()
        // No controller (standalone server): report live client if present.
        : { state: c ? 'ready' : 'stopped', connected: !!c, hasCreds: !!env.discordToken,
            user: c?.user ? { tag: c.user.tag, id: c.user.id } : null, guildCount: c?.guilds?.cache?.size ?? 0 },
      managed: !!bot,
      sttUrl: env.sttUrl,
      sidecar: sidecar ? sidecar.status() : null,
    });
  });

  // Save Discord token / client id / STT url (any subset), persist to .env,
  // apply live, and (re)start the bot if it's managed and creds are present.
  r.put('/system/connection', requireAdmin, async (req, res) => {
    const patch = {};
    for (const k of ['discordToken', 'discordClientId', 'sttUrl']) {
      if (typeof req.body?.[k] === 'string') patch[k] = req.body[k];
    }
    if (Object.keys(patch).length === 0) return res.status(400).json({ error: 'No recognized settings to update.' });
    let connection;
    try {
      connection = await setConnection(patch, { env });
    } catch (e) {
      // Invalid input (bad STT URL, control chars) → 400, not a server error.
      return res.status(400).json({ error: e.message });
    }
    try {
      let botResult = null;
      // Restart the bot when Discord creds changed and we manage it.
      if (bot && (patch.discordToken !== undefined || patch.discordClientId !== undefined)) {
        botResult = await bot.restart();
      }
      res.json({ ok: true, connection, bot: bot ? bot.status() : null, botResult });
    } catch (e) {
      res.status(500).json({ error: e.message });
    }
  });

  // Manually (re)start or stop the bot.
  r.post('/system/bot/:action', requireAdmin, async (req, res) => {
    if (!bot) return res.status(400).json({ error: 'Bot is not managed by this server.' });
    const { action } = req.params;
    try {
      if (action === 'start') await bot.start();
      else if (action === 'restart') await bot.restart();
      else if (action === 'stop') await bot.stop();
      else return res.status(400).json({ error: `Unknown action "${action}".` });
      res.json({ ok: true, bot: bot.status() });
    } catch (e) {
      res.status(500).json({ error: e.message });
    }
  });

  // Start/stop/restart the local STT sidecar process from the dashboard. The
  // sidecar is a single global process (transcription backend), so this is not
  // per-guild. Unmanaged in Docker (separate container) — report that clearly.
  r.post('/system/sidecar/:action', requireAdmin, async (req, res) => {
    if (!sidecar) return res.status(400).json({ error: 'Sidecar is not managed by this server.' });
    const { action } = req.params;
    if (!sidecar.managed() && action !== 'status') {
      return res.status(400).json({ error: sidecar.status().error || 'Local sidecar is not manageable here (running in Docker or STT_URL is remote).', sidecar: sidecar.status() });
    }
    try {
      let result = { ok: true };
      if (action === 'start') result = await sidecar.start();
      else if (action === 'restart') result = await sidecar.restart();
      else if (action === 'stop') result = await sidecar.stop();
      else if (action !== 'status') return res.status(400).json({ error: `Unknown action "${action}".` });
      const status = sidecar.status();
      if (!result.ok) return res.status(502).json({ error: result.error || 'Sidecar action failed.', sidecar: status });
      res.json({ ok: true, sidecar: status });
    } catch (e) {
      res.status(500).json({ error: e.message });
    }
  });

  r.post('/guilds/:g/meetings/:id/ask', async (req, res) => {
    const id = Number(req.params.id);
    const meeting = db.getMeeting(id);
    if (!meeting) return res.status(404).json({ error: 'meeting not found' });
    const question = (req.body?.question || '').trim();
    if (!question) return res.status(400).json({ error: 'question required' });
    const transcript = db.listUtterances(id).map((u) => `${u.display_name}: ${u.text}`).join('\n');
    try {
      const answer = await askMeeting({
        cfg: getGuildConfig(db, meeting.guild_id), db, question, transcript,
        meta: { channelName: meeting.channel_name, date: meeting.started_at,
          attendees: db.listAttendees(id).map((a) => a.display_name) },
      });
      res.json({ answer });
    } catch (e) { res.status(502).json({ error: e.message }); }
  });

  return r;
}

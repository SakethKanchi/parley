import { Router } from 'express';
import { ChannelType } from 'discord.js';
import { readdirSync, createReadStream, statSync } from 'node:fs';
import { rm } from 'node:fs/promises';
import { join } from 'node:path';
import { getGuildConfig, setGuildConfig } from '../store/config.js';
import { validateSetup, availableProviders, KNOWN_PROVIDERS, RECORDING_RETENTION_OPTIONS, RECORDING_RETENTION_LABELS } from '../commands/setup-logic.js';
import { LANGUAGES } from '../adapters/summarizer/languages.js';
import { config as env } from '../config/env.js';
import { askMeeting } from '../adapters/summarizer/ask.js';
import { getSummarizer } from '../adapters/summarizer/index.js';
import { buildTranscript, computeTalkTime } from '../pipeline/summarize.js';
import { resolveSummaryLanguage } from '../adapters/summarizer/languages.js';
import { SUMMARY_PROMPT } from '../adapters/summarizer/notes.js';
import { listModels, clearModelCache, DEFAULT_MODELS } from '../adapters/summarizer/models.js';
import { connectionStatus, setConnection } from '../store/secrets.js';
import { COMMAND_CATALOG } from '../commands/definitions.js';
import { retryMeeting, retranscribeMeeting, retryPlan, RETRYABLE_STATUSES } from '../pipeline/retry.js';
import { availableSttProviders } from '../adapters/stt/index.js';
import { parsePcmName, wavHeader, pcmDurationMs } from '../voice/audio.js';
import { requireAdmin } from './auth.js';
import { registerCompareRoutes } from './compare-routes.js';
import { getMeetingProgress, clearMeetingProgress } from '../pipeline/progress.js';
import { cancelJob } from '../pipeline/jobs.js';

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

export function apiRouter({ db, bot = null, client = null, sidecar = null, env: envOverride = null }) {
  const r = Router();
  const effectiveEnv = envOverride || env;
  const liveClient = () => bot?.client || client;
  const audioDir = (id) => join(effectiveEnv.dataDir, 'audio', String(id));

  function liveMeetings(guildId) {
    const sessions = (bot && typeof bot.liveMeetings === 'function' ? bot.liveMeetings() : [])
      .filter((s) => s.guildId === guildId);
    const c = liveClient();
    return sessions.map((s) => {
      let attendees = db.listAttendees(s.meetingId).map((a) => ({ id: a.user_id, displayName: a.display_name }));
      if (s.phase !== 'processing') {
        const channel = c?.guilds?.cache?.get(s.guildId)?.channels?.cache?.get(s.channelId);
        if (channel?.members) {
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

  r.get('/guilds/:g/live', (req, res) => {
    res.json({ live: liveMeetings(req.params.g) });
  });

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
    let pcmCount = 0;
    try {
      pcmCount = readdirSync(audioDir(id)).filter((f) => f.endsWith('.pcm')).length;
    } catch {}
    const cfg = getGuildConfig(db, meeting.guild_id);
    res.json({
      meeting,
      summary: db.getSummary(id),
      attendees: db.listAttendees(id),
      utterances: db.listUtterances(id),
      hasAudio: pcmCount > 0,
      pcmCount,
      sttPrompt: cfg.sttPrompt || '',
      sttProviders: availableSttProviders(db, env),
      retry: { eligible: RETRYABLE_STATUSES.has(meeting.status) && plan.ok, action: plan.action, reason: plan.reason || null },
      progress: getMeetingProgress(id),
    });
  });

  r.get('/meetings/:id/progress', (req, res) => {
    const id = Number(req.params.id);
    const progress = getMeetingProgress(id);
    res.json({ ok: true, active: !!progress, progress });
  });

  // Cancel an in-flight transcription/summarize pipeline. Aborts the job's
  // AbortController so transcribeTracks stops hitting the STT endpoint and the
  // orchestrator bails before saving partial results or running the summarizer.
  r.post('/meetings/:id/cancel', (req, res) => {
    const id = Number(req.params.id);
    const cancelled = cancelJob(id);
    if (cancelled) clearMeetingProgress(id);
    res.json({ ok: true, cancelled });
  });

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
      const lines = [`# ${meeting.channel_name || 'Meeting'} — ${date}`, ''];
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

  r.post('/meetings/:id/retranscribe', async (req, res) => {
    const id = Number(req.params.id);
    const meeting = db.getMeeting(id);
    if (!meeting) return res.status(404).json({ error: 'meeting not found' });

    let pcmCount = 0;
    try {
      pcmCount = readdirSync(audioDir(id)).filter((f) => f.endsWith('.pcm')).length;
    } catch {}
    if (pcmCount === 0) {
      return res.status(400).json({ error: 'No audio recordings remain for this meeting.' });
    }

    const { sttProvider, whisperModel, sttModel } = req.body || {};
    const c = liveClient();
    const deliver = c
      ? async (notes, talktime) => {
          const cfg = getGuildConfig(db, meeting.guild_id);
          const { postNotes } = await import('../delivery/post.js');
          await postNotes({ client: c, meeting, cfg, notes, talktime });
        }
      : null;

    try {
      const result = await retranscribeMeeting(db, id, {
        dataDir: env.dataDir,
        deliver,
        sttProvider,
        whisperModel,
        sttModel,
      });
      if (!result.ok) {
        return res.status(502).json({ error: result.reason || 'Retranscription failed.', ...result });
      }
      res.json({
        ok: true,
        ...result,
        meeting: db.getMeeting(id),
        summary: db.getSummary(id),
        utterances: db.listUtterances(id),
      });
    } catch (e) {
      res.status(500).json({ error: e.message });
    }
  });

  // Track active and recent comparison benchmark jobs per meeting
  const { compareJobs } = registerCompareRoutes(r, { db, audioDir });

  // Stream a specific audio track as a standard playable WAV file on the fly
  r.get(['/meetings/:id/audio-clip', '/meetings/:id/audio/:userId/:startMs'], async (req, res) => {
    const id = Number(req.params.id);
    if (!Number.isInteger(id)) return res.status(400).json({ error: 'invalid meeting id' });
    const meeting = db.getMeeting(id);
    if (!meeting) return res.status(404).json({ error: 'meeting not found' });

    const userId = String(req.params.userId || req.query.userId || '').replace(/[^a-zA-Z0-9_-]/g, '');
    const startMs = Number(req.params.startMs ?? req.query.startMs);
    if (!userId || !Number.isFinite(startMs) || startMs < 0) {
      return res.status(400).json({ error: 'valid userId and startMs are required' });
    }

    const dir = audioDir(id);
    const pcmPath = join(dir, `${userId}_${startMs}.pcm`);

    let fileStat;
    try {
      fileStat = statSync(pcmPath);
    } catch {
      return res.status(404).json({ error: 'Audio recording file not found' });
    }

    const header = wavHeader(fileStat.size);
    res.writeHead(200, {
      'Content-Type': 'audio/wav',
      'Content-Length': fileStat.size + header.length,
      'Accept-Ranges': 'none',
      'Cache-Control': 'private, max-age=86400',
    });
    res.write(header);
    const stream = createReadStream(pcmPath);
    stream.on('error', (err) => {
      console.error('[audio] Stream error:', err);
      if (!res.headersSent) res.status(500).end();
      else res.end();
    });
    stream.pipe(res);
  });

  // List all available audio tracks for a meeting
  r.get('/meetings/:id/audio-tracks', (req, res) => {
    const id = Number(req.params.id);
    const meeting = db.getMeeting(id);
    if (!meeting) return res.status(404).json({ error: 'meeting not found' });

    const dir = audioDir(id);
    let files = [];
    try {
      files = readdirSync(dir).filter((f) => f.endsWith('.pcm'));
    } catch {}

    const attendees = db.listAttendees(id);
    const nameMap = new Map(attendees.map((a) => [a.user_id, a.display_name]));

    const tracks = files.map((f) => {
      const { userId, startMs } = parsePcmName(f);
      let size = 0;
      try { size = statSync(join(dir, f)).size; } catch {}
      return {
        userId,
        displayName: nameMap.get(userId) || userId,
        startMs,
        durationMs: pcmDurationMs(size),
        sizeBytes: size,
        audioUrl: `/api/meetings/${id}/audio-clip?userId=${encodeURIComponent(userId)}&startMs=${startMs}`,
      };
    }).sort((a, b) => a.startMs - b.startMs);

    res.json({ ok: true, tracks, count: tracks.length });
  });

  // List all available STT providers with models parsed and capability-filtered
  r.get('/stt-providers', (_req, res) => {
    res.json({ ok: true, providers: availableSttProviders(db, effectiveEnv) });
  });

  r.post('/meetings/:id/apply-transcription', requireAdmin, async (req, res) => {
    const id = Number(req.params.id);
    const meeting = db.getMeeting(id);
    if (!meeting) return res.status(404).json({ error: 'meeting not found' });
    const utterances = req.body?.utterances;
    if (!Array.isArray(utterances)) return res.status(400).json({ error: 'utterances array required' });

    db.sql.exec('BEGIN');
    try {
      db.sql.prepare(`DELETE FROM utterances WHERE meeting_id = ?`).run(id);
      const insert = db.sql.prepare(
        `INSERT INTO utterances (meeting_id, user_id, display_name, start_ms, end_ms, text)
         VALUES (?, ?, ?, ?, ?, ?)`
      );
      for (const u of utterances) {
        insert.run(id, u.userId, u.displayName, u.startMs, u.endMs, u.text);
      }
      db.sql.exec('COMMIT');
    } catch (e) {
      db.sql.exec('ROLLBACK');
      return res.status(500).json({ error: e.message });
    }
    res.json({ ok: true, utterances: db.listUtterances(id) });
  });

  r.post('/meetings/:id/clear-generated', requireAdmin, async (req, res) => {
    const id = Number(req.params.id);
    const meeting = db.getMeeting(id);
    if (!meeting) return res.status(404).json({ error: 'meeting not found' });

    // Stop any in-flight transcription/summarize pipeline before wiping its
    // generated data, so the job doesn't keep hammering the STT endpoint
    // against a meeting the user just cleared.
    cancelJob(id);

    let pcmCount = 0;
    try {
      pcmCount = readdirSync(audioDir(id)).filter((f) => f.endsWith('.pcm')).length;
    } catch {}
    if (pcmCount === 0) {
      return res.status(400).json({ error: 'Cannot clear generated data because no audio recordings exist for this meeting.' });
    }

    db.clearMeetingGeneratedData(id);
    res.json({
      ok: true,
      meeting: db.getMeeting(id),
      summary: db.getSummary(id),
      utterances: db.listUtterances(id),
    });
  });

  r.delete('/meetings/:id/audio', requireAdmin, async (req, res) => {
    const id = Number(req.params.id);
    const meeting = db.getMeeting(id);
    if (!meeting) return res.status(404).json({ error: 'meeting not found' });
    const job = compareJobs.get(id);
    if (job?.active && job.abortController) {
      job.abortController.abort();
      job.active = false;
    }
    await rm(audioDir(id), { recursive: true, force: true }).catch(() => {});
    res.json({ ok: true });
  });

  r.delete('/meetings/:id', requireAdmin, async (req, res) => {
    const id = Number(req.params.id);
    const meeting = db.getMeeting(id);
    if (!meeting) return res.status(404).json({ error: 'meeting not found' });
    // Abort any in-flight pipeline so it stops hitting the STT endpoint
    // against a meeting that's about to be deleted.
    cancelJob(id);
    db.deleteMeeting(id);
    await rm(audioDir(id), { recursive: true, force: true }).catch(() => {});
    res.json({ ok: true });
  });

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
      const summarizer = getSummarizer(cfg, db);
      const notes = await summarizer.summarize(transcript, meta);
      db.clearSummary(targetId);
      db.saveSummary(targetId, notes, talktime, summarizer.lastUsed ?? `${cfg.summarizerProvider}:${cfg.summarizerModel || ''}`);
      db.seedTodos(targetId, target.guild_id, notes.actionItems || [], target.started_at);
    } catch (e) {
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

  r.patch('/todos/:id', requireAdmin, (req, res) => {
    db.setTodoDone(Number(req.params.id), !!req.body.done);
    res.json({ ok: true });
  });

  r.get('/guilds/:g/search', (req, res) => {
    const q = (req.query.q || '').trim();
    res.json(q ? db.searchUtterances(req.params.g, q) : []);
  });

  const memberCache = new Map(); // guildId -> { until: number, members: [] }

  async function collectGuildMembers(guild, guildId, fetchDiscord = false) {
    const effectiveGuildId = guild?.id || guildId;
    if (!effectiveGuildId) return [];

    const now = Date.now();
    const hit = memberCache.get(effectiveGuildId);
    // Only use cached results if not explicitly refreshing and cache has more than basic initial entries
    if (!fetchDiscord && hit && hit.until > now && hit.members?.length > 4) {
      return hit.members;
    }

    const memberMap = new Map();
    const discoveredIds = new Set();

    const addMember = (m) => {
      if (!m || !m.id) return;
      discoveredIds.add(m.id);
      memberMap.set(m.id, {
        id: m.id,
        username: m.user?.username || m.username || m.id,
        displayName: m.displayName || m.user?.globalName || m.user?.username || m.name || m.id,
        isBot: !!(m.user?.bot || m.bot),
      });
    };

    if (guild) {
      if (guild.ownerId) discoveredIds.add(guild.ownerId);

      // 1. Cached members and bot client itself
      if (guild.client?.user) addMember(guild.client.user);
      for (const m of guild.members.cache.values()) addMember(m);

      // 2. Active voice states
      for (const vs of guild.voiceStates.cache.values()) {
        if (vs.id) discoveredIds.add(vs.id);
        if (vs.member) addMember(vs.member);
      }

      // 3. Channels: voice members & permission overwrites
      for (const ch of guild.channels.cache.values()) {
        if (ch.isVoiceBased?.() && ch.members) {
          for (const m of ch.members.values()) addMember(m);
        }
        if (ch.permissionOverwrites?.cache) {
          for (const [id, ow] of ch.permissionOverwrites.cache) {
            if (ow.type === 1) discoveredIds.add(id);
          }
        }
      }

      // 4. Integrations (all bots: music bots, utility bots, etc.)
      const integrationBots = [];
      try {
        const integrations = await guild.fetchIntegrations();
        const items = integrations.values ? Array.from(integrations.values()) : (Array.isArray(integrations) ? integrations : []);
        for (const i of items) {
          const botId = i.application?.bot?.id || i.user?.id;
          if (botId) {
            discoveredIds.add(botId);
            if (i.application?.bot) {
              const botInfo = {
                id: botId,
                username: i.application.bot.username || i.name,
                displayName: i.application.bot.username || i.name,
                isBot: true,
              };
              integrationBots.push(botInfo);
              memberMap.set(botId, botInfo);
            }
          }
        }
      } catch {}

      // 5. Audit logs (users & bots who performed actions or had roles updated)
      try {
        const logs = await guild.fetchAuditLogs({ limit: 100 });
        for (const entry of logs.entries.values()) {
          if (entry.executor?.id) {
            discoveredIds.add(entry.executor.id);
          }
          if (entry.target?.id && (entry.targetType === 'User' || entry.targetType === 'Member' || entry.target?.bot !== undefined || entry.target?.username)) {
            discoveredIds.add(entry.target.id);
          }
        }
      } catch {}

      // 6. Recent text channel messages (finds active chatters and command callers)
      try {
        for (const ch of guild.channels.cache.values()) {
          if (ch.isTextBased?.()) {
            try {
              const msgs = await ch.messages.fetch({ limit: 50 });
              for (const msg of msgs.values()) {
                if (msg.author?.id) {
                  discoveredIds.add(msg.author.id);
                }
              }
            } catch {}
          }
        }
      } catch {}

      // 7. Invites
      try {
        const invites = await guild.invites.fetch();
        for (const inv of invites.values()) {
          if (inv.inviter?.id) {
            discoveredIds.add(inv.inviter.id);
          }
        }
      } catch {}

      // 8. Meeting attendees from DB
      if (db && typeof db.sql?.prepare === 'function') {
        try {
          const rows = db.sql.prepare(`
            SELECT DISTINCT a.user_id, a.display_name
            FROM attendees a
            JOIN meetings m ON m.id = a.meeting_id
            WHERE m.guild_id = ?
          `).all(effectiveGuildId);
          for (const r of rows) {
            if (r.user_id) discoveredIds.add(r.user_id);
          }
        } catch {}
      }

      // 9. Batch fetch GuildMember objects for all discovered IDs to get up-to-date nicknames & details
      const idsToFetch = Array.from(discoveredIds);
      if (idsToFetch.length > 0) {
        try {
          const batch = await guild.members.fetch({ user: idsToFetch });
          if (batch && batch.size) {
            for (const m of batch.values()) addMember(m);
          }
        } catch {
          await Promise.allSettled(
            idsToFetch.slice(0, 50).map(async (id) => {
              try {
                const m = await guild.members.fetch(id);
                if (m) addMember(m);
              } catch {}
            })
          );
        }
      }

      // Re-apply integration bots to ensure bot status & names are preserved even if not cached in members
      for (const ib of integrationBots) {
        if (!memberMap.has(ib.id) || !memberMap.get(ib.id).isBot) {
          memberMap.set(ib.id, ib);
        }
      }

      // 10. If privileged Server Members intent is enabled on bot token, pull all members directly
      if (fetchDiscord) {
        try {
          await Promise.race([
            guild.members.fetch(),
            new Promise((_, reject) => setTimeout(() => reject(new Error('timeout')), 2500)),
          ]);
          for (const m of guild.members.cache.values()) addMember(m);
        } catch {}
      }
    }

    const result = Array.from(memberMap.values()).sort((a, b) => {
      if (a.isBot !== b.isBot) return a.isBot ? -1 : 1;
      return a.displayName.localeCompare(b.displayName);
    });

    memberCache.set(effectiveGuildId, { until: now + 5 * 60 * 1000, members: result });
    return result;
  }

  // ── Guild members (dedicated refresh endpoint) ─────────────────────────────
  r.get('/guilds/:g/members', async (req, res) => {
    const guild = liveClient()?.guilds?.cache?.get(req.params.g);
    const members = await collectGuildMembers(guild, req.params.g, req.query.refresh === '1');
    res.json({ members });
  });

  // ── Guild config ───────────────────────────────────────────────────────────
  r.get('/guilds/:g/config', async (req, res) => {
    const guild = liveClient()?.guilds?.cache?.get(req.params.g);
    const channels = guild
      ? [...guild.channels.cache.filter((c) => c.type === ChannelType.GuildText).values()]
          .map((c) => ({ id: c.id, name: c.name }))
      : [];
    const members = await collectGuildMembers(guild, req.params.g, req.query.refresh === '1');
    const provs = availableProviders(db);
    const secrets = {};
    for (const p of provs) {
      secrets[p.provider] = p.ok;
    }
    res.json({
      config: getGuildConfig(db, req.params.g),
      defaultSummaryPrompt: SUMMARY_PROMPT,
      providers: provs,
      sttProviders: availableSttProviders(db, env),
      channels,
      members,
      secrets,
      defaultModels: DEFAULT_MODELS,
      languages: LANGUAGES,
      recordingRetentionOptions: RECORDING_RETENTION_OPTIONS,
      recordingRetentionLabels: RECORDING_RETENTION_LABELS,
    });
  });

  r.patch('/guilds/:g/config', async (req, res) => {
    const result = validateSetup(req.body, db);
    if (!result.ok) return res.status(400).json({ error: result.error });
    const config = setGuildConfig(db, req.params.g, result.patch);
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

  // ── Provider CRUD ─────────────────────────────────────────────────────────
  r.get('/providers', (_req, res) => {
    // Never leak api_key to the client — replace with presence boolean.
    const providers = db.listProviders().map(({ api_key, ...rest }) => ({
      ...rest,
      hasKey: !!api_key,
    }));
    res.json(providers);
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
    const row = db.upsertProvider({
      id,
      name,
      kind: kind || 'openai-compatible',
      caps: caps || 'both',
      baseUrl,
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
    const row = db.upsertProvider({
      id: req.params.id,
      name: name ?? existing.name,
      kind: kind ?? existing.kind,
      caps: caps ?? existing.caps,
      baseUrl: baseUrl !== undefined ? baseUrl : existing.base_url,
      apiKey: apiKey !== undefined ? apiKey : null, // null = keep existing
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

  // Test connectivity & detect models from endpoint before saving.
  r.post('/providers/detect-models', requireAdmin, async (req, res) => {
    const { id, kind, baseUrl, apiKey } = req.body || {};
    const existing = id ? db.getProvider(id) : null;
    const existingKey = existing?.api_key || (id ? env[id]?.apiKey : null) || null;
    const keyToUse = (apiKey && apiKey.trim()) ? apiKey.trim() : (existingKey || null);
    const urlToUse = (baseUrl !== undefined && baseUrl !== '')
      ? baseUrl.trim()
      : (existing?.base_url || (id ? (env[id]?.baseUrl || env[id]?.url) : '') || '');
    const kindToUse = kind || existing?.kind || 'openai-compatible';

    const dummy = {
      id: id || 'tmp-detect',
      kind: kindToUse,
      base_url: urlToUse,
      api_key: keyToUse,
    };
    const result = await listModels(dummy, { timeoutMs: 8000, refresh: true });
    let savedModels = [];
    try {
      const parsed = JSON.parse(existing?.models || '[]');
      savedModels = Array.isArray(parsed) ? parsed : [];
    } catch { /* legacy comma-separated model list */ }
    const savedById = new Map(savedModels.map((model) => {
      const modelId = typeof model === 'string' ? model : model?.id || model?.name;
      return [modelId, typeof model === 'object' && Array.isArray(model.caps) ? model.caps : null];
    }).filter(([modelId]) => modelId));
    res.json({
      ok: result.source === 'live',
      // Keep models as IDs for API compatibility. modelCaps carries saved
      // choices separately so refreshing the catalog cannot reset them.
      models: result.models.map((m) => m.id),
      modelCaps: Object.fromEntries([...savedById].filter(([, caps]) => Array.isArray(caps))),
      error: result.error,
    });
  });

  // Test connectivity: try fetching the provider's model catalog.
  r.post('/providers/:id/test', requireAdmin, async (req, res) => {
    const row = db.getProvider(req.params.id);
    if (!row) return res.status(404).json({ error: 'provider not found' });
    const result = await listModels(row, { timeoutMs: 8000, refresh: true });
    res.json({
      ok: result.source === 'live',
      count: result.models.length,
      models: result.models.map((m) => m.id),
      error: result.error,
    });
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
    res.json({ ok: true });
  });

  // Live model catalog for a provider.
  r.get('/providers/:id/models', async (req, res) => {
    const p = req.params.id;
    const row = db.getProvider(p) || (KNOWN_PROVIDERS.includes(p)
      ? { id: p, kind: p === 'gemini' ? 'gemini' : p === 'ollama' ? 'ollama' : 'openai-compatible' }
      : null);
    if (!row) return res.status(400).json({ error: 'provider not found' });
    res.json(await listModels(row, { env, refresh: req.query.refresh === '1' }));
  });

  // ── System / connection ─────────────────────────────────────────────────
  r.get('/commands', (_req, res) => {
    res.json({ commands: COMMAND_CATALOG });
  });

  r.get('/system/status', (_req, res) => {
    const c = liveClient();
    res.json({
      connection: connectionStatus(env),
      providers: availableProviders(db),
      sttProviders: availableSttProviders(db, env),
      bot: bot
        ? bot.status()
        : { state: c ? 'ready' : 'stopped', connected: !!c, hasCreds: !!env.discordToken,
            user: c?.user ? { tag: c.user.tag, id: c.user.id } : null, guildCount: c?.guilds?.cache?.size ?? 0 },
      managed: !!bot,
      sttUrl: env.sttUrl,
      sidecar: sidecar ? sidecar.status() : null,
    });
  });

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
      return res.status(400).json({ error: e.message });
    }
    try {
      let botResult = null;
      if (bot && (patch.discordToken !== undefined || patch.discordClientId !== undefined)) {
        botResult = await bot.restart();
      }
      res.json({ ok: true, connection, bot: bot ? bot.status() : null, botResult });
    } catch (e) {
      res.status(500).json({ error: e.message });
    }
  });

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

  // Custom display name endpoints
  r.get('/guilds/:g/display-names', (req, res) => {
    const guildId = req.params.g;
    try {
      const names = db.getGuildCustomDisplayNames(guildId);
      res.json({ ok: true, displayNames: names });
    } catch (e) {
      res.status(500).json({ error: e.message });
    }
  });

  r.post('/guilds/:g/display-names', async (req, res) => {
    const guildId = req.params.g;
    const { userId, displayName } = req.body || {};
    if (!userId) return res.status(400).json({ error: 'userId required' });
    try {
      if (displayName) {
        db.setCustomDisplayName(guildId, userId, displayName);
      } else {
        db.removeCustomDisplayName(guildId, userId);
      }
      const names = db.getGuildCustomDisplayNames(guildId);
      res.json({ ok: true, displayNames: names });
    } catch (e) {
      res.status(500).json({ error: e.message });
    }
  });

  return r;
}

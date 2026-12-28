#!/usr/bin/env node
// Prints the invite links for the e2e recorder and feeder bots from .env.e2e,
// so they need no clicking through the portal's URL generator.
// Usage: npm run e2e:voice:invite
import { existsSync, readFileSync } from 'node:fs';
import { parseEnv } from 'node:util';

const P = { ViewChannel: 1n << 10n, SendMessages: 1n << 11n, EmbedLinks: 1n << 14n, Connect: 1n << 20n,
  Speak: 1n << 21n, UseVAD: 1n << 25n, CreatePublicThreads: 1n << 35n, SendMessagesInThreads: 1n << 38n };
const sum = (...ps) => ps.reduce((a, b) => a | b, 0n).toString();
// Same set as the README's Parley invite, plus View Channel and Send Messages in Threads.
const RECORDER = sum(P.ViewChannel, P.SendMessages, P.EmbedLinks, P.Connect, P.Speak, P.UseVAD,
  P.CreatePublicThreads, P.SendMessagesInThreads);
const FEEDER = sum(P.ViewChannel, P.Connect, P.Speak, P.UseVAD);

// A bot token's first segment is its user id in base64; for a bot that is also the application id.
export const appIdFromToken = (token) => Buffer.from(token.split('.')[0], 'base64').toString('utf8');

export function inviteUrl(clientId, permissions, guildId) {
  const q = new URLSearchParams({ client_id: clientId, scope: 'bot applications.commands', permissions });
  if (guildId) { q.set('guild_id', guildId); q.set('disable_guild_select', 'true'); }
  return `https://discord.com/oauth2/authorize?${q}`;
}

if (import.meta.url === `file://${process.argv[1]}`) {
  const path = new URL('../../.env.e2e', import.meta.url);
  if (!existsSync(path)) { console.error('.env.e2e is missing; see e2e/voice/README.md.'); process.exit(1); }
  const env = parseEnv(readFileSync(path, 'utf8'));
  const guild = env.E2E_GUILD_ID || undefined;
  if (env.E2E_RECORDER_CLIENT_ID) console.log(`recorder: ${inviteUrl(env.E2E_RECORDER_CLIENT_ID, RECORDER, guild)}`);
  else console.log('recorder: set E2E_RECORDER_CLIENT_ID first');
  const feeders = (env.E2E_FEEDER_TOKENS || '').split(',').map((t) => t.trim()).filter(Boolean);
  feeders.forEach((t, i) => console.log(`feeder ${i + 1}: ${inviteUrl(appIdFromToken(t), FEEDER, guild)}`));
  if (feeders.length < 3) console.log(`feeders: ${3 - feeders.length} token(s) still missing in E2E_FEEDER_TOKENS`);
}

// Live settings management for the web UI.
//
// Connection settings (DISCORD_TOKEN, DISCORD_CLIENT_ID, STT_URL) are stored
// in the .env file and applied to the in-memory `config` singleton so changes
// take effect without an env reload.
//
// Provider API keys now live in the `providers` table (managed from the
// dashboard), NOT in .env.  See store/db.js provider CRUD.
//
// Security: the web server binds 127.0.0.1 only. Secret values (the Discord
// token) are NEVER returned to the client — only whether they are set.

import { readFile, writeFile } from 'node:fs/promises';
import { existsSync } from 'node:fs';
import { config, resolveEnvFile } from '../config/env.js';

// Core connection settings. `secret: true` means the value is never returned to
// the client (the Discord token), only its presence.
const CONNECTION_SETTINGS = {
  discordToken: { env: 'DISCORD_TOKEN', secret: true, apply: (c, v) => { c.discordToken = v; } },
  discordClientId: { env: 'DISCORD_CLIENT_ID', secret: false, apply: (c, v) => { c.discordClientId = v; } },
  sttUrl: { env: 'STT_URL', secret: false, apply: (c, v) => { c.sttUrl = v || 'http://127.0.0.1:8000'; } },
};

/**
 * Upsert `KEY=value` in a .env file's text, preserving everything else. If the
 * key exists (even commented/empty) it's replaced in place; otherwise appended.
 */
export function upsertEnvLine(text, key, value) {
  const safe = String(value ?? '');
  const line = `${key}=${safe}`;
  // Escape regex metacharacters in the key so a future non-identifier key can't
  // corrupt the match (keys are hardcoded today, but this keeps it safe).
  const escapedKey = key.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
  const re = new RegExp(`^${escapedKey}=.*$`, 'm');
  if (re.test(text)) return text.replace(re, line);
  const sep = text.length && !text.endsWith('\n') ? '\n' : '';
  return `${text}${sep}${line}\n`;
}

// Guard against .env injection: a value with a newline (or other control char)
// would write extra KEY=value lines into the file, letting an attacker set
// arbitrary env vars (e.g. redirect OPENAI_BASE_URL to exfiltrate the real key).
// Reject rather than silently strip so the caller sees the bad input.
function assertEnvSafe(value) {
  if (/[\r\n\x00-\x1f]/.test(value)) {
    throw new Error('Value contains illegal control characters.');
  }
}

// Reject URLs that point at link-local / cloud-metadata / loopback-hijack
// targets — a settable endpoint that we POST audio or API keys to is an SSRF
// primitive. http(s) only. Set ALLOW_REMOTE_STT=1 to permit blocked hosts.
export function assertSafeHttpUrl(value, label = 'URL') {
  if (!value) return;
  let url;
  try { url = new URL(value); } catch { throw new Error(`${label} is not a valid URL.`); }
  if (url.protocol !== 'http:' && url.protocol !== 'https:') {
    throw new Error(`${label} must use http or https.`);
  }
  if (process.env.ALLOW_REMOTE_STT === '1') return;
  const host = url.hostname;
  // Cloud metadata endpoints and IPv4/IPv6 link-local ranges.
  const blocked =
    host === '169.254.169.254' ||
    host === 'metadata.google.internal' ||
    /^169\.254\./.test(host) ||           // IPv4 link-local
    /^fe80:/i.test(host) ||               // IPv6 link-local
    host === '[::]' || host === '0.0.0.0';
  if (blocked) {
    throw new Error(`${label} points at a blocked address. Set ALLOW_REMOTE_STT=1 to override.`);
  }
}

function assertSttUrlSafe(value) {
  assertSafeHttpUrl(value, 'STT URL');
}

/** Persist a single KEY=value to the env file (creating it if needed). */
async function persistEnv(key, value, envPath) {
  const existing = existsSync(envPath) ? await readFile(envPath, 'utf8') : '';
  await writeFile(envPath, upsertEnvLine(existing, key, value), 'utf8');
}

/**
 * Current connection settings for the UI: presence for secrets, value for the
 * rest. Never leaks the Discord token.
 */
export function connectionStatus(env = config) {
  return {
    discordToken: { set: !!env.discordToken },
    discordClientId: { set: !!env.discordClientId, value: env.discordClientId || '' },
    sttUrl: { set: !!env.sttUrl, value: env.sttUrl || '' },
  };
}

/**
 * Apply a patch of connection settings. Only known keys are accepted. Each is
 * applied to the live config and persisted. A `secret` value of '' clears it.
 * Returns the new connectionStatus.
 */
export async function setConnection(patch = {}, { env = config, envPath = resolveEnvFile() } = {}) {
  const keys = Object.keys(patch).filter((k) => Object.prototype.hasOwnProperty.call(CONNECTION_SETTINGS, k));
  for (const k of keys) {
    const spec = CONNECTION_SETTINGS[k];
    const trimmed = String(patch[k] ?? '').trim();
    assertEnvSafe(trimmed);
    if (k === 'sttUrl') assertSttUrlSafe(trimmed);
    spec.apply(env, trimmed || undefined);
    await persistEnv(spec.env, trimmed, envPath);
  }
  return connectionStatus(env);
}

export { CONNECTION_SETTINGS };

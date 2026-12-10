// src/voice/blacklist.js

/**
 * Normalizes user blacklist input into an array of clean Discord user IDs.
 * Supports string arrays, JSON arrays, and comma/whitespace-separated strings.
 */
export function parseBlacklist(val) {
  if (!val) return [];
  if (Array.isArray(val)) {
    return val.map((s) => String(s).replace(/[<@!>]/g, '').trim()).filter(Boolean);
  }
  if (typeof val === 'string') {
    const trimmed = val.trim();
    if (!trimmed) return [];
    try {
      const parsed = JSON.parse(trimmed);
      if (Array.isArray(parsed)) {
        return parsed.map((s) => String(s).replace(/[<@!>]/g, '').trim()).filter(Boolean);
      }
    } catch {}
    return trimmed
      .replace(/[<@!>]/g, '')
      .split(/[\s,]+/)
      .map((s) => s.trim())
      .filter(Boolean);
  }
  return [];
}

/**
 * Checks whether a user/member is blacklisted.
 * Matches strictly on Discord user IDs (never usernames, tags, or display names)
 * so display-name collisions cannot drop speech from the wrong person.
 *
 * @param {string[]|string} blacklist
 * @param {string} userId
 * @param {object|null} member Optional Discord GuildMember fallback for id lookup
 * @returns {boolean}
 */
export function isUserBlacklisted(blacklist, userId, member = null) {
  const list = parseBlacklist(blacklist);
  if (list.length === 0) return false;

  const uid = String(userId || member?.id || member?.user?.id || '')
    .replace(/[<@!>]/g, '')
    .trim();
  if (!uid) return false;

  return list.includes(uid);
}

// Link the summarizer's free-text assignee names to Discord users.
//
// The model writes names as it heard them: "Dana", "Dana Reyes",
// "Dana, Omar", "@priya". Each meeting's attendees carry the real
// (user_id, display_name) pairs, so a name resolves against them; a name no
// attendee claims stays as plain text (userId null) for a human to reassign.

const SEPARATORS = /\s*(?:,|&|\/|;|\band\b)\s*/i;

/** Split a raw assignee string into individual names. */
export function splitAssigneeNames(raw) {
  if (raw == null) return [];
  return [...new Set(String(raw).split(SEPARATORS).map((n) => n.trim().replace(/^@/, '')).filter(Boolean))];
}

function norm(s) {
  return String(s).trim().replace(/^@/, '').replace(/\s+/g, ' ').toLowerCase();
}

// Attendees whose display name satisfies `pred`, collapsed to one per user.
function uniqueUser(attendees, pred) {
  const hits = new Map();
  for (const a of attendees) if (pred(norm(a.display_name))) hits.set(a.user_id, a);
  return hits.size === 1 ? [...hits.values()][0] : null;
}

/**
 * Resolve one name to an attendee. Tries, in order, and accepts a rule only
 * when exactly one user matches it (an ambiguous name stays unlinked):
 *   1. the same display name, ignoring case;
 *   2. the name is the start of a display name ("Dana" → "Dana Reyes");
 *   3. a display name is the start of the name ("Dana Reyes" → "Dana").
 * Returns { userId, displayName }; userId is null when nothing matched.
 */
export function matchAttendee(name, attendees) {
  const n = norm(name);
  const hit = uniqueUser(attendees, (dn) => dn === n)
    ?? uniqueUser(attendees, (dn) => dn.startsWith(`${n} `))
    ?? uniqueUser(attendees, (dn) => n.startsWith(`${dn} `));
  return hit
    ? { userId: hit.user_id, displayName: hit.display_name }
    : { userId: null, displayName: String(name).trim().replace(/^@/, '') };
}

/** Split and resolve a raw assignee string. Drops duplicate users. */
export function resolveAssignees(raw, attendees) {
  const out = [];
  const seen = new Set();
  for (const name of splitAssigneeNames(raw)) {
    const a = matchAttendee(name, attendees);
    const key = a.userId ?? `name:${a.displayName.toLowerCase()}`;
    if (seen.has(key)) continue;
    seen.add(key);
    out.push(a);
  }
  return out;
}

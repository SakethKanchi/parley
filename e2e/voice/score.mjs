// Scores a recorded meeting against what each feeder bot actually played:
// word error rate per speaker, missing speakers, and words credited to the
// wrong speaker.

// shortcut: no number normalization ("1984" vs "nineteen eighty four"); the
// LibriSpeech clips are chosen for prose, so digits are rare. Add one if WER
// shows number noise.
export function normalizeWords(text) {
  return String(text ?? '').toLowerCase().replace(/[^a-z0-9']+/g, ' ').trim().split(/\s+/).filter(Boolean);
}

// (substitutions + deletions + insertions) / reference words, by word-level edit distance.
export function wordErrorRate(reference, hypothesis) {
  const r = normalizeWords(reference);
  const h = normalizeWords(hypothesis);
  if (r.length === 0) return h.length === 0 ? 0 : 1;
  let prev = Array.from({ length: h.length + 1 }, (_, j) => j);
  for (let i = 1; i <= r.length; i++) {
    const cur = [i];
    for (let j = 1; j <= h.length; j++) {
      cur[j] = Math.min(prev[j] + 1, cur[j - 1] + 1, prev[j - 1] + (r[i - 1] === h[j - 1] ? 0 : 1));
    }
    prev = cur;
  }
  return prev[h.length] / r.length;
}

// speakers: [{ userId, reference }]; utterances: rows from the recorder's
// `utterances` table ({ user_id, start_ms, text }).
export function scoreMeeting({ speakers, utterances }) {
  const sorted = [...utterances].sort((a, b) => a.start_ms - b.start_ms);
  // Words that appear in exactly one speaker's reference identify that speaker.
  const owners = new Map();
  for (const s of speakers) {
    for (const w of new Set(normalizeWords(s.reference))) owners.set(w, owners.has(w) ? null : s.userId);
  }

  let totalWords = 0;
  let misattributedWords = 0;
  for (const u of sorted) {
    const words = normalizeWords(u.text);
    totalWords += words.length;
    const votes = new Map();
    for (const w of words) {
      const owner = owners.get(w);
      if (owner) votes.set(owner, (votes.get(owner) || 0) + 1);
    }
    const [best, bestVotes = 0] = [...votes].sort((a, b) => b[1] - a[1])[0] || [];
    if (best && best !== u.user_id && bestVotes > (votes.get(u.user_id) || 0)) misattributedWords += words.length;
  }

  const perSpeaker = speakers.map((s) => {
    const text = sorted.filter((u) => u.user_id === s.userId).map((u) => u.text).join(' ');
    return {
      userId: s.userId,
      referenceWords: normalizeWords(s.reference).length,
      recordedWords: normalizeWords(text).length,
      wer: wordErrorRate(s.reference, text),
    };
  });
  return {
    perSpeaker,
    missingSpeakers: perSpeaker.filter((p) => p.recordedWords === 0).map((p) => p.userId),
    misattributionRate: totalWords ? misattributedWords / totalWords : 0,
  };
}

export function passes(score, { maxWer = 0.25, maxMisattribution = 0.02 } = {}) {
  return score.missingSpeakers.length === 0
    && score.perSpeaker.every((p) => p.wer <= maxWer)
    && score.misattributionRate <= maxMisattribution;
}

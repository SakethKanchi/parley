export function emptyNotes() {
  return { title: '', tldr: '', topics: [], decisions: [], openQuestions: [], actionItems: [] };
}

export function normalizeNotes(obj = {}) {
  const base = emptyNotes();
  return {
    // Custom per-server prompts may omit the title; callers fall back to the date.
    title: typeof obj.title === 'string' ? obj.title.trim() : base.title,
    tldr: typeof obj.tldr === 'string' ? obj.tldr : base.tldr,
    topics: Array.isArray(obj.topics) ? [...obj.topics] : base.topics,
    decisions: Array.isArray(obj.decisions) ? [...obj.decisions] : base.decisions,
    openQuestions: Array.isArray(obj.openQuestions) ? [...obj.openQuestions] : base.openQuestions,
    actionItems: Array.isArray(obj.actionItems) ? [...obj.actionItems] : base.actionItems,
  };
}

export const SUMMARY_PROMPT = `You are a meeting-notes assistant. Read the speaker-labeled transcript and return ONLY a JSON object (no prose, no markdown fences) with this exact shape:
{
  "title": "3-8 word title naming the meeting's main subject",
  "tldr": "2-4 sentence overview",
  "topics": [{"title": "string", "points": ["string"]}],
  "decisions": ["string"],
  "openQuestions": ["string"],
  "actionItems": [{"assignee": "speaker display name or null", "task": "string"}]
}
Rules:
- The title names what the meeting was about (e.g. "Onboarding launch plan and QA owners"), never the date, channel, or the words "meeting" or "sync".
- Assign each action item to the speaker responsible using their display name; use null only if truly unassigned.
- Use the speaker names exactly as they appear in the transcript.
- Coverage scales with the meeting: every distinct subject discussed is its own topic. Do not collapse a long meeting into 2–3 topics. A later or shorter thread is still a topic.
- Points name people, tools, numbers, and decisions; "discussed X" is not a point.
- Density belongs in topics, decisions, openQuestions, and actionItems — not the tldr (2–4 sentences).
- If the transcript is short or unclear, still return the JSON with best-effort empty arrays.`;

export function summaryPrompt(meta = {}) {
  return meta.summaryPrompt ?? SUMMARY_PROMPT;
}

export function shouldAutoJoin({ humanCount, autoJoin, connected }) {
  return !!autoJoin && !connected && humanCount > 1;
}

export function shouldAutoLeave({ humanCount, connected }) {
  return !!connected && humanCount <= 1;
}

// Bot ids the voice e2e suite (e2e/voice/) treats as people, so its feeder bots
// trigger auto-join and get recorded. Empty unless E2E_SPEAKER_BOT_IDS is set.
export function parseSpeakerBotIds(value) {
  return new Set(String(value ?? '').split(',').map((s) => s.trim()).filter(Boolean));
}
const E2E_SPEAKER_BOT_IDS = parseSpeakerBotIds(process.env.E2E_SPEAKER_BOT_IDS);

// Whether a Discord user counts as a meeting participant (recorded, counted
// for auto-join/leave, listed as an attendee).
export function countsAsPerson(user, e2eBotIds = E2E_SPEAKER_BOT_IDS) {
  return !user.bot || e2eBotIds.has(user.id);
}

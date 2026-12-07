import { ChannelType } from 'discord.js';
import { renderNotes, chunk } from './discord-notes.js';

// Discord caps thread names at 100 characters.
export function threadName(notes, meeting) {
  const date = meeting.started_at.slice(0, 10);
  const name = notes?.title ? `${notes.title} · ${date}` : `Notes — ${meeting.channel_name} ${date}`;
  return name.slice(0, 100);
}

export async function postNotes({ client, meeting, cfg, notes, talktime }) {
  const channelId = cfg.notesChannelId || meeting.channel_id;
  const channel = await client.channels.fetch(channelId).catch(() => null);
  // Throw rather than silently dropping the notes: the pipeline records this as
  // a delivery failure (the meeting is still 'done' with notes in the dashboard)
  // instead of pretending the post succeeded with no trace.
  if (!channel) throw new Error(`Notes channel ${channelId} is unreachable (deleted or missing access).`);

  const md = renderNotes(notes, talktime, { channelName: meeting.channel_name, date: meeting.started_at });
  const parts = chunk(md);

  let target = channel;
  if (cfg.useThread && channel.type === ChannelType.GuildText) {
    // Fall back to the channel itself if thread creation fails (e.g. missing perms)
    // so the notes are never silently lost.
    target = await channel.threads
      .create({ name: threadName(notes, meeting) })
      .catch(() => channel);
  }
  for (const part of parts) await target.send(part);
}

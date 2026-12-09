// Feeder bots: separate Discord bot accounts that join the test voice channel
// and play known speech, standing in for meeting participants.
import { createReadStream } from 'node:fs';
import { Client, GatewayIntentBits } from 'discord.js';
import {
  joinVoiceChannel, createAudioPlayer, createAudioResource, entersState,
  AudioPlayerStatus, StreamType, VoiceConnectionStatus,
} from '@discordjs/voice';

export class Feeders {
  constructor({ tokens, guildId, channelIds, clipsDir }) {
    Object.assign(this, { tokens, guildId, channelIds, clipsDir });
    this.clients = [];
    this.connections = new Map(); // feeder number -> VoiceConnection
    this.players = new Map();
  }

  async login() {
    for (const token of this.tokens) {
      const client = new Client({ intents: [GatewayIntentBits.Guilds, GatewayIntentBits.GuildVoiceStates] });
      const ready = new Promise((resolve) => client.once('clientReady', resolve));
      await client.login(token);
      await ready;
      this.clients.push(client);
    }
    return this.clients.map((c) => c.user.id);
  }

  userId(f) { return this.clients[f - 1].user.id; }

  async join(f, channel = 1) {
    const channelId = this.channelIds[channel - 1];
    if (!channelId) throw new Error(`voice channel ${channel} is not configured`);
    const client = this.clients[f - 1];
    const guild = await client.guilds.fetch(this.guildId);
    // One process runs every feeder, so each needs its own connection group;
    // the default group would let one feeder's join replace another's.
    const connection = joinVoiceChannel({
      channelId, guildId: this.guildId, adapterCreator: guild.voiceAdapterCreator,
      group: client.user.id, selfDeaf: true, selfMute: false,
    });
    await entersState(connection, VoiceConnectionStatus.Ready, 20_000);
    if (this.connections.get(f) === connection) return;
    const player = createAudioPlayer();
    connection.subscribe(player);
    this.connections.set(f, connection);
    this.players.set(f, player);
  }

  async move(f, channel) {
    if (!this.connections.has(f)) throw new Error(`feeder ${f} moves while not in the call`);
    // The same guild and group update the existing connection and its subscription.
    await this.join(f, channel);
  }

  // Resolves when the segment has finished playing.
  async play(f, seg) {
    const player = this.players.get(f);
    if (!player) throw new Error(`feeder ${f} plays while not in the call`);
    const file = `${this.clipsDir}/feeder${f}-seg${seg}.ogg`;
    player.play(createAudioResource(createReadStream(file), { inputType: StreamType.OggOpus }));
    await entersState(player, AudioPlayerStatus.Playing, 10_000);
    await entersState(player, AudioPlayerStatus.Idle, 120_000);
  }

  leave(f) {
    this.players.get(f)?.stop(true);
    this.connections.get(f)?.destroy();
    this.connections.delete(f);
    this.players.delete(f);
  }

  async destroy() {
    for (const f of [...this.connections.keys()]) this.leave(f);
    await Promise.all(this.clients.map((c) => c.destroy()));
  }
}

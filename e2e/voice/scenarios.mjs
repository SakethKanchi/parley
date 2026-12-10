// Voice e2e scenarios as data. Each step runs `at` seconds after the scenario
// starts: feeder `f` (1-3) joins channel 1, moves to another channel, leaves,
// or plays clip segment `seg` (0-2).
// Plays don't block, so overlapping plays overlap in the call. The recorder
// auto-joins once two feeders are in the channel and auto-leaves (ending the
// meeting) when fewer than two remain.
//
// `unscored` lists feeders whose WER is reported but not gated, for speech the
// recorder can't fully hear by design (it started before the recorder joined).

const join = (at, f) => ({ at, f, do: 'join' });
const move = (at, f, channel) => ({ at, f, do: 'move', channel });
const leave = (at, f) => ({ at, f, do: 'leave' });
const play = (at, f, seg) => ({ at, f, do: 'play', seg });

export const SCENARIOS = {
  'solo-pair': {
    about: '2 feeders take turns',
    steps: [join(0, 1), join(0.5, 2), play(6, 1, 0), play(31, 2, 0), play(56, 1, 1), leave(82, 1), leave(82, 2)],
  },
  'overlap-3': {
    about: '3 feeders with overlapping speech',
    steps: [join(0, 1), join(0.5, 2), join(1, 3), play(6, 1, 0), play(13, 2, 0), play(20, 3, 0),
      play(32, 1, 1), play(40, 2, 1), leave(68, 1), leave(68, 2), leave(68, 3)],
  },
  'late-join': {
    about: 'a third feeder joins mid-meeting and speaks',
    steps: [join(0, 1), join(0.5, 2), play(6, 1, 0), play(31, 2, 0), join(45, 3), play(50, 3, 0),
      play(75, 1, 1), leave(100, 1), leave(100, 2), leave(100, 3)],
  },
  'fast-rejoin': {
    about: 'a feeder that has spoken leaves and rejoins within 3 s, then speaks again',
    steps: [join(0, 1), join(0.5, 2), join(1, 3), play(6, 2, 0), leave(31, 2), join(33, 2),
      play(37, 2, 1), play(62, 3, 0), leave(88, 1), leave(88, 2), leave(88, 3)],
  },
  'recorder-joins-last': {
    about: 'a feeder is already talking when the recorder joins',
    unscored: [1],
    steps: [join(0, 1), play(1, 1, 0), join(4, 2), play(26, 2, 0), play(51, 1, 1), leave(76, 1), leave(76, 2)],
  },
  'channel-move': {
    about: '2 feeders move from the first channel to the second and speak in both',
    needsChannel2: true,
    steps: [join(0, 1), join(0.5, 2), play(6, 1, 0), play(31, 2, 0), move(57, 1, 2), move(61, 2, 2),
      play(68, 1, 1), play(93, 2, 1), leave(120, 1), leave(120, 2)],
  },
};

// 30 minutes: feeders take turns through their segments, and every 5 minutes
// one of them leaves and rejoins within 3 s.
export function soakScenario(minutes = 30) {
  const steps = [join(0, 1), join(0.5, 2), join(1, 3)];
  const slots = Math.floor((minutes * 60 - 40) / 25);
  for (let k = 0; k < slots; k++) {
    const start = 6 + k * 25; // one ~22 s segment per 25 s slot, feeders in turn
    steps.push(play(start, (k % 3) + 1, Math.floor(k / 3) % 3));
    // Every 12th slot (5 min), the feeder that speaks two slots later rejoins.
    if (k > 0 && k % 12 === 0) steps.push(leave(start + 5, ((k + 2) % 3) + 1), join(start + 7.5, ((k + 2) % 3) + 1));
  }
  const end = 6 + slots * 25 + 5;
  steps.push(leave(end, 1), leave(end, 2), leave(end, 3));
  return { about: `${minutes}-minute soak with periodic rejoins`, steps: steps.sort((a, b) => a.at - b.at) };
}

// Expected text by channel, then feeder, in order of play.
export function expectedSpeech(scenario, references) {
  const channels = new Map();
  const out = new Map();
  for (const s of [...scenario.steps].sort((a, b) => a.at - b.at)) {
    if (s.do === 'join') channels.set(s.f, 1);
    else if (s.do === 'move') channels.set(s.f, s.channel);
    else if (s.do === 'leave') channels.delete(s.f);
    else if (s.do === 'play') {
      const channel = channels.get(s.f);
      if (channel === undefined) throw new Error(`feeder ${s.f} plays while not in the call`);
      if (!out.has(channel)) out.set(channel, new Map());
      const speakers = out.get(channel);
      const ref = references[`feeder${s.f}-seg${s.seg}.ogg`];
      speakers.set(s.f, [speakers.get(s.f), ref.text].filter(Boolean).join(' '));
    }
  }
  return out;
}

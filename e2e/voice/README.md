# Voice e2e suite

Checks the full recording path against a real Discord voice channel. Three
feeder bots join a test channel and play known speech. The Rust recorder
writes each speaker's transcript to SQLite. The runner scores word error
rate (WER) and counts words credited to the wrong speaker.

```
npm run e2e:voice                               # every scenario with the parley binary
npm run e2e:voice -- --scenario fast-rejoin     # one scenario (repeat the flag for more)
npm run e2e:voice -- --soak                     # only the 30-minute soak
npm run e2e:voice -- --soak --soak-minutes 12   # a shorter soak (2 rejoins)
npm run e2e:voice -- --runtime rust             # Rust recorder (E2E_RUST_BIN or target/release/parley)
npm run e2e:voice -- --runtime rust-capture     # recorder example plus the Rust retry pipeline
npm run e2e:voice -- --runtime rust-capture --keep-audio  # copy PCM before transcription
npm run e2e:voice -- --repeat 3                 # run the chosen scenarios 3 times
npm run e2e:voice -- --keep                     # keep the temp data dir for debugging
```

Each run reports the recorder's idle RSS before and after the scenarios.
Both measurements use `--idle-seconds` (default 20) while the recorder is
logged in and out of the call. Each scenario also reports peak RSS for the
recorder and the sidecar it started. Recorder log lines with a
`heal:` message (leave and rejoin after a silent receive failure) are counted
per scenario.

A scenario passes when each gated speaker's WER is at most 25% and at most 2% of
words land on the wrong speaker (`--max-wer`, `--max-misattribution` override
these). Reports and the recorder log go to `e2e/voice/reports/` (gitignored).
The exit code is non-zero when any scenario fails.

Build the default recorder with `cargo build --release --locked -p parley`.
For capture diagnostics, build the recorder and transcriber examples.

```sh
cargo build --release --locked -p voice-capture --example e2e_recorder
cargo build --release --locked -p parley --example e2e_transcribe
```

Capture diagnostics include PCM seconds and turn counts per speaker. With
`--keep-audio`, the runner copies each scenario's tracks to
`e2e/voice/reports/<run>-audio/<scenario>/` before transcription, with a meeting
ID subdirectory for scenarios with multiple meetings.

## One-time setup

1. Create a private test Discord server with one voice channel. A text channel
   for notes is optional.
2. In the Discord developer portal, create **4 bot applications**: 1 recorder
   and 3 feeders. Never use the production bot as the recorder: its token is in
   `.env`, and the runner refuses to start if the two match. No privileged
   intents are needed.
3. Fill in `.env.e2e` in the repo root (gitignored by `.env.*`; copy the keys
   below if the file is missing):

   ```
   E2E_GUILD_ID=<test server id>
   E2E_VOICE_CHANNEL_ID=<test voice channel id>
   E2E_VOICE_CHANNEL_2_ID=<optional second voice channel id in the same server>
   E2E_TEXT_CHANNEL_ID=<optional notes channel id>
   E2E_RECORDER_TOKEN=<recorder bot token>
   E2E_RECORDER_CLIENT_ID=<recorder application id>
   E2E_FEEDER_TOKENS=<feeder1 token>,<feeder2 token>,<feeder3 token>
   ```

4. Run `npm run e2e:voice:invite` and open each of the 4 links it prints. They
   are pinned to the test server and carry the right permissions: Parley's for
   the recorder, and View Channel, Connect, Speak, and Use Voice Activity for
   the feeders.
5. The local STT sidecar must be installed (`stt_sidecar/.venv`). The recorder
   starts its own on port 8765 and stops it at the end.

## How it stays isolated

- The recorder runs with a fresh temp `DATA_DIR` as its working directory. The
  repo `.env` (production token, API keys) is never loaded.
- Its config uses the `fake` summarizer, so no API key is needed or used.
- Feeder bots count as people only in this process, through
  `E2E_SPEAKER_BOT_IDS`. Production never sets it.

## Scenarios

Defined as data in `scenarios.mjs`: `solo-pair`, `overlap-3`, `late-join`,
`fast-rejoin` (a known songbird weak spot), `recorder-joins-last`, `channel-move`, and the
optional soak. `npm test` checks every timeline against the clip lengths.

`channel-move` runs by default when `E2E_VOICE_CHANNEL_2_ID` is set and is
skipped otherwise. Two feeders speak in each channel and move directly between
them. The runner scores both meetings separately and checks that the first
ended before the feeders leave the second channel.

Clips are LibriSpeech (CC BY 4.0); see `clips/ATTRIBUTION.md`.

## Rust recorder contract

To run under this suite, the Rust bot must read the same env vars, write the
same `meetings` and `utterances` tables under `DATA_DIR`, and print
`Logged in as` once the gateway is ready.

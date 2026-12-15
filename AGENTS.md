# AGENTS.md

Guidance for coding agents working in this repository. `CLAUDE.md` only points here.

## Layout

| Path | What lives there |
|---|---|
| `crates/` | The Rust runtime: one crate per concern, wired by `crates/parley` (see Architecture) |
| `web/` | React dashboard; `web/dist` is served by `web-api` |
| `stt_sidecar/` | Python faster-whisper STT service, its Dockerfile and hash-locked requirements |
| `test/` | Tooling and voice harness tests, plus the shared PCM fixture |
| `e2e/` | Voice end-to-end suite (`e2e/voice/README.md`) and the Node ↔ Rust rollback drill |
| `scripts/` | Updater, rollback drill, demo database seeder |
| `assets/` | README art and screenshots |
| `PRODUCT.md` | Product users, purpose and design register |

## Commands

- `cargo test --workspace --locked` runs the Rust tests. Parity tests read frozen fixtures under each crate.
- `cargo clippy --workspace --all-targets --locked -- -D warnings` and `cargo fmt --all -- --check` run the Rust CI checks. Run that clippy command before handing back any Rust change: it compiles every crate, and a change in a lower crate can break `discord-bot`'s `Send` bounds while that crate's own tests still pass.
- `cargo build --release --locked -p parley` builds the runtime with Rust 1.89 or newer. Set `CARGO_BUILD_JOBS=2` on low-memory hosts.
- `scripts/dashboard-assets.sh` downloads the latest Tailwind CLI, htmx 4 and Inter, then rebuilds `crates/web-api/assets/app.css` for the server-rendered dashboard. `css` rebuilds only the CSS, and `watch` rebuilds it when a template changes. Run `css` after changing classes in `crates/web-api/templates/`: CI fails on a stale `app.css`. `PARLEY_DASHBOARD=next` serves that dashboard at `/` instead of `web/dist`.
- `npm run web:build` builds the dashboard. Node 24 runs the build and `npm test` runs the tooling and voice harness tests.
- `target/release/parley` runs the bot and dashboard from the repo root. The Linux release archive provides `./parley` and `web/dist` for prebuilt installs.
- `npm run sidecar` — start the Python faster-whisper STT sidecar (stt_sidecar/server.py).
- Sidecar tests: `cd stt_sidecar && .venv/bin/python -m pytest test_server.py -q` (a local venv exists). Deps: edit `stt_sidecar/requirements.in` / `requirements-gpu.in` (CUDA libs, GPU only) / `requirements-dev.in`, then regenerate the hash-locked `.txt` files with the `uv pip compile` command in each file's header; never hand-edit the `.txt` locks.
- Run a single Node test file: `node --test test/<name>.test.js`.

## Architecture (big picture)

`crates/parley` wires one Rust process for the bot, dashboard API, processing, and SQLite. Local transcription uses a Python FastAPI sidecar running faster-whisper. Compose runs it as a separate service. On a host with a sidecar virtual environment, Parley starts it on demand and stops it after `STT_IDLE_UNLOAD_SECONDS` idle by default.

Per-user Discord audio streams give free speaker attribution (no ML diarization): each speaker's track is transcribed separately and tagged with their display name, then merged by timestamp.

`voice-capture` records each speaker's PCM. At meeting end, `pipeline` uses `stt-client` to transcribe each track through the sidecar or an OpenAI-compatible API. It saves utterances in SQLite, uses `summarizers` to generate notes, and hands them to `delivery` for Discord.

`discord-bot` manages the gateway, slash commands, and meetings. Active meetings are keyed by guild and channel. Songbird allows one recording per guild. Auto-join requires more than one human. Auto-leave triggers when at most one remains.

`summarizers` supports Gemini (default), Ollama, OpenAI, OpenCode, and OpenRouter with a common notes shape. Choose the provider per guild with `/setup`. The `setup` crate shares validation between Discord and the dashboard.

`store` manages SQLite, FTS5 search, and guild configuration. `web-api` serves the API and React build from `web/dist`.

## Updating and rollback

Use one Discord token per install. Stop the Node bot before starting Rust on the same token. `scripts/update.sh` fast-forwards tracking checkouts and rebuilds Compose or, when Cargo is available, the host binary and dashboard. Run it with `--rebuild` once if the update skipped `v2.1.0`. For prebuilt installs, extract the matching Linux release asset over the updated checkout.

The rollback target is `v2.1.0`. Its Git tree supplies the historical Node runtime. Keep the current data volume or directory. Compose replaces the Rust service when you rebuild the Node tag. On a host, stop Rust before rebuilding and starting Node. The README has both command sequences.

## Key conventions / gotchas

- `crates/parley/src/environment.rs` resolves `DATA_DIR` from the environment, then `/data` if it exists, then the working directory. SQLite, audio, and `bot.lock` live under it.
- Secrets (DISCORD_TOKEN, GEMINI_API_KEY, OPENAI_API_KEY, OPENCODE_API_KEY, OPENROUTER_API_KEY, OLLAMA_URL) live in .env ONLY — /setup never accepts API keys (Discord retains message content). /setup picks provider/model/behavior and validates the needed key exists in env.
- Summarizer adapters return StructuredNotes { tldr, topics[], decisions[], openQuestions[], actionItems[{assignee,task}] }; action items are rendered grouped per person.
- Bot uses minimal gateway intents [Guilds, GuildVoiceStates] — do NOT add MessageContent (privileged; would fail login).
- PCM filenames are `audio/<meetingId>/<userId>_<startMs>.pcm` (avoids the v1 underscore-in-name parsing bug).

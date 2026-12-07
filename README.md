<p align="center">
  <img src="./assets/banner.png" width="820" alt="Parley: self-hosted Discord meeting notes" />
</p>

<p align="center">
  <b>Parley</b> records Discord voice meetings, transcribes each speaker on your own machine,
  and posts structured AI notes to a thread.
</p>

<p align="center">
  <img src="https://img.shields.io/badge/node-%3E%3D22.5-339933?logo=node.js&logoColor=white" alt="Node >= 22.5" />
  <img src="https://img.shields.io/badge/python-3.11%2B-3776AB?logo=python&logoColor=white" alt="Python 3.11+" />
  <img src="https://img.shields.io/badge/license-ISC-5865F2" alt="License: ISC" />
</p>

<p align="center">
  <a href="https://sakethkanchi.github.io/parley-landing/"><b>Website</b></a> ·
  <a href="https://streamable.com/joqv9e"><b>20s demo</b></a> ·
  <a href="#quick-start-docker"><b>Quick start</b></a> ·
  <a href="#commands"><b>Commands</b></a>
</p>

<p align="center">
  <img src="./assets/screenshots/dashboard-dark.webp" width="820" alt="Parley dashboard with meeting counts, activity chart, top speakers, and recent meetings" />
</p>

## Features

- **Exact speaker attribution.** Discord sends one audio stream per user, so every line is tagged with the right person. No diarization guesswork.
- **Structured notes.** TL;DR, topics, decisions, open questions, and action items per person, plus talk-time stats.
- **Local or cloud transcription.** A faster-whisper sidecar runs offline and uses your NVIDIA GPU when present. Or use an OpenAI-compatible transcription API.
- **Any summarizer.** Gemini (default), OpenAI-compatible APIs, OpenCode Zen, OpenRouter, or fully offline Ollama, with an optional fallback provider.
- **Web dashboard.** Browse meetings, edit action items, search transcripts, see analytics, and configure everything in the browser.
- **Hands-off.** Joins when 2+ people talk, leaves when the room empties, records several channels at once, and retries failed meetings with one click.

## Quick start (Docker)

You need Docker with Compose v2.20.2 or newer (or Podman with Compose) and a Discord bot token.

```bash
git clone https://github.com/SakethKanchi/parley.git
cd parley
cp .env.example .env
docker compose up -d --build
```

Open <http://127.0.0.1:3000>, sign in as `admin` / `admin`, and set a new password. The first-run wizard then asks for your bot token and Application ID, connects, and registers the slash commands. Add a summarizer key under **Settings**, or pick Ollama to stay offline.

Meetings and settings live in the `parley-data` volume. See [Updating](#updating) to get new versions.

**Cloud transcription only?** Skip the local speech-to-text container and its memory. Create `docker-compose.override.yml` with:

```yaml
services:
  sidecar:
    profiles: [local-stt]
```

If the sidecar is already running, remove it with `docker compose rm --stop --force sidecar`. Then pick a cloud `stt_provider` in **Settings** or `/setup`.

**Invite the bot** from the Developer Portal: **OAuth2 → URL Generator**, scopes `bot` and `applications.commands`, permissions Connect, Speak, Use Voice Activity, Send Messages, Create Public Threads, and Embed Links. No privileged intents are needed.

## Run without Docker

Requires Node 22.5+ and Python 3.11+.

```bash
npm install
npm run web:build                        # build the dashboard once

cd stt_sidecar
python -m venv .venv
.venv/bin/pip install --require-hashes -r requirements.txt
# NVIDIA GPU: add  -r requirements-gpu.txt  to the line above
cd ..

cp .env.example .env                     # or fill it in later from the dashboard
npm start                                # bot + dashboard on :3000
```

The bot starts the speech-to-text sidecar when a meeting needs transcribing and stops it after 10 idle minutes, so an idle bot uses about 100 MB. Keep `npm start` running with a process manager (systemd, pm2) in production. Set `WEB_UI=0` to run without the dashboard.

## Updating

```bash
scripts/update.sh        # or: npm run update
```

It pulls the latest version, then rebuilds the Docker containers (stopped ones are rebuilt but not started), or reinstalls dependencies and the dashboard when you run without Docker. Restart Parley afterwards when running without Docker. Your meetings, audio, and `.env` are never touched, because git ignores them. The script stops without changing anything if you edited tracked files or made local commits. It also prints the previous version's commit, so you can go back with `git reset --hard <commit>` and a rebuild if a release breaks. Running the script again moves you forward to the latest version.

## Commands

| Command | What it does |
|---|---|
| `/join` | Join your voice channel and start recording |
| `/leave` | Stop recording and leave |
| `/status` | Show bot status and the current recording |
| `/summary [meeting]` | Show notes for a meeting (default: most recent) |
| `/post [meeting]` | Post a meeting's notes publicly in this channel |
| `/history` | List recent meetings |
| `/search <keyword>` | Search past meetings |
| `/raw [meeting]` | Dump raw meeting data |
| `/setup` | Configure the bot for this server (admin only) |

`/setup` options: `provider`, `model`, `fallback_provider`, `fallback_model`, `stt_provider`, `stt_model`, `whisper_model`, `language`, `summary_language`, `notes_channel`, `thread`, `autojoin`. Model fields autocomplete from each provider's live catalog. The dashboard's Settings page covers the same options.

For meetings that mix languages, set `language` to the main spoken language instead of `auto`. Auto-detect can switch languages mid-meeting and garble the transcript.

## Configuration

Secrets go in `.env` only (or the dashboard, which writes to `.env`). `/setup` never accepts API keys, because Discord keeps message content.

| Variable | Purpose |
|---|---|
| `DISCORD_TOKEN`, `DISCORD_CLIENT_ID` | Bot credentials |
| `GEMINI_API_KEY`, `OPENAI_API_KEY`, `OPENCODE_API_KEY`, `OPENROUTER_API_KEY` | Summarizer keys; set the ones you use |
| `OPENAI_BASE_URL`, `OPENCODE_BASE_URL`, `OPENROUTER_BASE_URL` | Override API endpoints |
| `OLLAMA_URL` | Local Ollama server (no key) |
| `STT_URL` | Sidecar address (default `http://127.0.0.1:8000`) |
| `STT_DEVICE`, `STT_COMPUTE`, `STT_BATCH_SIZE` | Sidecar device, precision, and batch size (auto by default) |
| `STT_IDLE_UNLOAD_SECONDS` | Free the whisper model after this many idle seconds; without Docker the bot stops the whole sidecar (default 600, `0` keeps it running) |
| `DATA_DIR` | Where the SQLite db and audio live (default `/data` if present, else the working directory) |
| `WEB_UI`, `WEB_UI_PORT`, `WEB_UI_HOST` | Dashboard on/off, port, and bind address |

**Whisper model size:** `tiny` and `base` run anywhere, `small` suits a 4-core CPU, and `medium` or `large-v3` want a GPU. Docker runs on CPU unless you set the sidecar's `GPU` build arg to `"true"` and enable the `deploy` block in `docker-compose.yml` (needs the NVIDIA Container Toolkit).

## Privacy and security

- The bot shows `[REC]` in its nickname while recording. You are responsible for getting consent from everyone recorded; the law varies by place.
- With the local sidecar, audio never leaves your machine. Only transcript text goes to your summarizer, and with Ollama nothing leaves at all. A cloud transcription provider receives the audio.
- The dashboard binds to `127.0.0.1` and requires a login. Admin-only actions cover keys, credentials, and deleting meetings. Keys and the bot token are never sent to the browser. To reach it remotely, use an SSH tunnel or a reverse proxy with TLS; never expose port 3000 directly.

## Development

```bash
npm test                                                        # Node tests
cd stt_sidecar && .venv/bin/pip install --require-hashes -r requirements.txt -r requirements-dev.txt
.venv/bin/python -m pytest test_server.py -q                    # sidecar tests
npm run web & npm run web:dev                                   # API on :3000, Vite with hot reload on :5173
node scripts/seed-demo-db.mjs && node scripts/web-demo.mjs      # dashboard on fictional demo data
```

The sidecar's `requirements.txt` files are hash-locked. Edit `requirements.in`, `requirements-gpu.in`, or `requirements-dev.in`, then rerun the `uv pip compile` command in the lockfile's header.

`src/` holds the bot: `voice/` captures audio, `pipeline/` transcribes and summarizes, `adapters/` wraps the STT and summarizer providers, `store/` is SQLite with FTS5, `delivery/` posts to Discord, and `web/` is the dashboard API. `web/` is the React dashboard and `stt_sidecar/` the Python transcription service.

Contributions are welcome. Open an issue for bugs, and keep `npm test` and the sidecar tests green in pull requests.

## License

[ISC](./LICENSE) © Saketh Kanchi

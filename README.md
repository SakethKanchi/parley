<p align="center">
  <img src="./assets/banner.png" width="820" alt="Parley: self-hosted Discord meeting notes" />
</p>

<p align="center">
  <b>Parley</b> records Discord voice meetings, transcribes each speaker on your own machine,
  and posts structured AI notes to a thread. It runs as one small Rust binary.
</p>

<p align="center">
  <img src="https://img.shields.io/badge/rust-1.89%2B-000000?logo=rust&logoColor=white" alt="Rust 1.89+" />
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
  <img src="./assets/screenshots/dashboard-dark.webp" width="820" alt="Parley dashboard showing a meeting's notes: summary, topics with timestamp links, decisions, action items, and talk time per speaker" />
</p>

## Parley 3.0: rewritten in Rust

Parley 2.x was a Node bot with a React dashboard. Parley 3.0 is a Rust binary that serves its own dashboard as server-rendered pages. It reads the same database, so upgrading keeps every meeting and setting.

| | 2.x (Node) | 3.0 (Rust) | Change |
|---|---:|---:|---:|
| Docker image | 314 MB | 129 MB | 2.4× smaller |
| Runtime to ship | Node 24 (127 MB) + app (36 MB) | one binary (41 MB) | 4× smaller |
| Memory at idle | 94 MB | 17 MB | 5.5× less |
| Memory after 4,000 dashboard requests | 164 MB | 63 MB | 2.6× less |
| Start to first API response | 421 ms | 199 ms | 2.1× faster |
| Meetings page shows content, first visit | 184 ms | 18 ms | 10× faster |
| Same, on a throttled phone profile | 2.9 s | 1.0 s | 2.9× faster |
| Downloaded on the first visit | 407 KB | 261 KB | 36% less |
| JavaScript sent to the browser | 297 KB | 44 KB | 85% less |

Connected to Discord, idle memory went from 116 MB to 31 MB. Over a 30-minute recording with repeated rejoins, the Rust bot peaked at 43 MB.

<details>
<summary>How these numbers were measured</summary>

- Measured on one laptop (Intel i7-13700HX, 16 GB RAM, Linux): the image, memory and startup rows on 2026-12-15 with Podman, the page rows on 2026-12-24 without containers.
- Images: 2.x is the last Node commit on `master` (`ba13db8`) on `node:24-bookworm-slim`; 3.0 is `0ab0aa8` on `debian:bookworm-slim`. Each was built from its own Dockerfile.
- Each container started with the same seeded demo database and no Discord connection. Memory is the resident set size (RSS) of the main process: idle after 30 seconds (median of 3 runs), and after 4,000 requests to the meetings API from 32 concurrent clients.
- Startup is the median of 7 runs, from `podman run` to the first `/api/auth/me` response, so it includes container start.
- Page rows compare `ba13db8` with `a61a00e`, each on its own demo server with the same database. Page timing is the median of 5 cold-cache loads in headless Chromium, until the first meeting's text is in the page. The phone profile adds 150 ms latency, 1.6 Mbps download and a 4× CPU slowdown.
- The Discord-connected and recording figures come from the voice end-to-end suite (`npm run e2e:voice -- --runtime rust`) on the release binary.
- API responses take under 1 ms at the median on both runtimes, so the gain there is memory, not response time. 3.0 serves its own Barlow fonts, which are part of the 261 KB; 2.x loads its fonts from Google. The browser caches them after the first visit.

</details>

Local transcription also got faster in 3.0. The faster-whisper sidecar reads Parley's WAV files directly, skips word alignment, and detects each speaker's language once instead of on every clip. On short meeting clips with the `small` model, that cut the time per clip from 2.0 s to 0.85 s on CPU and from 168 ms to 120 ms on GPU, with the same transcript text.

## Features

- **Exact speaker attribution.** Discord sends one audio stream per user, so every line is tagged with the right person. No diarization guesswork.
- **Structured notes.** TL;DR, topics, decisions, open questions, and action items per person, plus talk-time stats.
- **Local or cloud transcription.** A local sidecar runs offline with faster-whisper, Moonshine, or NVIDIA Parakeet, and Whisper uses your NVIDIA GPU when present. Or use an OpenAI-compatible transcription API.
- **Any summarizer.** Gemini (default), OpenAI-compatible APIs, OpenCode Zen, OpenRouter, or fully offline Ollama, with an optional fallback provider.
- **Web dashboard.** Browse meetings and transcripts, ask questions about a meeting, edit action items, search, see analytics, and configure everything in the browser. Pages work on a phone and without JavaScript.
- **Hands-off.** Joins when 2+ people talk, leaves when the room empties, records several channels at once, and retries failed meetings with one click.

<table>
  <tr>
    <td><img src="./assets/screenshots/meetings.webp" alt="Meetings list grouped by day with channel filters, attendees, action item counts and durations" /></td>
    <td><img src="./assets/screenshots/search.webp" alt="Transcript search with highlighted matches grouped by meeting" /></td>
  </tr>
  <tr>
    <td><img src="./assets/screenshots/action-items.webp" alt="Action items filtered by person, with links to the meeting each one came from" /></td>
    <td><img src="./assets/screenshots/analytics.webp" alt="Analytics with meeting counts, meetings per day and talk time by person" /></td>
  </tr>
</table>

## Desktop app (Linux, Windows and macOS)

The desktop app runs the whole install in one program: the bot, recording, built-in Whisper transcription, notes, and the screens to read them. There is no server, login, or Python to set up. Download it from the [GitHub releases](https://github.com/SakethKanchi/parley/releases) page.

### Linux

- **AppImage:** `parley-desktop-x86_64.AppImage`. Make it executable and open it.
- **Tarball:** `parley-desktop-x86_64-unknown-linux-gnu.tar.gz`. Extract it and run `./parley-desktop`.

```bash
chmod +x parley-desktop-x86_64.AppImage && ./parley-desktop-x86_64.AppImage
# or
tar -xzf parley-desktop-x86_64-unknown-linux-gnu.tar.gz && ./parley-desktop
```

The first launch adds Parley to your app menu and walks you through connecting your Discord bot. Keep the file where it is afterwards: the menu entry points at it. Closing the window keeps Parley running in the tray, and **Settings → App** turns on start at login.

It needs glibc 2.35 or newer (Debian bookworm, Ubuntu 22.04, Fedora 36, or later), GPU drivers with Vulkan, and the X11 or Wayland libraries every desktop has (`libxkbcommon`, `libxkbcommon-x11`, `libxcb`, `libwayland-client`, `libwayland-egl`, `libvulkan`, `libEGL`).

If the AppImage says it cannot mount, your system has no working FUSE. Run it as `./parley-desktop-x86_64.AppImage --appimage-extract-and-run`, or use the tarball.

### Windows

Download `parley-desktop-x86_64-pc-windows-msvc.exe` (Windows 10 or 11, 64-bit) and open it. Nothing is installed.

The exe is not signed yet, so the first time Windows SmartScreen says it protected your PC. Click **More info**, then **Run anyway**.

The first launch walks you through connecting your Discord bot. Closing the window keeps Parley running in the notification area: click its icon to open it again, or right-click it and choose **Quit Parley**. **Settings → App** turns on start at login. Parley keeps its data, including downloaded Whisper models, in `%LOCALAPPDATA%\parley`, and your bot token and API keys in Windows Credential Manager. To add Parley to the Start menu, right-click the exe and choose **Pin to Start**.

### macOS

Download `Parley-aarch64-apple-darwin.dmg` (Apple Silicon, macOS 11 or newer), open it, and drag **Parley** to **Applications**.

The app is not signed yet, so macOS blocks the first launch. Open Parley once, then go to **System Settings → Privacy & Security** and click **Open Anyway** next to the Parley message. After each update macOS asks once whether Parley may use the token saved in your Keychain; click **Always Allow**.

The first launch walks you through connecting your Discord bot. Closing the window keeps Parley running in the menu bar: click its icon for **Open Parley** or **Quit Parley**, or press ⌘Q. **Settings → App** turns on start at login. Parley keeps its data, including downloaded Whisper models, in `~/Library/Application Support/parley`, and your bot token and API keys in the Keychain. Transcription uses the Mac's GPU.

The builds are not signed yet. `SHA256SUMS` on the release page lists each file's checksum.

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

Use one Discord bot token per install. Stop the old bot before starting Parley with the same token. Two bots on one token answer every command twice and can disrupt recordings.

**Cloud transcription only?** Skip the local speech-to-text container and its memory. Create `docker-compose.override.yml` with:

```yaml
services:
  sidecar:
    profiles: [local-stt]
```

If the sidecar is already running, remove it with `docker compose rm --stop --force sidecar`. Then pick a cloud `stt_provider` in **Settings** or `/setup`.

**Invite the bot** from the Developer Portal: **OAuth2 → URL Generator**, scopes `bot` and `applications.commands`, permissions Connect, Speak, Use Voice Activity, Send Messages, Create Public Threads, and Embed Links. No privileged intents are needed.

## Run without Docker

The prebuilt release is one binary for x86-64 Linux, with the dashboard built in. On Debian bookworm, install `ca-certificates` and `libopus0`. Clone the matching release tag and download `parley-x86_64-unknown-linux-gnu.tar.gz` from its release page. [GitHub releases](https://github.com/SakethKanchi/parley/releases)

```bash
git clone --branch v3.0.0 https://github.com/SakethKanchi/parley.git
cd parley
tar -xzf /path/to/parley-x86_64-unknown-linux-gnu.tar.gz
cp .env.example .env
```

For local transcription, install Python 3.11+ and set up the faster-whisper sidecar from the repository root.

```bash
cd stt_sidecar
python3 -m venv .venv
.venv/bin/pip install --require-hashes -r requirements.txt
# NVIDIA GPU: add  -r requirements-gpu.txt  to the line above
cd ..
```

Run `./parley` from the repository root so it can find the sidecar. Set the same working directory in your process manager. Set `WEB_UI=0` for headless operation. Parley starts the managed sidecar when it needs to transcribe and stops it after 10 idle minutes by default.

To build from source, use Rust 1.89 or newer, a C toolchain, `pkg-config`, and Opus development headers (`libopus-dev` on Debian). On low-memory hosts, set `CARGO_BUILD_JOBS=2`.

```bash
cargo build --release --locked -p parley
target/release/parley
```

## Updating

For Docker or source installs on a branch tracking `origin/master`, run the updater.

```bash
scripts/update.sh
```

The dashboard checks GitHub for a new release once a day and shows "Update available" in the sidebar to admins. Change the schedule or turn it off in Settings → Updates.

The updater fast-forwards a clean checkout. It recreates running containers and rebuilds stopped images. On the host it builds Parley when Cargo is installed, then refreshes the sidecar virtual environment if present. Stop the old process before starting `target/release/parley`.

For a prebuilt install, stop Parley, fetch tags with `git fetch --tags`, and switch to the new release tag with `git switch --detach <release-tag>`. Extract that release's archive over the checkout, refresh the sidecar virtual environment if you use local transcription, and start `./parley` again. Keep the same data directory and `.env`.

### Upgrading from 2.x (Node)

Parley 3.0 reads the same SQLite database, audio, and `.env` as 2.x, so your meetings and settings carry over. Back up the `parley-data` volume or your `DATA_DIR` first.

For Docker, run these from the same directory as before. Compose then reuses the same project and data volume.

```bash
git pull
docker compose up -d --build --remove-orphans
```

For a host install, `npm start` no longer exists after `git pull`. Stop the Node bot, then build from source or extract the prebuilt release as described in [Run without Docker](#run-without-docker). Start `./parley` or `target/release/parley` from the repository root with the same `DATA_DIR` and `.env`. Only one bot may use a Discord token at a time.

### Rollback

`v2.1.0` is the last Node release. Keep the same `DATA_DIR` or `parley-data` volume for SQLite, settings, and audio. Save any tracked edits before the commands below because `git reset --hard` discards them.

**Back up the audio first.** When `v2.1.0` starts, it deletes the audio of every finished meeting, including meetings that were only partly transcribed and still need a retry. Saving server settings in `v2.1.0` also clears the channels you set auto-join to skip.

For Docker, copy the audio inside the data volume:

```bash
docker compose stop bot
docker compose run --rm --no-deps bot sh -c 'test ! -e /data/audio-v3 && cp -a /data/audio /data/audio-v3' && echo "Backup done"
```

Continue only when you see `Backup done`, or when there is no `audio` folder yet. Compose then stops and replaces the Rust bot in the same service.

```bash
git reset --hard v2.1.0
docker compose up -d --build --remove-orphans
```

For a host install, stop the Rust process and install Node 24. Go to the data directory, the one that holds `audio/`: your `DATA_DIR`, or `/data` if that folder exists, or else the repository root.

```bash
test ! -e audio-v3 && cp -a audio audio-v3 && echo "Backup done"
```

Continue only when you see `Backup done`, or when there is no `audio` folder yet. Then start Node from the repository root.

```bash
git reset --hard v2.1.0
npm ci
npm run web:build
npm start
```

`v2.1.0` has no updater. To return to Rust, stop the Node bot and run `git switch master && git pull`. Put the saved audio back before you start Rust, which then deletes what it no longer needs.

```bash
# Docker
docker compose stop bot
docker compose build
docker compose run --rm --no-deps bot sh -c 'mkdir -p /data/audio && cp -a /data/audio-v3/. /data/audio/ && rm -r /data/audio-v3'

# Host, in the data directory
mkdir -p audio && cp -a audio-v3/. audio/ && rm -r audio-v3
```

Then follow [Upgrading from 2.x](#upgrading-from-2x-node).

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

`/setup` options: `provider`, `model`, `fallback_provider`, `fallback_model`, `stt_provider`, `stt_model`, `whisper_model`, `language`, `summary_language`, `notes_channel`, `thread`, `autojoin`. Model fields autocomplete from each provider's live catalog. The dashboard's Settings page covers the same options, and its Recording section also lets you pick voice channels that auto-join skips.

For meetings that mix languages, set `language` to the main spoken language instead of `auto`. Auto-detect can switch languages mid-meeting and garble the transcript.

### Custom commands

Admins add their own slash commands in Settings → Commands, per server. Describe the command in a sentence, for example "/blockers lists everyone's blockers from the last standup, only visible to me". The server's notes provider builds it, you review the preview, and **Add to Discord** makes it live.

Under **Advanced**, you can write a command by hand or let your own agent answer it:

- **AI prompt:** the server's notes provider follows a saved prompt. Commands built from a description are this kind.
- **Webhook:** Parley sends a signed request to your URL, so your own agent or API writes the answer.

A command can read nothing, one meeting's notes and transcript (the `meeting` option, else the most recent), or the server's open action items. It can take one optional text input, be limited to members with Manage Server, and reply privately. Replies never ping anyone. Parley never runs code from a command.

A webhook URL must use `https://`, or `http://` for the same machine. Set a signing secret of at least 16 characters in Settings → Commands first; it is saved as `COMMAND_WEBHOOK_SECRET` in `.env`. Parley sends `POST` with a JSON body:

```json
{
  "version": 1,
  "command": "standup-digest",
  "input": "text or null",
  "guild": { "id": "123", "name": "Pixelforge" },
  "channelId": "456",
  "user": { "id": "789", "name": "Dana" },
  "context": "none | meeting | action_items",
  "meeting": { "id": 42, "title": "Standup", "channel": "standup", "startedAt": "…", "durationMs": 660000, "notes": {}, "transcript": [{ "speaker": "Dana", "startMs": 1000, "text": "…" }] },
  "actionItems": [{ "id": 7, "task": "Ship the patch", "assignee": "Dana", "meetingId": 42 }]
}
```

`meeting` and `actionItems` are `null` unless the command reads them. Two headers prove the request came from Parley: `x-parley-timestamp` (Unix seconds) and `x-parley-signature`, which is `sha256=` plus the hex HMAC-SHA256 of `<timestamp>.<raw body>` keyed with the secret. Reject requests with a wrong signature or an old timestamp.

```python
import hashlib, hmac, time

def from_parley(secret: bytes, timestamp: str, signature: str, body: bytes) -> bool:
    expected = "sha256=" + hmac.new(secret, timestamp.encode() + b"." + body, hashlib.sha256).hexdigest()
    return abs(time.time() - int(timestamp)) < 300 and hmac.compare_digest(expected, signature)
```

Answer within 30 seconds with `{"content": "your reply"}` or plain text, using a 2xx status. Parley does not follow redirects and reads at most 64 KiB.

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
| `STT_IDLE_UNLOAD_SECONDS` | Free the loaded speech model after this many idle seconds; without Docker the bot stops the whole sidecar (default 600, `0` keeps it running) |
| `DATA_DIR` | Where the SQLite db and audio live (default `/data` if present, else the working directory) |
| `WEB_UI`, `WEB_UI_PORT`, `WEB_UI_HOST` | Dashboard on/off, port, and bind address |
| `COMMAND_WEBHOOK_SECRET` | Signs requests to webhook custom commands (Settings → Commands sets it) |
| `UPDATE_CHECK` | How often the dashboard checks GitHub for a new release: `daily` (default), `weekly`, `monthly`, or `off`. Settings → Updates changes it |

**Local speech models:** **Settings → Transcription** lists every local model with its languages and size. Admins can download, remove, and switch models there; a model that is not downloaded yet still downloads on first use. The sidecar supports three engines:

- **faster-whisper:** many languages. `tiny` and `base` run anywhere, `small` suits a 4-core CPU, and `medium` or `large-v3` want a GPU. `distil-large-v3.5` is English only.
- **Moonshine:** small, fast CPU models for one language each (English, German, Spanish, Japanese, Mandarin, Arabic, Vietnamese, or Tagalog).
- **NVIDIA Parakeet TDT 0.6B v3:** accurate on CPU for 25 European languages.

Settings warns when the chosen model does not cover the spoken language. `STT_DEVICE`, `STT_COMPUTE`, and `STT_BATCH_SIZE` apply to Whisper. Docker runs on CPU unless you set the sidecar's `GPU` build arg to `"true"` and enable the `deploy` block in `docker-compose.yml` (needs the NVIDIA Container Toolkit).

**Ollama models:** with Ollama as the notes provider, **Settings → Notes → Pull a model** downloads a model by name, such as `llama3.1`, to the server at `OLLAMA_URL`.

## Privacy and security

- The bot shows `[REC]` in its nickname while recording. You are responsible for getting consent from everyone recorded; the law varies by place.
- With the local sidecar, audio never leaves your machine. Only transcript text goes to your summarizer, and with Ollama nothing leaves at all. A cloud transcription provider receives the audio.
- Custom commands send the data they read to your notes provider (AI prompt) or to your webhook URL. Choose what each command reads in Settings → Commands.
- The dashboard asks GitHub's API for Parley's latest release on the `UPDATE_CHECK` schedule. The request carries nothing about your server; set `UPDATE_CHECK=off` to stop it.
- The dashboard binds to `127.0.0.1` and requires a login. Admin-only actions cover keys, credentials, stopping recordings, and retrying, merging, or deleting meetings. Keys and the bot token are never sent to the browser. To reach it remotely, use an SSH tunnel or a reverse proxy with TLS; never expose port 3000 directly.

## Development

```bash
npm ci                                    # tooling and voice harness dependencies
cargo test --workspace --locked
npm test                                  # tooling and voice harness tests
(cd stt_sidecar && .venv/bin/pip install --require-hashes -r requirements.txt -r requirements-dev.txt && .venv/bin/python -m pytest test_server.py -q)
```

The sidecar's `requirements.txt` files are hash-locked. Edit `requirements.in`, `requirements-gpu.in`, or `requirements-dev.in`, then rerun the `uv pip compile` command in the lockfile's header.

`crates/parley` assembles the runtime. `discord-bot` and `voice-capture` handle Discord and recording. `pipeline`, `stt-client`, and `summarizers` process audio and generate notes. `store` manages SQLite and FTS5, `delivery` posts notes, and `web-api` serves the JSON API and the dashboard pages (Askama templates, htmx and Tailwind, embedded in the binary). `stt_sidecar/` holds the Python service, and Rust parity tests use frozen fixtures under each crate.

For a local dashboard demo, build Parley, then seed the sample meetings the screenshots use. Run the binary from `demo/` so it loads the demo settings. Without Discord credentials the dashboard opens first-run setup; enter placeholder credentials there to reach the sample meetings.

```sh
node scripts/seed-demo-db.mjs
(cd demo && DATA_DIR="$PWD" WEB_UI_PORT=3100 ../target/release/parley)
```

Contributions are welcome. Open an issue for bugs, and keep the Rust, Node, and sidecar checks green in pull requests.

## License

[ISC](./LICENSE) © Saketh Kanchi

# Checkpoint — 2026-12-07

## Now
Shipped as one PR: real meeting titles, assignees linked to Discord user ids, editable action items (edit, reassign, delete with undo, merge duplicates), and transcript line links (`/meetings/:id#line-<utteranceId>`) that search results open. Next action: the optional review items under Open.

## Changed
- `src/adapters/summarizer/notes.js` — notes gain a `title`; the default prompt asks for a 3–8 word subject title.
- `src/delivery/discord-notes.js`, `src/delivery/post.js` — Discord post heading and thread name use the title (`threadName`, capped at 100 chars).
- `src/store/people.js` (new) — splits assignee strings and matches names to meeting attendees (exact, first-name, or over-long name; ambiguous stays unlinked).
- `src/store/db.js` — `todo_assignees` table; `todos.source_task/touched/deleted_at`; boot migration links existing assignees; `replaceAutoTodos`, `seedMissingTodos`, `updateTodo`, `deleteTodo` (soft), `restoreTodo`, `mergeTodos`, `listPeople`; titles in rich list, search, and todo rows; leaderboard groups by user id; counts skip deleted todos.
- `src/pipeline/orchestrator.js`, `src/pipeline/retry.js`, `src/web/api.js` — re-summarize paths use `replaceAutoTodos`; new routes `GET /guilds/:g/people`, `PATCH|DELETE /todos/:id`, `POST /todos/:id/restore`, `POST /todos/merge`.
- `web/src/pages/ActionItems.jsx` — rewritten: per-user filter chips, inline edit, reassign popover, delete + undo, merge mode.
- `web/src/pages/Reading.jsx` — title header, action items rendered from todo rows by id, `#line-` and `#action-items` deep links.
- `web/src/pages/Search.jsx` — results show meeting title/date/timestamp and open the exact line.
- `web/src/components/MeetingCard.jsx`, `web/src/lib/format.js` (`meetingTitle`), `web/src/components/ui.jsx` (Pencil, Link icons), `web/src/pages/Analytics.jsx` (user-id keys).
- Tests: `test/people.test.js`, `test/todos-editable.test.js` (new); updated api, db, db-aggregates, delete-merge, discord-notes, summarizer tests.

## Verified
- `npm test` → 365/365 pass.
- Review fixes: the migration links unlinked todos every boot inside one transaction (no "table existed" flag); the new interrupted-upgrade test fails on the pre-fix code. 15 single-line mutations of the todo/people logic each turn a test red. The Reassign button now toggles its popover closed (checked in the demo UI, along with outside click and Escape).
- `npm --prefix web run build` → builds.
- Real UI on a seeded demo db (`scripts/seed-demo-db.mjs` into scratch, `scripts/web-demo.mjs`): titles on cards; search result opened `/meetings/2#line-8` with that line highlighted and in view; action item edit, reassign, delete + undo, and merge all worked with no error alert.
- Not verified: the boot migration against a real production `meetings.db` (only against synthetic old-schema dbs in `todos-editable.test.js`); light theme; a real Discord post with a title.

## Locked
- Existing meetings are not backfilled with titles: real meeting data is personal and stays out of scripts and git. Untitled meetings show their date.
- Assignees resolve by matching names to meeting attendees on save; unmatched names stay as unlinked text a person can reassign.
- A re-summarize (pipeline, retry, merge) replaces only untouched auto items; checked, edited, reassigned, deleted, or merged items are kept, and new items matching a kept item's current or original text are skipped.
- Todo delete is soft, so backfill and re-summarize never resurrect a deleted item.
- Transcript links only; no audio playback in this pass.
- Primary summarizer `opencode:glm-5.3`, fallback `gemini:gemini-2.5-flash`; fallback is per-guild config, built lazily; `model_used` records the provider that ran; model lists are fetched, never hardcoded.

## Open
- Pre-existing: the SPA fallback (`src/web/server.js:34`, `res.sendFile`) returns 404 for deep links when the checkout path contains a dot directory, because `send` ignores dotfile paths by default.
- The first boot on the live db runs the todo migration (additive: new table and columns). Back up `meetings.db` before that start.
- Optional review items: return 400 (not 500) for a non-array `ids` on `POST /todos/merge` and a non-string `task` on `PATCH /todos/:id`; reject reassigned user ids `listPeople` does not know; dedupe assignees in `updateTodo`; join `assigneesByTodo` on guild instead of one bound parameter per todo; consider moving todo logic to `src/store/todos.js`.
- Unused since this change: the `?assignee=` filter on `GET /guilds/:g/todos`, `GET /guilds/:g/assignees`, and `api.assignees` in `web/src/api.js`.
- `/setup` autocomplete flags reach Discord only on the next bot start; no live Discord autocomplete round-trip observed yet.

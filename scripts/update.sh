#!/usr/bin/env bash
# Update this Parley checkout to the latest pushed version, then rebuild.
# Usage: scripts/update.sh [--rebuild]   (or: npm run update)
# Meetings, audio, and .env are gitignored, so updating never touches them.
set -euo pipefail

# Wrapped in main so bash reads the whole file before the merge can rewrite it.
main() {
  cd "$(git -C "$(dirname "$0")" rev-parse --show-toplevel)"

  if [ -n "$(git status --porcelain --untracked-files=no)" ]; then
    echo "update: these tracked files have local changes; commit or stash them first:" >&2
    git status --short --untracked-files=no >&2
    exit 1
  fi

  if [ "${1:-}" = --rebuild ]; then
    rebuild "${2:-}"
    return
  fi

  local upstream
  if ! upstream=$(git rev-parse --abbrev-ref --symbolic-full-name '@{u}' 2>/dev/null); then
    echo "update: branch '$(git branch --show-current)' tracks no remote branch; run: git branch -u origin/master" >&2
    exit 1
  fi
  git fetch --quiet

  local behind ahead
  behind=$(git rev-list --count "HEAD..$upstream")
  ahead=$(git rev-list --count "$upstream..HEAD")
  if [ "$behind" -eq 0 ]; then
    echo "update: already up to date ($(git rev-parse --short HEAD))."
    exit 0
  fi
  if [ "$ahead" -gt 0 ]; then
    echo "update: $ahead local commit(s) are not on $upstream; merge or rebase by hand." >&2
    exit 1
  fi

  echo "update: $behind new commit(s):"
  git log --oneline "HEAD..$upstream"
  local prev
  prev=$(git rev-parse --short HEAD)
  git merge --ff-only --quiet "$upstream"
  exec bash scripts/update.sh --rebuild "$prev"
}

rebuild() {
  local prev=$1
  if [ -n "$prev" ]; then
    echo "update: previous checkout was $prev."
  fi
  echo "update: to roll back to Node v2.1.0, first back up the audio as described under Rollback in README.md."
  echo "        Docker: git reset --hard v2.1.0, then docker compose up -d --build --remove-orphans"
  echo "        Host: stop Parley, then git reset --hard v2.1.0 and run npm ci && npm run web:build"

  if docker compose ps --services --status running 2>/dev/null | grep -q .; then
    echo "update: rebuilding the Docker containers..."
    docker compose up -d --build --remove-orphans
    echo "update: done."
  elif docker compose ps --all --services 2>/dev/null | grep -q .; then
    # A Docker install that is stopped: rebuild, but leave starting it to the user.
    echo "update: rebuilding the Docker images (the containers are stopped)..."
    docker compose build
    echo "update: done. Start Parley with: docker compose up -d"
  else
    warn_running_node
    if ! command -v cargo >/dev/null; then
      echo "update: cargo is unavailable. See Updating in README.md to install the prebuilt Linux release." >&2
      exit 1
    fi
    cargo build --release --locked -p parley
    local pip=stt_sidecar/.venv/bin/pip
    if [ -x "$pip" ]; then
      # Keep GPU installs on GPU: refresh the CUDA lock where its libraries are present.
      if "$pip" show -q nvidia-cublas-cu12 >/dev/null 2>&1; then
        "$pip" install --quiet --require-hashes -r stt_sidecar/requirements.txt -r stt_sidecar/requirements-gpu.txt
      else
        "$pip" install --quiet --require-hashes -r stt_sidecar/requirements.txt
      fi
    fi
    echo "update: done. Restart Parley using target/release/parley from this checkout."
  fi
}

warn_running_node() {
  local checkout pid command_line
  local entrypoint=src[/]index[.]js
  checkout=$(pwd -P)
  while read -r pid command_line; do
    if [[ $command_line =~ [[:space:]]"$checkout"/$entrypoint([[:space:]]|$) ]] ||
       { [[ $command_line =~ [[:space:]](\./)?$entrypoint([[:space:]]|$) ]] &&
         [[ $(readlink "/proc/$pid/cwd" 2>/dev/null) == "$checkout" ]]; }; then
      echo "update: stop the Node bot before you start Parley. Two bots on one token answer every command twice." >&2
      break
    fi
  done < <(pgrep -a -x node || true)
}

main "$@"

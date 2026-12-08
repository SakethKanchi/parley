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
    echo "update: to go back, run: git reset --hard $prev"
    echo "        then rebuild: docker compose up -d --build, or npm ci && npm run web:build"
  fi

  if docker compose ps --services --status running 2>/dev/null | grep -q .; then
    echo "update: rebuilding the Docker containers..."
    docker compose up -d --build
    echo "update: done."
  elif docker compose ps --all --services 2>/dev/null | grep -q .; then
    # A Docker install that is stopped: rebuild, but leave starting it to the user.
    echo "update: rebuilding the Docker images (the containers are stopped)..."
    docker compose build
    echo "update: done. Start Parley with: docker compose up -d"
  else
    npm ci
    npm run web:build
    local pip=stt_sidecar/.venv/bin/pip
    if [ -x "$pip" ]; then
      # Keep GPU installs on GPU: refresh the CUDA lock where its libraries are present.
      if "$pip" show -q nvidia-cublas-cu12 >/dev/null 2>&1; then
        "$pip" install --quiet --require-hashes -r stt_sidecar/requirements.txt -r stt_sidecar/requirements-gpu.txt
      else
        "$pip" install --quiet --require-hashes -r stt_sidecar/requirements.txt
      fi
    fi
    echo "update: done. Restart Parley (npm start, or your process manager) to run the new version."
  fi
}

main "$@"

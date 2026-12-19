#!/usr/bin/env bash
set -euo pipefail

if (($# < 1 || $# > 2)); then
  printf 'Usage: %s OUTPUT.png [ROUTE: meeting id, live, action-items, search, analytics, settings, first-run]\n' "$0" >&2
  exit 2
fi

output=$(realpath -m -- "$1")
if [[ -e $output || -L $output ]]; then
  printf 'Choose a new screenshot path: %s\n' "$output" >&2
  exit 2
fi

cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.."
demo=$(mktemp -d /tmp/parley-desktop-screenshot.XXXXXX)
trap 'rm -f -- "$demo/meetings.db" "$demo/meetings.db-shm" "$demo/meetings.db-wal"; rmdir -- "$demo"' EXIT

# The demo seeder prints a generated dashboard password. The desktop does not use it.
node ../scripts/seed-demo-db.mjs "$demo/meetings.db" >/dev/null
export PARLEY_DATA_DIR="$demo" CARGO_BUILD_JOBS=6
cargo run --locked --example screenshot -- "$output" "${@:2}"
printf '%s\n' "$output"

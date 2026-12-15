#!/usr/bin/env bash
# Builds the files web-api embeds for the server-rendered dashboard.
#
#   scripts/dashboard-assets.sh         download the latest Tailwind CLI, htmx 4,
#                                       its SSE extension and Inter, then build app.css
#   scripts/dashboard-assets.sh css     build app.css only (CI uses this to catch a stale file)
#   scripts/dashboard-assets.sh watch   rebuild app.css whenever a template changes
#
# The Tailwind CLI goes to .tools/ (ignored by git). Everything else goes to
# crates/web-api/assets/ and is committed, so cargo builds need no download.
set -euo pipefail
cd "$(dirname "$0")/.."

mode=${1:-all}
assets=crates/web-api/assets
tailwind=.tools/tailwindcss
mkdir -p .tools "$assets"

fetch() { curl -fsSL --retry 3 -o "$2" "$1"; }

case "$(uname -sm)" in
  "Linux x86_64") platform=linux-x64 ;;
  "Linux aarch64") platform=linux-arm64 ;;
  "Darwin arm64") platform=macos-arm64 ;;
  "Darwin x86_64") platform=macos-x64 ;;
  *) echo "No Tailwind CLI build for $(uname -sm)" >&2; exit 1 ;;
esac

if [[ $mode == all || ! -x $tailwind ]]; then
  fetch "https://github.com/tailwindlabs/tailwindcss/releases/latest/download/tailwindcss-$platform" "$tailwind"
  chmod +x "$tailwind"
fi

if [[ $mode == all ]]; then
  # jsDelivr resolves @4 to the newest stable 4.x release.
  fetch https://cdn.jsdelivr.net/npm/htmx.org@4/dist/htmx.min.js "$assets/htmx.min.js"
  fetch https://cdn.jsdelivr.net/npm/htmx.org@4/dist/ext/hx-sse.min.js "$assets/hx-sse.min.js"

  inter=$(mktemp -d)
  trap 'rm -rf "$inter"' EXIT
  zip_url=$(curl -fsSL https://api.github.com/repos/rsms/inter/releases/latest \
    | grep -o 'https://[^"]*/Inter-[^"/]*\.zip' | head -n 1)
  fetch "$zip_url" "$inter/inter.zip"
  unzip -p "$inter/inter.zip" web/InterVariable.woff2 > "$assets/InterVariable.woff2"
fi

case "$mode" in
  watch) exec "$tailwind" -i crates/web-api/styles/app.css -o "$assets/app.css" --watch ;;
  all | css) "$tailwind" -i crates/web-api/styles/app.css -o "$assets/app.css" --minify ;;
  *) echo "Unknown mode: $mode (use css or watch)" >&2; exit 1 ;;
esac

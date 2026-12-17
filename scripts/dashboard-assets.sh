#!/usr/bin/env bash
# Builds the files web-api embeds for the server-rendered dashboard.
#
#   scripts/dashboard-assets.sh         download the latest Tailwind CLI, htmx 4,
#                                       its SSE extension and Barlow, then build app.css
#                                       (needs pyftsubset from fonttools with brotli)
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

  command -v pyftsubset > /dev/null || { echo "pyftsubset not found: pip install 'fonttools[woff]'" >&2; exit 1; }
  fonts=$(mktemp -d)
  trap 'rm -rf "$fonts"' EXIT
  # Barlow has no releases; google/fonts main carries its current build.
  # Latin, Latin Extended and common punctuation cover Discord display names without the full 100 KB files.
  for font in barlow/Barlow-Regular barlow/Barlow-Medium barlow/Barlow-SemiBold barlowcondensed/BarlowCondensed-SemiBold; do
    name=$(basename "$font")
    fetch "https://github.com/google/fonts/raw/main/ofl/$font.ttf" "$fonts/$name.ttf"
    pyftsubset "$fonts/$name.ttf" --flavor=woff2 --layout-features+=tnum,pnum --output-file="$assets/$name.woff2" \
      --unicodes='U+0000-024F,U+0300-036F,U+1E00-1EFF,U+2000-206F,U+20A0-20CF,U+2100-214F,U+2190-21FF,U+2212,U+FEFF,U+FFFD'
  done
fi

case "$mode" in
  watch) exec "$tailwind" -i crates/web-api/styles/app.css -o "$assets/app.css" --watch ;;
  all | css) "$tailwind" -i crates/web-api/styles/app.css -o "$assets/app.css" --minify ;;
  *) echo "Unknown mode: $mode (use css or watch)" >&2; exit 1 ;;
esac

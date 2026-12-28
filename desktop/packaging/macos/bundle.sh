#!/usr/bin/env bash
# Assembles Parley.app from a built binary and signs it ad hoc.
# Usage: bundle.sh BINARY OUT_DIR    (prints the path of the bundle)
set -euo pipefail

binary=$1
out=$2
here=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
version=$(sed -n '/^\[workspace\.package\]/,/^\[/s/^version = "\(.*\)"$/\1/p' "$here/../../../Cargo.toml")
[[ -n $version ]] || { echo 'No [workspace.package] version in Cargo.toml' >&2; exit 1; }

app="$out/Parley.app"
rm -rf -- "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp -- "$binary" "$app/Contents/MacOS/parley-desktop"
sed "s/@VERSION@/$version/g" "$here/Info.plist" > "$app/Contents/Info.plist"
cp -- "$here/Parley.icns" "$app/Contents/Resources/Parley.icns"
# Apple Silicon runs only signed code; an ad-hoc signature also seals Info.plist.
codesign --force --sign - "$app"
codesign --verify --strict "$app"
printf '%s\n' "$app"

#!/usr/bin/env bash
# Packs a built parley-desktop binary into an AppImage.
#   packaging/linux/appimage.sh <binary> <output.AppImage>
# Downloads pinned appimagetool and type-2 runtime releases and checks their SHA-256.
set -euo pipefail

binary=$(realpath -- "$1")
output=$(realpath -m -- "$2")
here=$(dirname -- "$(realpath -- "${BASH_SOURCE[0]}")")
icon="$here/../../../crates/web-api/assets/icon.svg"

work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT

fetch() { # url sha256 destination
	curl -fsSL --retry 3 -o "$3" "$1"
	echo "$2  $3" | sha256sum --check --quiet
	chmod +x "$3"
}
fetch https://github.com/AppImage/appimagetool/releases/download/1.9.1/appimagetool-x86_64.AppImage \
	ed4ce84f0d9caff66f50bcca6ff6f35aae54ce8135408b3fa33abfc3cb384eb0 "$work/appimagetool"
fetch https://github.com/AppImage/type2-runtime/releases/download/20251108/runtime-x86_64 \
	2fca8b443c92510f1483a883f60061ad09b46b978b2631c807cd873a47ec260d "$work/runtime"

app="$work/Parley.AppDir"
install -Dm755 "$binary" "$app/usr/bin/parley-desktop"
ln -s usr/bin/parley-desktop "$app/AppRun"
install -m644 "$here/parley-desktop.desktop" "$app/parley-desktop.desktop"
install -m644 "$icon" "$app/parley-desktop.svg"
ln -s parley-desktop.svg "$app/.DirIcon"

# Extract-and-run lets appimagetool work where FUSE is unavailable, such as CI containers.
APPIMAGE_EXTRACT_AND_RUN=1 ARCH=x86_64 "$work/appimagetool" --no-appstream \
	--runtime-file "$work/runtime" "$app" "$output"

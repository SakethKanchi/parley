#!/usr/bin/env bash
# Builds the desktop app and installs it for the current user:
#   ~/.local/bin/parley-desktop, the app menu entry, and the icon.
# Uninstall: remove those three files.
set -euo pipefail

cd -- "$(dirname -- "${BASH_SOURCE[0]}")/../.."
cargo build --release --locked

bin="${XDG_BIN_HOME:-$HOME/.local/bin}"
data="${XDG_DATA_HOME:-$HOME/.local/share}"
install -Dm755 target/release/parley-desktop "$bin/parley-desktop"
# The entry's file name matches the window's app_id, so Wayland shells find its icon.
install -Dm644 packaging/linux/parley-desktop.desktop "$data/applications/parley-desktop.desktop"
install -Dm644 ../crates/web-api/assets/icon.svg "$data/icons/hicolor/scalable/apps/parley-desktop.svg"
printf 'Installed %s\n' "$bin/parley-desktop"

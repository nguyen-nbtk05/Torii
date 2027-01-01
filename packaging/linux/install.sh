#!/usr/bin/env sh
set -eu

SCRIPT_DIR="$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)"
BIN_DIR="${XDG_BIN_HOME:-$HOME/.local/bin}"
DATA_DIR="${XDG_DATA_HOME:-$HOME/.local/share}"

mkdir -p "$BIN_DIR" \
    "$DATA_DIR/applications" \
    "$DATA_DIR/icons/hicolor/256x256/apps" \
    "$DATA_DIR/icons/hicolor/scalable/apps"

install -m 0755 "$SCRIPT_DIR/torii" "$BIN_DIR/torii"
install -m 0644 "$SCRIPT_DIR/icons/torii.png" "$DATA_DIR/icons/hicolor/256x256/apps/torii.png"
install -m 0644 "$SCRIPT_DIR/icons/torii.svg" "$DATA_DIR/icons/hicolor/scalable/apps/torii.svg"
install -m 0644 "$SCRIPT_DIR/torii.desktop" "$DATA_DIR/applications/torii.desktop"

if command -v update-desktop-database >/dev/null 2>&1; then
    update-desktop-database "$DATA_DIR/applications" >/dev/null 2>&1 || true
fi

printf 'Installed Torii into %s\n' "$BIN_DIR/torii"
printf 'Ensure %s is in your PATH to launch `torii` from a shell.\n' "$BIN_DIR"

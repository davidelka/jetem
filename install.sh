#!/usr/bin/env bash
# Install jetem as a desktop app for the current user (no sudo).
#
#   ./install.sh               build --release and install (re-run to update)
#   ./install.sh --uninstall   remove what this script installed
#
# Installs three files under $PREFIX (default ~/.local):
#   bin/jetem                                   the binary
#   share/applications/jetem.desktop            the launcher entry
#   share/icons/hicolor/scalable/apps/jetem.svg the icon
# Your config in ~/.config/jetem (plugins, theme, keys, font) is never touched.
set -euo pipefail

# Resolve the repo from this script's own location, so it works from any cwd.
REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PREFIX="${PREFIX:-$HOME/.local}"

BIN="$PREFIX/bin/jetem"
DESKTOP="$PREFIX/share/applications/jetem.desktop"
ICON_DIR="$PREFIX/share/icons/hicolor"
ICON="$ICON_DIR/scalable/apps/jetem.svg"

# Best-effort: refresh the launcher/icon caches if the tools exist. GNOME
# also picks up changes on its own, so a missing tool is not an error.
refresh_caches() {
    if command -v update-desktop-database >/dev/null 2>&1; then
        update-desktop-database -q "$PREFIX/share/applications" 2>/dev/null || true
    fi
    # Only refresh an icon cache that already exists. Creating a new one would
    # be worse than none: other apps that drop icons here without refreshing
    # it would then have their icons hidden by the stale cache.
    if command -v gtk-update-icon-cache >/dev/null 2>&1 && [ -f "$ICON_DIR/icon-theme.cache" ]; then
        gtk-update-icon-cache -q -t -f "$ICON_DIR" 2>/dev/null || true
    fi
}

if [ "${1:-}" = "--uninstall" ]; then
    rm -f "$BIN" "$DESKTOP" "$ICON"
    refresh_caches
    echo "jetem uninstalled from $PREFIX"
    exit 0
elif [ $# -gt 0 ]; then
    echo "usage: $0 [--uninstall]" >&2
    exit 2
fi

# The Exec line quotes the path (so spaces are fine), but `"`, `` ` ``, `$` and
# `\` would need two layers of desktop-entry escaping; refuse them instead.
case "$BIN" in
    *[\"\`\$\\]*) echo "error: PREFIX must not contain \" \` \$ or \\ : $PREFIX" >&2; exit 2 ;;
esac

# Build first: with `set -e`, a failed build stops here before anything is copied.
cargo build --release --manifest-path "$REPO/Cargo.toml"

# Ask cargo where it put the build instead of assuming ./target: a
# CARGO_TARGET_DIR or build.target-dir setting would otherwise make us copy a
# stale binary.
TARGET_DIR="$(cargo metadata --format-version 1 --no-deps --manifest-path "$REPO/Cargo.toml" \
    | grep -o '"target_directory":"[^"]*"' | cut -d'"' -f4)"

install -Dm755 "$TARGET_DIR/release/jetem" "$BIN"
install -Dm644 "$REPO/packaging/jetem.svg" "$ICON"
# Point Exec at the absolute binary path (GNOME's launcher doesn't always
# have ~/.local/bin on its PATH), double-quoted per the desktop-entry spec.
mkdir -p "$(dirname "$DESKTOP")"
while IFS= read -r line; do
    [[ $line == Exec=* ]] && line="Exec=\"$BIN\""
    printf '%s\n' "$line"
done < "$REPO/packaging/jetem.desktop" > "$DESKTOP"
chmod 644 "$DESKTOP"

refresh_caches

echo "jetem installed:"
echo "  $BIN"
echo "  $DESKTOP"
echo "  $ICON"
case ":$PATH:" in
    *":$PREFIX/bin:"*) ;;
    *) echo "note: $PREFIX/bin is not on your PATH (the launcher still works)" ;;
esac

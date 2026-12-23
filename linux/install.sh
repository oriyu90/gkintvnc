#!/usr/bin/env bash
# GlintVNC for Linux — install / uninstall script (Debian 13 or similar).
#
# Usage:
#   ./install.sh                 build (release) and install to ~/.local
#   SKIP_BUILD=1 ./install.sh    install an existing target/release binary
#   ./install.sh --uninstall     remove installed files
#
# Installs:
#   ~/.local/bin/glintvnc-app
#   ~/.local/share/applications/glintvnc-linux.desktop
#   ~/.local/share/icons/hicolor/scalable/apps/glintvnc.svg
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
BIN_NAME="glintvnc-app"
BIN_SRC="$SCRIPT_DIR/target/release/$BIN_NAME"
BIN_DST="${HOME}/.local/bin/${BIN_NAME}"
DESKTOP_SRC="$SCRIPT_DIR/glintvnc-linux.desktop"
DESKTOP_DST="${XDG_DATA_HOME:-$HOME/.local/share}/applications/glintvnc-linux.desktop"
ICON_SRC="$SCRIPT_DIR/assets/glintvnc.svg"
ICON_DST_DIR="${XDG_DATA_HOME:-$HOME/.local/share}/icons/hicolor/scalable/apps"
ICON_DST="$ICON_DST_DIR/glintvnc.svg"

info()  { printf '%s\n' "install.sh: $*"; }
die()   { printf '%s\n' "install.sh: ERROR: $*" >&2; exit 1; }

uninstall() {
  local removed=0
  for f in "$BIN_DST" "$DESKTOP_DST" "$ICON_DST"; do
    if [ -e "$f" ]; then
      rm -f "$f"
      info "removed: $f"
      removed=1
    fi
  done
  command -v update-desktop-database >/dev/null 2>&1 && \
    update-desktop-database "${XDG_DATA_HOME:-$HOME/.local/share}/applications" 2>/dev/null || true
  if [ "$removed" -eq 0 ]; then
    info "nothing to uninstall (no installed files found)."
  else
    info "uninstalled."
  fi
}

case "${1:-}" in
  -u|--uninstall) uninstall; exit 0 ;;
  "") ;;
  *) die "unknown option: $1 (use --uninstall, or no argument to install)" ;;
esac

# --- build -------------------------------------------------------------------
if [ "${SKIP_BUILD:-0}" = "1" ]; then
  if [ ! -x "$BIN_SRC" ]; then
    die "SKIP_BUILD=1 but $BIN_SRC does not exist. Build first: cargo build --release"
  fi
  info "SKIP_BUILD=1 — using existing $BIN_SRC"
else
  if ! command -v cargo >/dev/null 2>&1; then
    die "cargo not found. Install Rust (https://rustup.rs) or 'sudo apt install cargo', then retry."
  fi
  info "building release binary (cargo build --release) ..."
  (cd "$SCRIPT_DIR" && cargo build --release)
fi
[ -x "$BIN_SRC" ] || die "build finished but $BIN_SRC is missing."

# --- install -----------------------------------------------------------------
mkdir -p "$(dirname "$BIN_DST")" "$(dirname "$DESKTOP_DST")" "$ICON_DST_DIR"
install -m 0755 "$BIN_SRC" "$BIN_DST"
install -m 0644 "$DESKTOP_SRC" "$DESKTOP_DST"
install -m 0644 "$ICON_SRC" "$ICON_DST"

command -v update-desktop-database >/dev/null 2>&1 && \
  update-desktop-database "${XDG_DATA_HOME:-$HOME/.local/share}/applications" 2>/dev/null || true

# --- done --------------------------------------------------------------------
info "installed:"
info "  $BIN_DST"
info "  $DESKTOP_DST"
info "  $ICON_DST"
echo
case ":$PATH:" in
  *":$HOME/.local/bin:"*) ;;
  *) info "NOTE: $HOME/.local/bin is not in your PATH. Add this to ~/.profile or ~/.bashrc:"
     info "      export PATH=\"\$HOME/.local/bin:\$PATH\"" ; echo ;;
esac
info "launch: 'glintvnc-app' from a terminal, or 'GlintVNC (Linux)' from your desktop menu."
info "profiles: ~/.config/glintvnc-linux/config.toml (created on first run)"

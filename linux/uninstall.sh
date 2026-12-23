#!/usr/bin/env bash
# GlintVNC for Linux — uninstall helper. Delegates to install.sh --uninstall.
set -euo pipefail
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
exec "$SCRIPT_DIR/install.sh" --uninstall

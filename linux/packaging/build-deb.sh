#!/usr/bin/env bash
# Build a Debian binary package (.deb) of glintvnc-linux for Debian 13 / amd64.
#
# Usage:
#   ./packaging/build-deb.sh               # cargo build --release, then package
#   SKIP_BUILD=1 ./packaging/build-deb.sh  # reuse target/release/glintvnc-app
#
# Output: dist/glintvnc-linux_<version>_amd64.deb (prints its sha256sum at the end).
# Version is read from the workspace Cargo.toml ([workspace.package] version).
# Idempotent: re-running re-stages everything and rebuilds the .deb.
#
# Notes:
# - Staging is done manually (no dpkg-buildpackage) so only dpkg-deb + coreutils
#   are needed. --root-owner-group makes all files root:root without fakeroot.
# - The binary links libc/libm/libgcc/libdbus at build time, but winit/glutin
#   dlopen X11/Wayland/GL/EGL at runtime, so those must be in Depends too.
# - Reproducibility: fixed changelog date, gzip -n (no timestamp in .gz),
#   SOURCE_DATE_EPOCH honored by dpkg-deb (ar + tar member timestamps) and
#   normalized staged mtimes -> byte-identical .deb across runs.
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"

PKG="glintvnc-linux"
VERSION="$(sed -n 's/^version = "\([^"]*\)".*/\1/p' "$REPO_ROOT/Cargo.toml" | head -n1)"
: "${VERSION:?could not read workspace version from Cargo.toml}"
ARCH="amd64"
SECTION="net"
PRIORITY="optional"
MAINTAINER="GlintVNC for Linux"
HOMEPAGE="https://studio-rizi.pages.dev/projects/gkintvnc/"
# libc6 >= 2.36 = Debian 12 (bookworm) baseline; keep for Debian 13 target.
DEPENDS="libc6 (>= 2.36), libgcc-s1, libdbus-1-3, libx11-6, libxkbcommon0, libwayland-client0, libgl1, libegl1"

BIN="$REPO_ROOT/target/release/glintvnc-app"
BUILD_DIR="$REPO_ROOT/build"
STAGE="$BUILD_DIR/deb-stage"
DIST="$REPO_ROOT/dist"
DEB="$DIST/${PKG}_${VERSION}_${ARCH}.deb"
# Fixed RFC 2822 date keeps the package byte-reproducible across rebuilds.
CHANGELOG_DATE="Mon, 21 Dec 2026 00:00:00 +0900"

# ---------------------------------------------------------------------------
# 1. Release build (unless SKIP_BUILD=1)
# ---------------------------------------------------------------------------
if [[ "${SKIP_BUILD:-0}" != "1" ]]; then
    echo "==> cargo build --release"
    (cd "$REPO_ROOT" && cargo build --release)
fi
if [[ ! -x "$BIN" ]]; then
    echo "error: release binary not found: $BIN (run without SKIP_BUILD=1)" >&2
    exit 1
fi

# ---------------------------------------------------------------------------
# 2. Stage the package tree
# ---------------------------------------------------------------------------
echo "==> staging in ${STAGE#$REPO_ROOT/}"
rm -rf "$STAGE"
install -d -m 0755 \
    "$STAGE/DEBIAN" \
    "$STAGE/usr/bin" \
    "$STAGE/usr/share/applications" \
    "$STAGE/usr/share/icons/hicolor/scalable/apps" \
    "$STAGE/usr/share/doc/$PKG"

install -m 0755 "$BIN" "$STAGE/usr/bin/glintvnc-app"

# Desktop entry: ship the repo file as-is, but verify the required keys.
DESKTOP_SRC="$REPO_ROOT/glintvnc-linux.desktop"
install -m 0644 "$DESKTOP_SRC" "$STAGE/usr/share/applications/glintvnc-linux.desktop"
grep -q '^Exec=glintvnc-app$' "$STAGE/usr/share/applications/glintvnc-linux.desktop" ||
    { echo "error: desktop file missing Exec=glintvnc-app" >&2; exit 1; }
grep -q '^Icon=glintvnc$' "$STAGE/usr/share/applications/glintvnc-linux.desktop" ||
    { echo "error: desktop file missing Icon=glintvnc" >&2; exit 1; }

install -m 0644 "$REPO_ROOT/assets/glintvnc.svg" \
    "$STAGE/usr/share/icons/hicolor/scalable/apps/glintvnc.svg"
install -m 0644 "$REPO_ROOT/README.md" "$STAGE/usr/share/doc/$PKG/README.md"

# --- copyright (DEP-5, MIT) ---
cat > "$STAGE/usr/share/doc/$PKG/copyright" <<'EOF'
Format: https://www.debian.org/doc/packaging-manuals/copyright-format/1.0/
Upstream-Name: glintvnc-linux
Source: https://studio-rizi.pages.dev/projects/gkintvnc/
Comment: This package is a from-scratch Linux implementation of GlintVNC,
 using the original GlintVNC (Studio Rizi, MIT) as the reference
 specification. Thanks to the original author.

Files: *
Copyright: 2026 GlintVNC for Linux developers
License: MIT
Permission is hereby granted, free of charge, to any person obtaining a
copy of this software and associated documentation files (the "Software"),
to deal in the Software without restriction, including without limitation
the rights to use, copy, modify, merge, publish, distribute, sublicense,
and/or sell copies of the Software, and to permit persons to whom the
Software is furnished to do so, subject to the following conditions:
.
The above copyright notice and this permission notice shall be included
in all copies or substantial portions of the Software.
.
THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS
OR IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF
MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT.
IN NO EVENT SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY
CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT,
TORT OR OTHERWISE, ARISING FROM, OUT OF OR IN CONNECTION WITH THE
SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE.
EOF

# --- Debian changelog (gzipped without timestamp/mtime for reproducibility) ---
CHANGELOG="$BUILD_DIR/changelog.Debian"
cat > "$CHANGELOG" <<EOF
$PKG ($VERSION) unstable; urgency=medium

  * Initial Debian package of GlintVNC for Linux $VERSION.
  * Lightweight VNC viewer: RFB 3.3/3.7/3.8, VNC authentication,
    Raw/CopyRect/RRE/Hextile/Tight/ZRLE, profiles, auto-reconnect,
    bidirectional clipboard sync (winit + egui GUI).

 -- $MAINTAINER  $CHANGELOG_DATE
EOF
gzip -n -9 -c "$CHANGELOG" > "$STAGE/usr/share/doc/$PKG/changelog.Debian.gz"
rm -f "$CHANGELOG"

chmod 0644 "$STAGE/usr/share/doc/$PKG/copyright" \
           "$STAGE/usr/share/doc/$PKG/changelog.Debian.gz"

# --- DEBIAN/control (UTF-8; Japanese summary line in long description) ---
cat > "$STAGE/DEBIAN/control" <<EOF
Package: $PKG
Version: $VERSION
Architecture: $ARCH
Maintainer: $MAINTAINER
Section: $SECTION
Priority: $PRIORITY
Homepage: $HOMEPAGE
Depends: $DEPENDS
Description: Lightweight VNC viewer (RFB 3.3/3.7/3.8, winit + egui GUI)
 GlintVNC for Linux is a lightweight VNC viewer for Debian. It implements
 the RFB (Remote Framebuffer) protocol versions 3.3, 3.7 and 3.8 with VNC
 authentication, decodes Raw/CopyRect/RRE/Hextile/Tight/ZRLE, and supports
 profile management, auto-reconnect with backoff, and bidirectional
 clipboard sync. The GUI is built on winit + egui; X11/Wayland/GL/EGL
 libraries are loaded at runtime (dlopen), so it runs on X11 sessions and
 on Wayland via XWayland.
 .
 This is a from-scratch Linux build using the original GlintVNC (Studio
 Rizi, MIT) as the reference specification.
 .
 日本語: Debian 13 向けの軽量 VNC ビューア。RFB 3.3/3.7/3.8 と VNC 認証を
 実装し、プロファイル管理・自動再接続・クリップボード同期に対応します
 (オリジナル GlintVNC (Studio Rizi, MIT) を参考仕様として再現)。
EOF

# --- md5sums for every shipped (data) file, paths relative to stage root ---
( cd "$STAGE" && find usr -type f -print0 | sort -z | xargs -0 md5sum ) \
    > "$STAGE/DEBIAN/md5sums"

# ---------------------------------------------------------------------------
# 3. Build the .deb (root:root ownership, byte-reproducible)
# ---------------------------------------------------------------------------
# dpkg-deb clamps the ar and tar member timestamps to SOURCE_DATE_EPOCH;
# touch the staging tree to the same instant so nothing later leaks in.
export SOURCE_DATE_EPOCH="${SOURCE_DATE_EPOCH:-$(date -d "$CHANGELOG_DATE" +%s)}"
find "$STAGE" -exec touch --date="@$SOURCE_DATE_EPOCH" {} +
mkdir -p "$DIST"
rm -f "$DEB"
echo "==> dpkg-deb --build --root-owner-group"
dpkg-deb --build --root-owner-group "$STAGE" "$DEB"

echo "==> $DEB"
du -h "$DEB"
sha256sum "$DEB"

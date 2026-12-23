#!/usr/bin/env bash
#
# build-appimage.sh — reproducible AppImage build for glintvnc-app (x86_64).
#
# Output: dist/GlintVNC-Linux-<version>-x86_64.AppImage
#
# Steps:
#   1. Download pinned build tools (appimagetool, linuxdeploy, patchelf) into a
#      cache directory (default /tmp/opencode/appimage-tools, override with
#      APPIMAGE_TOOL_CACHE). Downloads are checksum-verified; cached copies are
#      reused when the checksum matches.
#   2. cargo build --release.
#   3. Assemble an AppDir with linuxdeploy (binary, .desktop, icon) and add the
#      runtime-dlopen()ed GUI/X11/OpenGL libraries (winit/glutin do not link
#      them directly, so linuxdeploy's automatic dependency scan misses them).
#   4. Set RUNPATH on the binary ($ORIGIN/../lib) and on every bundled
#      library ($ORIGIN) with patchelf so the bundle resolves without
#      depending on host library versions. glibc itself is intentionally left
#      host-provided (standard AppImage practice).
#   5. Package with appimagetool (ARCH=x86_64).
#
# Requirements: bash, cargo/rustc, curl, patchelf(1) is NOT required on the
# host (a static one is downloaded), FUSE-capable kernel or the tools'
# --appimage-extract fallback (handled below). mksquashfs/appimagetool are
# bundled inside the downloaded appimagetool AppImage.
#
# Usage: packaging/build-appimage.sh
set -euo pipefail

REPO_ROOT="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)"
VERSION="$(sed -n 's/^version = "\([^"]*\)".*/\1/p' "$REPO_ROOT/Cargo.toml" | head -n1)"
: "${VERSION:?could not read workspace version from Cargo.toml}"
APP_BIN="glintvnc-app"
APP_NAME="GlintVNC-Linux-${VERSION}-x86_64"
ARCH="x86_64"

DIST_DIR="${REPO_ROOT}/dist"
BUILD_DIR="${REPO_ROOT}/build/appimage"
APPDIR="${BUILD_DIR}/AppDir"
TOOL_CACHE="${APPIMAGE_TOOL_CACHE:-/tmp/opencode/appimage-tools}"

# ---------------------------------------------------------------------------
# Pinned tools: version, URL, sha256. Bump all three together when updating.
# ---------------------------------------------------------------------------
APPIMAGETOOL_VER="continuous"
APPIMAGETOOL_URL="https://github.com/AppImage/appimagetool/releases/download/${APPIMAGETOOL_VER}/appimagetool-x86_64.AppImage"
APPIMAGETOOL_SHA256="e8c1169c4af66c3184d7ee110713d4be04befe671fa358e2c1591ee840553b03"

LINUXDEPLOY_VER="1-alpha-20251107-1"
LINUXDEPLOY_URL="https://github.com/linuxdeploy/linuxdeploy/releases/download/${LINUXDEPLOY_VER}/linuxdeploy-x86_64.AppImage"
LINUXDEPLOY_SHA256="c20cd71e3a4e3b80c3483cef793cda3f4e990aca14014d23c544ca3ce1270b4d"

PATCHLF_VER="0.19.3"
PATCHLF_URL="https://github.com/NixOS/patchelf/releases/download/${PATCHLF_VER}/patchelf-${PATCHLF_VER}-x86_64.tar.gz"
PATCHLF_SHA256="38861b171079e440b25ac86483284f690d0ee7921dba98b0c8fe04a9b0a11667"

# Libraries that winit/glutin/arboard dlopen() at runtime but that are absent
# from the binary's DT_NEEDED list, so they must be bundled explicitly.
#
# Deliberately NOT bundled: the GL dispatch/ICD internals (libGLdispatch.so.0,
# libGLX.so.0, libGLX_mesa.so.0, libEGL_mesa.so.0, DRI drivers). They are
# dlopen()ed vendor components with a dynamic-loader boundary; bundling them
# next to host Mesa/NVIDIA implementations causes version-mixing failures
# (linuxdeploy blacklists them for the same reason). The host GL stack is
# host-provided, like glibc: a GUI VNC viewer requires a working GL stack on
# the target either way.
DLOPEN_LIBS=(
    libX11.so.6
    libX11-xcb.so.1
    libxkbcommon.so.0
    libxkbcommon-x11.so.0
    libxcb.so.1
    libxcb-xkb.so.1
    libwayland-client.so.0
    libGL.so.1
    libEGL.so.1
)

log() { printf '\n=== %s ===\n' "$*"; }

# resolve_lib <soname> — print the absolute path of a system library.
# linuxdeploy's --library wants a name it can find via its own search (which
# relies on ldconfig); minimal containers may not have ldconfig in PATH, so we
# resolve here and hand linuxdeploy absolute paths instead.
resolve_lib() {
    local name="$1" p
    for ldc in ldconfig /sbin/ldconfig; do
        if command -v "${ldc}" >/dev/null 2>&1; then
            p="$("${ldc}" -p 2>/dev/null | awk -v n="${name}" '$1 == n {print $NF; exit}')"
            if [[ -n "${p}" && -e "${p}" ]]; then
                echo "${p}"
                return 0
            fi
        fi
    done
    for d in /lib/x86_64-linux-gnu /usr/lib/x86_64-linux-gnu /lib /usr/lib; do
        if [[ -e "${d}/${name}" ]]; then
            echo "${d}/${name}"
            return 0
        fi
    done
    echo "ERROR: cannot locate system library ${name}" >&2
    return 1
}

# Some minimal containers ship ldconfig only in /sbin; linuxdeploy shells out
# to it when resolving --library names.
export PATH="/sbin:/usr/sbin:${PATH}"

mkdir -p "${TOOL_CACHE}"

# fetch <url> <sha256> <dest-path>: download + verify, reuse cache if valid.
fetch() {
    local url="$1" sum="$2" dest="$3"
    if [[ -f "${dest}" ]] && printf '%s  %s\n' "${sum}" "${dest}" | sha256sum --check --status 2>/dev/null; then
        log "cache hit: $(basename "${dest}")"
        return 0
    fi
    log "downloading $(basename "${dest}")"
    local tmp
    tmp="$(mktemp "${dest}.XXXXXX")"
    curl -fL --retry 3 -o "${tmp}" "${url}"
    if ! printf '%s  %s\n' "${sum}" "${tmp}" | sha256sum --check --status; then
        echo "ERROR: checksum mismatch for ${url}" >&2
        echo "expected ${sum}" >&2
        rm -f "${tmp}"
        exit 1
    fi
    mv "${tmp}" "${dest}"
    chmod +x "${dest}"
}

# ---------------------------------------------------------------------------
# 1. Tools
# ---------------------------------------------------------------------------
fetch "${APPIMAGETOOL_URL}" "${APPIMAGETOOL_SHA256}" "${TOOL_CACHE}/appimagetool-x86_64.AppImage"
fetch "${LINUXDEPLOY_URL}"  "${LINUXDEPLOY_SHA256}"  "${TOOL_CACHE}/linuxdeploy-x86_64.AppImage"

PATCHLF_BIN="${TOOL_CACHE}/bin/patchelf"
if [[ ! -x "${PATCHLF_BIN}" ]]; then
    fetch "${PATCHLF_URL}" "${PATCHLF_SHA256}" "${TOOL_CACHE}/patchelf-${PATCHLF_VER}-x86_64.tar.gz"
    tar -xzf "${TOOL_CACHE}/patchelf-${PATCHLF_VER}-x86_64.tar.gz" -C "${TOOL_CACHE}"
fi
if ! "${PATCHLF_BIN}" --version >/dev/null 2>&1; then
    echo "ERROR: downloaded patchelf does not run on this host" >&2
    exit 1
fi

APPIMAGETOOL="${TOOL_CACHE}/appimagetool-x86_64.AppImage"
LINUXDEPLOY="${TOOL_CACHE}/linuxdeploy-x86_64.AppImage"

# AppImages need FUSE to mount; fall back to self-extraction when unavailable.
FUSE_OK=0
if [[ -r /dev/fuse ]] && command -v fusermount3 >/dev/null 2>&1; then
    FUSE_OK=1
fi
run_tool() { # run_tool <tool> <args...>
    local tool="$1"; shift
    if [[ "${FUSE_OK}" == "1" ]]; then
        "${tool}" "$@"
    else
        "${tool}" --appimage-extract-and-run "$@"
    fi
}

# ---------------------------------------------------------------------------
# 2. Build the release binary
# ---------------------------------------------------------------------------
log "cargo build --release"
cd "${REPO_ROOT}"
cargo build --release --bin "${APP_BIN}"
BIN="${REPO_ROOT}/target/release/${APP_BIN}"
[[ -x "${BIN}" ]] || { echo "ERROR: ${BIN} not found after build" >&2; exit 1; }

# ---------------------------------------------------------------------------
# 3. AppDir assembly
# ---------------------------------------------------------------------------
log "assembling AppDir"
rm -rf "${BUILD_DIR}"
mkdir -p "${APPDIR}"

LDEPLOY_ARGS=(
    --appdir "${APPDIR}"
    --executable "${BIN}"
    --desktop-file "${REPO_ROOT}/glintvnc-linux.desktop"
    --icon-file "${REPO_ROOT}/assets/glintvnc.svg"
    --custom-apprun "${REPO_ROOT}/packaging/AppRun"
)
for lib in "${DLOPEN_LIBS[@]}"; do
    LDEPLOY_ARGS+=(--library "$(resolve_lib "${lib}")")
done
run_tool "${LINUXDEPLOY}" "${LDEPLOY_ARGS[@]}"

# linuxdeploy places the desktop file at the AppDir root and in
# usr/share/applications, and the icon under
# usr/share/icons/hicolor/scalable/apps/. Ensure .DirIcon exists regardless.
if [[ ! -e "${APPDIR}/.DirIcon" ]]; then
    ln -sf usr/share/icons/hicolor/scalable/apps/glintvnc.svg "${APPDIR}/.DirIcon"
fi

# appimagetool requires .DirIcon to be a PNG (SVG .DirIcon is an error today,
# a hard failure in future releases). If an SVG->PNG converter is available,
# render a 256x256 PNG at the AppDir root and drop the SVG .DirIcon symlink;
# appimagetool then generates a valid .DirIcon from it. The scalable SVG stays
# in usr/share/icons/hicolor for desktop environments.
if [[ -f "${REPO_ROOT}/assets/glintvnc.svg" ]]; then
    if command -v rsvg-convert >/dev/null 2>&1; then
        rsvg-convert -w 256 -h 256 "${REPO_ROOT}/assets/glintvnc.svg" -o "${APPDIR}/glintvnc.png"
        rm -f "${APPDIR}/.DirIcon"
    elif command -v magick >/dev/null 2>&1; then
        magick -background none "${REPO_ROOT}/assets/glintvnc.svg" -resize 256x256 "${APPDIR}/glintvnc.png"
        rm -f "${APPDIR}/.DirIcon"
    elif command -v convert >/dev/null 2>&1; then
        convert -background none "${REPO_ROOT}/assets/glintvnc.svg" -resize 256x256 "${APPDIR}/glintvnc.png"
        rm -f "${APPDIR}/.DirIcon"
    fi
fi
[[ -f "${APPDIR}/glintvnc-linux.desktop" ]] || { echo "ERROR: desktop file missing at AppDir root" >&2; exit 1; }
[[ -f "${APPDIR}/usr/share/applications/glintvnc-linux.desktop" ]] || { echo "ERROR: desktop file missing in usr/share/applications" >&2; exit 1; }

# ---------------------------------------------------------------------------
# 4. Library bundling + RUNPATH patching
# ---------------------------------------------------------------------------
log "patching RUNPATH (\$ORIGIN)"
# Every bundled shared object gets $ORIGIN so its own DT_NEEDED entries
# resolve against sibling files in usr/lib (needed for dlopen chains such as
# libGL -> mesa drivers). Regular files only; leave symlinks untouched.
while IFS= read -r -d '' so; do
    "${PATCHLF_BIN}" --set-rpath '$ORIGIN' "${so}"
done < <(find "${APPDIR}/usr/lib" -type f -name '*.so*' -print0)

# The executable searches usr/lib next to its own directory (usr/bin -> ../lib).
"${PATCHLF_BIN}" --set-rpath '$ORIGIN/../lib' "${APPDIR}/usr/bin/${APP_BIN}"

log "verifying bundled library resolution"
# Resolve the binary against the bundled usr/lib only (plus host glibc/loader,
# which are intentionally not bundled). Any "not found" means an unbundled dep.
if LD_LIBRARY_PATH="${APPDIR}/usr/lib" ldd "${APPDIR}/usr/bin/${APP_BIN}" 2>&1 | grep -q 'not found'; then
    echo "ERROR: unresolved libraries:" >&2
    LD_LIBRARY_PATH="${APPDIR}/usr/lib" ldd "${APPDIR}/usr/bin/${APP_BIN}" 2>&1 | grep 'not found' >&2
    exit 1
fi

# ---------------------------------------------------------------------------
# 5. Package
# ---------------------------------------------------------------------------
log "packaging AppImage"
mkdir -p "${DIST_DIR}"
OUT="${DIST_DIR}/${APP_NAME}.AppImage"
rm -f "${OUT}"
ARCH="${ARCH}" run_tool "${APPIMAGETOOL}" "${APPDIR}" "${OUT}"
chmod +x "${OUT}"

log "done"
ls -l "${OUT}"
sha256sum "${OUT}"

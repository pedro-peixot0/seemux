#!/bin/sh
# Build a portable Anylinux AppImage for seemux using pkgforge-dev/quick-sharun.
# Expects release binaries at target/release/seemux and target/release/seemux-tmux-shim
# (override with BIN_DIR=/path/to/binaries).
set -eu

TAG="${1:-v2.0.0}"
ARCH="${APPIMAGE_ARCH:-$(uname -m)}"
BIN_DIR="${BIN_DIR:-target/release}"
OUTPATH="${OUTPATH:-${PWD}/dist}"
OUTNAME="${OUTNAME:-seemux-${TAG}-linux-${ARCH}.AppImage}"
WORK_DIR="${WORK_DIR:-$(mktemp -d)}"
QUICK_SHARUN_URL="${QUICK_SHARUN_URL:-https://raw.githubusercontent.com/pkgforge-dev/Anylinux-AppImages/refs/heads/main/useful-tools/quick-sharun.sh}"

cleanup() {
	rm -rf "${WORK_DIR}"
}
trap cleanup EXIT

mkdir -p "${OUTPATH}"

# Install binaries and desktop assets into /usr so quick-sharun deploys FHS paths cleanly
install -Dm755 "${BIN_DIR}/seemux" /usr/bin/seemux
install -Dm755 "${BIN_DIR}/seemux-tmux-shim" /usr/bin/seemux-tmux-shim
install -Dm644 extra/linux/seemux.desktop /usr/share/applications/seemux.desktop
install -Dm644 extra/logo/seemux-256x256.png /usr/share/icons/hicolor/256x256/apps/seemux.png

SHARUN_SCRIPT="${WORK_DIR}/quick-sharun.sh"
curl -fsSL "${QUICK_SHARUN_URL}" -o "${SHARUN_SCRIPT}"
chmod +x "${SHARUN_SCRIPT}"

export APPIMAGE_ARCH="${ARCH}"
export ARCH
export APPDIR="${WORK_DIR}/AppDir"
export OUTPATH
export OUTNAME
export DESKTOP=/usr/share/applications/seemux.desktop
export ICON=/usr/share/icons/hicolor/256x256/apps/seemux.png
export MAIN_BIN=seemux
export ANYLINUX_LIB=1
export USE_HOST_DRIVERS=1
export DEPLOY_GTK=1
export DEPLOY_LOCALE=1
export DEBLOAT_LOCALE=1
export STRACE_MODE="${STRACE_MODE:-0}"

"${SHARUN_SCRIPT}" /usr/bin/seemux /usr/bin/seemux-tmux-shim
"${SHARUN_SCRIPT}" --make-appimage

# Smoke-test the produced AppImage
"${OUTPATH}/${OUTNAME}" --appimage-extract-and-run --help >/dev/null

ls -lh "${OUTPATH}/${OUTNAME}"

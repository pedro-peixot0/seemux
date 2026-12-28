#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PREFIX="${PREFIX:-$HOME/.local}"

BIN_DIR="${PREFIX}/bin"
LIB_DIR="${PREFIX}/lib"
APP_DIR="${PREFIX}/share/applications"
ICON_BASE="${PREFIX}/share/icons/hicolor"

install -Dm755 "${SCRIPT_DIR}/bin/seemux" "${BIN_DIR}/seemux"
install -Dm755 "${SCRIPT_DIR}/bin/seemux-tmux-shim" "${BIN_DIR}/seemux-tmux-shim"

if [[ -f "${SCRIPT_DIR}/lib/libgtk4-layer-shell.so.0" ]]; then
    install -Dm755 "${SCRIPT_DIR}/lib/libgtk4-layer-shell.so.0" "${LIB_DIR}/libgtk4-layer-shell.so.0"
fi

if [[ -f "${SCRIPT_DIR}/share/applications/seemux.desktop" ]]; then
    mkdir -p "${APP_DIR}"
    sed "s|^Exec=.*|Exec=${BIN_DIR}/seemux|" \
        "${SCRIPT_DIR}/share/applications/seemux.desktop" \
        > "${APP_DIR}/seemux.desktop"
fi

for size in 48x48 128x128 256x256 512x512; do
    icon_src="${SCRIPT_DIR}/share/icons/hicolor/${size}/apps/seemux.png"
    if [[ -f "${icon_src}" ]]; then
        install -Dm644 "${icon_src}" "${ICON_BASE}/${size}/apps/seemux.png"
    fi
done

echo "Installed seemux to ${PREFIX}"
case ":${PATH}:" in
    *":${BIN_DIR}:"*) ;;
    *)
        echo "Note: ${BIN_DIR} is not in your PATH. Add it with:"
        echo "  export PATH=\"${BIN_DIR}:\$PATH\""
        ;;
esac

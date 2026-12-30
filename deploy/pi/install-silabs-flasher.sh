#!/usr/bin/env bash
# Installe universal-silabs-flasher (Nabu Casa, GPL-3.0, utilisé comme outil externe) dans un venv
# et télécharge le firmware RCP communautaire, après vérification de son empreinte.
# À exécuter en root : ssh pi@localux.local 'sudo bash -s' < deploy/pi/install-silabs-flasher.sh
# Ne flashe rien : voir deploy/pi/flash-rcp.sh.
set -euo pipefail

FLASHER_VERSION="${FLASHER_VERSION:-1.2.0}"
VENV=/opt/silabs-flasher
FW_DIR=$VENV/firmware
FW_NAME="zbdonglee_openthread_rcp_2.5.3.0_GitHub-1fceb225b_gsdk_2024.6.3_no_flow_460800.gbl"
FW_URL="https://github.com/darkxst/silabs-firmware-builder/releases/download/20250627/${FW_NAME}"
# Empreinte relevée dans l'API GitHub (champ `digest` de l'asset de la release 20250627).
FW_SHA256="c949a49bea6a989a1998e19d9dc9e34c1cd8438ed6722a1228169d539350cf4e"

apt-get install -y -qq python3-venv python3-pip >/dev/null
[ -x "$VENV/bin/python" ] || python3 -m venv "$VENV"
"$VENV/bin/pip" install --quiet --disable-pip-version-check "universal-silabs-flasher==${FLASHER_VERSION}"

install -d -m 0755 "$FW_DIR"
if [ ! -f "$FW_DIR/$FW_NAME" ]; then
    curl -fsSL -o "$FW_DIR/$FW_NAME.part" "$FW_URL"
    mv "$FW_DIR/$FW_NAME.part" "$FW_DIR/$FW_NAME"
fi
actual="$(sha256sum "$FW_DIR/$FW_NAME" | cut -d' ' -f1)"
if [ "$actual" != "$FW_SHA256" ]; then
    echo "empreinte SHA-256 du firmware invalide : $actual" >&2
    rm -f "$FW_DIR/$FW_NAME"
    exit 1
fi
echo "firmware vérifié : $FW_NAME ($actual)"
"$VENV/bin/universal-silabs-flasher" --help | head -3

#!/usr/bin/env bash
# Sonde puis flashe le firmware RCP OpenThread sur la ZBDongle-E (EFR32MG21), depuis le Pi.
# À exécuter en root, clé branchée :
#   ssh pi@localux.local 'sudo bash -s' < deploy/pi/flash-rcp.sh            # sonde seulement (lecture)
#   ssh pi@localux.local 'sudo FLASH=oui bash -s' < deploy/pi/flash-rcp.sh  # sonde puis flashe
# Le flash remplace le firmware de la clé (le chargeur d'amorçage Gecko n'est pas touché).
set -euo pipefail

VENV=/opt/silabs-flasher
FW="$VENV/firmware/zbdonglee_openthread_rcp_2.5.3.0_GitHub-1fceb225b_gsdk_2024.6.3_no_flow_460800.gbl"
FLASHER="$VENV/bin/universal-silabs-flasher"
[ -x "$FLASHER" ] && [ -f "$FW" ] || { echo "lancer deploy/pi/install-silabs-flasher.sh" >&2; exit 1; }

DEVICE="${DEVICE:-}"
if [ -z "$DEVICE" ]; then
    # Une seule clé série USB attendue ; sinon l'appelant précise DEVICE=/dev/serial/by-id/...
    mapfile -t found < <(ls /dev/serial/by-id/* 2>/dev/null || true)
    [ "${#found[@]}" -eq 1 ] || { echo "clé série introuvable ou ambiguë (${#found[@]}) : préciser DEVICE=" >&2; ls -l /dev/serial/by-id/ 2>&1 >&2; exit 1; }
    DEVICE="${found[0]}"
fi
echo "clé : $DEVICE -> $(readlink -f "$DEVICE")"

# Aucun autre programme ne doit tenir le port.
systemctl is-active --quiet otbr-agent && systemctl stop otbr-agent

echo "== sonde (lecture seule)"
"$FLASHER" --device "$DEVICE" --bootloader-reset rts_dtr \
    --probe-methods "bootloader:115200,ezsp:115200,ezsp:460800,spinel:460800,cpc:115200" probe || true

if [ "${FLASH:-non}" != "oui" ]; then
    echo "Sonde terminée. Pour flasher : relancer avec FLASH=oui."
    exit 0
fi

echo "== flash du RCP"
"$FLASHER" --device "$DEVICE" --bootloader-reset rts_dtr flash --firmware "$FW"
sleep 3
echo "== sonde après flash"
"$FLASHER" --device "$DEVICE" --probe-methods "spinel:460800" probe

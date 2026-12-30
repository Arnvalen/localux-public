#!/usr/bin/env bash
# Vérifie que le Pi ne peut PAS joindre les autres appareils du tailnet (NAS, serveurs) : chaque cible
# doit être injoignable. Les adresses sont passées en paramètre, jamais écrites dans le dépôt.
#   .\scripts\pi-run.ps1 deploy\pi\tailnet-isolation.sh -NoSudo -Env TARGETS=100.x.y.z:22,100.x.y.z:443
set -uo pipefail

if [ -z "${TARGETS:-}" ]; then
    echo "TARGETS manquant (hôte:port séparés par des virgules)." >&2
    exit 2
fi

reachable=0
IFS=',' read -r -a targets <<< "$TARGETS"
for target in "${targets[@]}"; do
    host="${target%:*}" port="${target##*:}"
    if timeout 4 bash -c "exec 3<>/dev/tcp/$host/$port" 2>/dev/null; then
        echo "JOIGNABLE    $target  (le Pi ne devrait pas l'atteindre)"
        reachable=1
    else
        echo "injoignable  $target"
    fi
done
exit "$reachable"

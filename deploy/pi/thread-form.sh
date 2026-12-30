#!/usr/bin/env bash
# Forme le réseau Thread de Localux sur l'OTBR local (une seule fois) et attend l'état « leader ».
# À exécuter en root, otbr-agent démarré et la clé RCP en place :
#   ssh pi@localux.local 'sudo bash -s' < deploy/pi/thread-form.sh
# La clé réseau et le jeu de données sont des secrets : ils restent dans /var/lib/thread et ne sont
# jamais affichés ici (seuls l'état, le canal, le PAN ID et le nom du réseau le sont).
set -euo pipefail

# ot-ctl termine ses lignes par CR LF : on retire les CR avant de comparer.
otc() { ot-ctl "$@" | tr -d '\r'; }

NETWORK_NAME="${NETWORK_NAME:-Localux}"
systemctl is-active --quiet otbr-agent || { echo "otbr-agent n'est pas démarré" >&2; exit 1; }

state="$(otc state | head -1)"
if [ "$state" = "disabled" ] && ! ot-ctl dataset active | grep -q 'Network Key'; then
    echo "== formation d'un nouveau réseau « $NETWORK_NAME »"
    ot-ctl dataset init new >/dev/null
    ot-ctl dataset networkname "$NETWORK_NAME" >/dev/null
    ot-ctl dataset commit active >/dev/null
fi
if [ "$state" = "disabled" ]; then
    ot-ctl ifconfig up >/dev/null
    ot-ctl thread start >/dev/null
fi

for _ in $(seq 1 60); do
    state="$(otc state | head -1)"
    [ "$state" = "leader" ] && break
    sleep 1
done
echo "état : $state"
otc channel | head -1 | sed 's/^/canal : /'
otc panid | head -1 | sed 's/^/PAN ID : /'
otc networkname | head -1 | sed 's/^/nom : /'
[ "$state" = "leader" ]

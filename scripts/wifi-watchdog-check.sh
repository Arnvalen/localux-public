#!/usr/bin/env bash
# Simulation des décisions du chien de garde Wi-Fi de deploy/pi/wifi-hardening.sh : les commandes système
# (journalctl, nmcli, ip, ping, rmmod, modprobe, systemctl) sont remplacées par des doublures. Bash (Git Bash sous Windows).
#   bash scripts/wifi-watchdog-check.sh
set -u
root=$(mktemp -d)
here=$(cd "$(dirname "$0")/.." && pwd)
sed -n "/<<'SCRIPT'/,/^SCRIPT$/p" "$here/deploy/pi/wifi-hardening.sh" | sed '1d;$d' > "$root/watchdog"
mkdir -p "$root/bin" "$root/run" "$root/state"
cat > "$root/bin/journalctl" <<'EOF'
#!/bin/sh
echo "journalctl $*" >> "$SIM_LOG"
i=0; while [ "$i" -lt "${SIM_ERRORS:-0}" ]; do echo "brcmf_proto_bcdc_msg failed w/status -110"; i=$((i+1)); done
EOF
cat > "$root/bin/nmcli" <<'EOF'
#!/bin/sh
echo "${SIM_STATE:-30 (disconnected)}"
EOF
# Routes par défaut (SIM_ROUTES, une par ligne) ; « dev wlan0 » dans la demande : celles de wlan0 seulement.
cat > "$root/bin/ip" <<'EOF'
#!/bin/sh
routes=$(printf '%b' "${SIM_ROUTES-default via 192.168.1.1 dev wlan0 proto dhcp metric 600}")
case "$*" in
    *"dev wlan0"*) printf '%s\n' "$routes" | grep ' dev wlan0 ' ;;
    *) printf '%s\n' "$routes" ;;
esac
EOF
# Box joignable par défaut ; SIM_PING=1 : muette.
cat > "$root/bin/ping" <<'EOF'
#!/bin/sh
echo "ping $*" >> "$SIM_LOG"
exit "${SIM_PING:-0}"
EOF
for c in rmmod modprobe systemctl sync sleep; do printf '#!/bin/sh\necho "%s $*" >> "$SIM_LOG"\n' "$c" > "$root/bin/$c"; done
chmod +x "$root"/bin/* "$root/watchdog"
export PATH="$root/bin:$PATH" LOCALUX_WATCHDOG_RUN="$root/run" LOCALUX_WATCHDOG_STATE="$root/state" SIM_LOG="$root/log"
now=$(date +%s)
fails=0
run() {  # nom, attendu (motif dans sortie+journal des doublures), puis variables
    local name=$1 expect=$2; shift 2
    : > "$SIM_LOG"
    out=$(env "$@" sh "$root/watchdog" 2>&1); all="$out $(tr '\n' ' ' < "$SIM_LOG")"
    if printf '%s' "$all" | grep -qE "$expect"; then echo "PASS  $name"; else echo "FAIL  $name -> $all"; fails=$((fails+1)); fi
}
reset() { rm -f "$root"/run/* "$root"/state/*; }

reset
ok='100 (connected)'
run "aucune erreur : rien" '^ journalctl' SIM_ERRORS=0 SIM_STATE="$ok"
run "2 erreurs : rien" '^ journalctl' SIM_ERRORS=2 SIM_STATE="$ok"
run "3 erreurs : rechargement du pilote" 'rechargement du pilote brcmfmac.*modprobe brcmfmac' SIM_ERRORS=3
[ -s "$root/run/wifi-watchdog-reload" ] && echo "PASS  rechargement en attente enregistré" || { echo "FAIL  rechargement non enregistré"; fails=$((fails+1)); }
run "rechargement récent, Wi-Fi absent : on attend" '^ $' SIM_ERRORS=50
run "Wi-Fi reconnecté : incident clos" 'Wi-Fi reconnecté' SIM_STATE='100 (connected)'
[ ! -e "$root/run/wifi-watchdog-reload" ] && echo "PASS  attente levée" || { echo "FAIL  attente non levée"; fails=$((fails+1)); }
since=$(cat "$root/run/wifi-watchdog-since")
run "après l'incident, erreurs comptées depuis la dernière action" "journalctl -k --since @$since" SIM_ERRORS=0 SIM_STATE="$ok"
run "nouveau blocage 8 min plus tard : nouveau rechargement" 'rechargement du pilote brcmfmac' SIM_ERRORS=10

reset; echo $((now - 70)) > "$root/run/wifi-watchdog-reload"
run "une erreur isolée pendant le rechargement : incident clos (cas réel)" 'Wi-Fi reconnecté' SIM_STATE='100 (connected)' SIM_ERRORS=1
since=$(grep -o 'since @[0-9]*' "$SIM_LOG" | head -n 1 | cut -c8-)
[ "$since" = $((now - 60)) ] && echo "PASS  erreurs comptées 10 s après le rechargement" || { echo "FAIL  début du comptage : $since"; fails=$((fails+1)); }
reset; echo $((now - 60)) > "$root/run/wifi-watchdog-reload"
run "connecté selon NetworkManager mais puce rebloquée : incident non clos" '^ ping [^ ].* journalctl' SIM_STATE='100 (connected)' SIM_ERRORS=5
[ -e "$root/run/wifi-watchdog-reload" ] && echo "PASS  attente maintenue" || { echo "FAIL  attente levée à tort"; fails=$((fails+1)); }
reset; echo $((now - 200)) > "$root/run/wifi-watchdog-reload"
run "puce rebloquée 3 min après le rechargement (cas réel) : redémarrage du Pi" 'systemctl reboot' SIM_STATE='100 (connected)' SIM_ERRORS=5

reset; echo $((now - 200)) > "$root/run/wifi-watchdog-reload"
run "Wi-Fi absent 3 min après le rechargement : redémarrage du Pi" 'redémarrage du Pi.*systemctl reboot' SIM_ERRORS=0
[ -s "$root/state/wifi-watchdog-reboot" ] && echo "PASS  heure du redémarrage gardée" || { echo "FAIL  heure du redémarrage non gardée"; fails=$((fails+1)); }

reset; echo $((now - 200)) > "$root/run/wifi-watchdog-reload"; echo $((now - 600)) > "$root/state/wifi-watchdog-reboot"
run "déjà redémarré il y a 10 min : nouveau rechargement, pas de redémarrage" 'nouveau rechargement.*modprobe brcmfmac' SIM_ERRORS=0
if grep -q reboot "$SIM_LOG"; then echo "FAIL  redémarrage malgré la limite"; fails=$((fails+1)); else echo "PASS  aucune commande de redémarrage"; fi

reset; echo $((now - 200)) > "$root/run/wifi-watchdog-reload"; echo $((now - 4000)) > "$root/state/wifi-watchdog-reboot"
run "dernier redémarrage il y a plus d'une heure : redémarrage permis" 'systemctl reboot' SIM_ERRORS=0

# Perte de connexion sans erreur de la puce (panne réelle).
check() {  # nom, condition (test shell)
    if eval "$2"; then echo "PASS  $1"; else echo "FAIL  $1"; fails=$((fails+1)); fi
}
reset
run "Wi-Fi connecté, box joignable : rien" '^ journalctl.*ping -c 2 -W 2 -I wlan0 192.168.1.1' SIM_STATE="$ok"
check "aucune perte notée" '[ ! -e "$root/run/wifi-watchdog-offline" ]'
run "box muette : perte notée" 'box muette : rechargement du pilote si cela dure 5 min' SIM_STATE="$ok" SIM_PING=1
check "heure de la perte gardée" '[ -s "$root/run/wifi-watchdog-offline" ]'
echo $((now - 120)) > "$root/run/wifi-watchdog-offline"
run "box muette depuis 2 min : on attend" '^ journalctl' SIM_STATE="$ok" SIM_PING=1
check "pilote non rechargé avant 5 min" '! grep -q modprobe "$SIM_LOG"'
echo $((now - 300)) > "$root/run/wifi-watchdog-offline"
run "box muette depuis 5 min : rechargement du pilote" 'depuis 5 min : rechargement du pilote brcmfmac.*modprobe brcmfmac' SIM_STATE="$ok" SIM_PING=1
check "rechargement en attente, perte effacée" '[ -s "$root/run/wifi-watchdog-reload" ] && [ ! -e "$root/run/wifi-watchdog-offline" ]'
echo $((now - 200)) > "$root/run/wifi-watchdog-reload"
run "box toujours muette 3 min après le rechargement : redémarrage du Pi" 'redémarrage du Pi.*systemctl reboot' SIM_STATE="$ok" SIM_PING=1

reset; echo $((now - 400)) > "$root/run/wifi-watchdog-offline"
run "Wi-Fi déconnecté depuis 6 min (cas réel) : rechargement du pilote" 'depuis 6 min : rechargement du pilote brcmfmac' SIM_ERRORS=0
echo $((now - 60)) > "$root/run/wifi-watchdog-reload"
run "Wi-Fi et box revenus après le rechargement : incident clos" 'Wi-Fi reconnecté' SIM_STATE="$ok"
check "attente levée" '[ ! -e "$root/run/wifi-watchdog-reload" ]'

reset; echo $((now - 120)) > "$root/run/wifi-watchdog-offline"
run "box revenue avant 5 min : rien" '^ journalctl' SIM_STATE="$ok"
check "perte effacée" '[ ! -e "$root/run/wifi-watchdog-offline" ]'

reset
eth='default via 192.168.1.1 dev eth0 proto dhcp metric 100'
run "câble Ethernet branché, Wi-Fi absent : rien" '^ journalctl' SIM_ROUTES="$eth"
run "câble Ethernet branché, une minute plus tard : rien" '^ journalctl' SIM_ROUTES="$eth"
check "Wi-Fi non surveillé" '[ ! -e "$root/run/wifi-watchdog-offline" ] && ! grep -q ping "$SIM_LOG"'
run "Wi-Fi connecté sans route par défaut : perte notée" 'box muette' SIM_STATE="$ok" SIM_ROUTES=''

rm -rf "$root"
echo "$fails échec(s)"
exit "$fails"

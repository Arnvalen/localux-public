#!/usr/bin/env bash
# État du Pi après une coupure de courant ou un redémarrage : chaque contrôle est PASS ou FAIL. Lecture seule ;
# le jeton est lu sur place pour interroger l'API et n'est jamais affiché.
#   .\scripts\pi-run.ps1 deploy\pi\health-check.sh
set -uo pipefail

fails=0
check() {  # libellé, résultat (0 = PASS), détail
    if [ "$2" = 0 ]; then printf 'PASS  %s' "$1"; else printf 'FAIL  %s' "$1"; fails=$((fails + 1)); fi
    [ -n "${3:-}" ] && printf ' — %s' "$3"
    printf '\n'
}

echo "Démarrage : $(uptime -s) ($(uptime -p))"
for s in localux otbr-agent tailscaled localux-wifi-watchdog.timer; do
    if [ "$(systemctl is-enabled "$s" 2>/dev/null)" = enabled ]; then
        systemctl is-active --quiet "$s"; check "service $s actif" $? "$(systemctl is-active "$s")"
    fi
done
[ -e /run/systemd/timesync/synchronized ]; check "heure synchronisée" $?

curl -fsS --max-time 5 --cacert /var/lib/localux/tls/ca.crt https://localhost:8443/api/health >/dev/null 2>&1
check "API de Localux" $?
# Jeton passé par l'entrée standard, jamais en argument (visible dans la liste des processus).
devices=$( { printf 'Authorization: Bearer '; cat /etc/localux/token 2>/dev/null; } |
    curl -fsS --max-time 5 --cacert /var/lib/localux/tls/ca.crt -H @- https://localhost:8443/api/devices 2>/dev/null || true)
total=$(printf '%s' "$devices" | grep -o '"availability":"[a-z]*"' | wc -l)
connected=$(printf '%s' "$devices" | grep -o '"availability":"connected"' | wc -l)
[ "$total" -gt 0 ] && [ "$connected" = "$total" ]; check "lampes connectées" $? "$connected sur $total"

runuser -u localux -- /opt/localux/bin/localux db-check --data-dir /var/lib/localux >/dev/null 2>&1
check "base de données intègre" $?

state=$(ot-ctl state 2>/dev/null | head -n 1 | tr -dc 'a-z')
case "$state" in leader|router) r=0 ;; *) r=1 ;; esac; check "réseau Thread" $r "$state"

fs=$(journalctl -k -b --no-pager -o cat 2>/dev/null | grep -ciE 'EXT4-fs (error|warning)|I/O error|mmc[0-9].*(error|timeout)' || true)
[ "$fs" = 0 ]; check "aucune erreur de la carte SD ni du système de fichiers depuis le démarrage" $? "$fs ligne(s)"
recovered=$(journalctl -k -b --no-pager -o cat 2>/dev/null | grep -ciE 'recovery complete|orphan' || true)
echo "INFO  récupération du journal ext4 au démarrage : $recovered ligne(s) (normal après une coupure)"
echo "INFO  alimentation : $(vcgencmd get_throttled 2>/dev/null)"
echo "INFO  mémoire : $(free -m | awk '/^Mem:/ {print $3 " Mo utilisés sur " $2}')"
echo "$fails échec(s)"
exit "$fails"

#!/usr/bin/env bash
# Fiabilise le Wi-Fi intégré du Pi 3B (puce Broadcom, pilote brcmfmac). Son micrologiciel peut se bloquer
# (« brcmf_proto_bcdc_msg failed w/status -110 » toutes les 6 s) jusqu'à une coupure de courant :
#  1. économie d'énergie Wi-Fi désactivée pour toutes les connexions NetworkManager (remède usuel) ;
#  2. chien de garde lancé chaque minute : sur ces erreurs, il recharge le pilote (efficace sur un vrai
#     blocage) ; si le Wi-Fi n'est pas revenu 3 min après, il redémarre le Pi, au plus une fois
#     par heure ;
#  3. le même chien de garde traite une perte de connexion sans erreur de la puce (Pi en marche
#     mais sans réseau) : Wi-Fi déconnecté ou box muette au ping depuis 5 min, il recharge
#     le pilote, puis suit la même règle. Une box éteinte longtemps fait donc recharger le pilote toutes les
#     3 min et redémarrer le Pi au plus une fois par heure, sans effet sur les lampes. Rien ne se passe si une
#     autre interface (câble Ethernet) donne l'accès au réseau.
# Idempotent, aucun secret. .\scripts\pi-run.ps1 deploy\pi\wifi-hardening.sh
# Retour arrière : systemctl disable --now localux-wifi-watchdog.timer, puis supprimer les fichiers écrits ici
# et lancer « nmcli general reload conf ».
set -euo pipefail

install -d -m 0755 /etc/NetworkManager/conf.d /usr/local/sbin

cat > /etc/NetworkManager/conf.d/60-localux-wifi-powersave.conf <<'CONF'
# Localux : économie d'énergie Wi-Fi désactivée (2 = disable) pour toutes les connexions, y compris celles
# ajoutées plus tard. Elle favorise les blocages de la puce Wi-Fi du Pi 3B.
[connection]
wifi.powersave = 2
CONF

cat > /usr/local/sbin/localux-wifi-watchdog <<'SCRIPT'
#!/bin/sh
# Chien de garde de la puce Wi-Fi (deploy/pi/wifi-hardening.sh), lancé chaque minute par
# localux-wifi-watchdog.timer :
#  - au moins 3 erreurs de la puce depuis la dernière action : rechargement du pilote ;
#  - sinon, Wi-Fi déconnecté ou box (passerelle de wlan0) muette au ping depuis 5 min, sans autre accès au
#    réseau : rechargement du pilote ;
#  - Wi-Fi reconnecté ensuite et box joignable, sans nouvelle erreur : incident clos ;
#  - Wi-Fi absent ou puce rebloquée 3 min après le rechargement : redémarrage du Pi, au plus une fois par heure
#    (heure du dernier redémarrage gardée sur la carte SD) ; sinon, nouveau rechargement.
# Les répertoires sont modifiables pour les tests (LOCALUX_WATCHDOG_RUN, LOCALUX_WATCHDOG_STATE).
set -eu
RUN_DIR=${LOCALUX_WATCHDOG_RUN:-/run/localux}
STATE_DIR=${LOCALUX_WATCHDOG_STATE:-/var/lib/localux-wifi-watchdog}
PENDING=$RUN_DIR/wifi-watchdog-reload   # heure du rechargement en attente de reconnexion
SINCE=$RUN_DIR/wifi-watchdog-since      # erreurs comptées après cette heure (dernière action)
OFFLINE=$RUN_DIR/wifi-watchdog-offline  # première minute sans réseau (perte de connexion)
REBOOTED=$STATE_DIR/wifi-watchdog-reboot
PATTERN='brcmf_proto_bcdc_msg failed'
now=$(date +%s)

connected() {
    [ "$(nmcli -t -g GENERAL.STATE device show wlan0 2>/dev/null | cut -d' ' -f1)" = 100 ]
}

# Wi-Fi connecté et box (passerelle par défaut de wlan0) qui répond au ping.
online() {
    connected || return 1
    gateway=$(ip -4 route show default dev wlan0 2>/dev/null | awk '{ print $3; exit }')
    [ -n "$gateway" ] && ping -c 2 -W 2 -I wlan0 "$gateway" >/dev/null 2>&1
}

# Accès au réseau par une autre interface (câble Ethernet) : le Wi-Fi n'est alors pas surveillé.
other_route() {
    ip -4 route show default 2>/dev/null | grep -v ' dev wlan0 ' | grep -q .
}

errors_since() {
    journalctl -k --since "@$1" -o cat --no-pager 2>/dev/null | grep -c "$PATTERN" || true
}

reload_driver() {
    echo "$now" > "$PENDING"
    echo "$now" > "$SINCE"
    for m in brcmfmac_cyw brcmfmac_wcc brcmfmac; do
        if [ -d "/sys/module/$m" ]; then rmmod "$m" || true; fi
    done
    sleep 2
    modprobe brcmfmac || true
}

install -d -m 0755 "$RUN_DIR"
pending=$(cat "$PENDING" 2>/dev/null || echo 0)
if [ "$pending" -gt 0 ]; then
    # NetworkManager peut se dire connecté alors que la puce s'est rebloquée : on exige aussi l'absence de
    # nouveau blocage (3 erreurs), hors des 10 s du rechargement où l'ancien pilote en laisse passer une.
    if online && [ "$(errors_since $((pending + 10)))" -lt 3 ]; then
        echo "Wi-Fi reconnecté $((now - pending)) s après le rechargement du pilote"
        rm -f "$PENDING" "$OFFLINE"
        exit 0
    fi
    [ $((now - pending)) -ge 180 ] || exit 0
    last=$(cat "$REBOOTED" 2>/dev/null || echo 0)
    if [ $((now - last)) -ge 3600 ]; then
        echo "Wi-Fi toujours absent ou puce rebloquée 3 min après le rechargement du pilote : redémarrage du Pi"
        install -d -m 0755 "$STATE_DIR"
        echo "$now" > "$REBOOTED"
        sync
        systemctl reboot
    else
        echo "Wi-Fi toujours absent, Pi déjà redémarré il y a moins d'une heure : nouveau rechargement du pilote"
        reload_driver
    fi
    exit 0
fi

since=$((now - 90))
floor=$(cat "$SINCE" 2>/dev/null || echo 0)
[ "$floor" -le "$since" ] || since=$floor
errors=$(errors_since "$since")
if [ "$errors" -ge 3 ]; then
    echo "puce Wi-Fi bloquée ($errors erreurs) : rechargement du pilote brcmfmac"
    rm -f "$OFFLINE"
    reload_driver
    exit 0
fi

# Perte de connexion sans erreur de la puce.
if other_route || online; then
    rm -f "$OFFLINE"
    exit 0
fi
lost=$(cat "$OFFLINE" 2>/dev/null || echo 0)
if [ "$lost" -eq 0 ]; then
    echo "$now" > "$OFFLINE"
    echo "Wi-Fi déconnecté ou box muette : rechargement du pilote si cela dure 5 min"
    exit 0
fi
[ $((now - lost)) -ge 300 ] || exit 0
echo "Wi-Fi déconnecté ou box muette depuis $(((now - lost) / 60)) min : rechargement du pilote brcmfmac"
rm -f "$OFFLINE"
reload_driver
SCRIPT
chmod 0755 /usr/local/sbin/localux-wifi-watchdog

cat > /etc/systemd/system/localux-wifi-watchdog.service <<'UNIT'
[Unit]
Description=Chien de garde de la puce Wi-Fi (Localux)

[Service]
Type=oneshot
ExecStart=/usr/local/sbin/localux-wifi-watchdog
UNIT

cat > /etc/systemd/system/localux-wifi-watchdog.timer <<'UNIT'
[Unit]
Description=Chien de garde de la puce Wi-Fi (Localux), chaque minute

[Timer]
OnBootSec=2min
OnUnitActiveSec=1min
AccuracySec=5s

[Install]
WantedBy=timers.target
UNIT

systemctl daemon-reload
systemctl enable --now localux-wifi-watchdog.timer
nmcli general reload conf
# La configuration de NetworkManager vaut à la prochaine connexion ; on l'applique tout de suite sans couper le Wi-Fi.
if [ -d /sys/class/net/wlan0 ]; then
    /usr/sbin/iw dev wlan0 set power_save off
    echo "wlan0 : $(/usr/sbin/iw dev wlan0 get power_save)"
fi
echo "chien de garde : $(systemctl is-active localux-wifi-watchdog.timer), $(systemctl is-enabled localux-wifi-watchdog.timer)"

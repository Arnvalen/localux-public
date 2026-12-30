#!/usr/bin/env bash
# Relevé du réseau, de la mémoire et des services du Pi, à comparer avant et après Tailscale.
# Aucun secret : ni jeton, ni jeu de données Thread (les routes de wpan0 sont seulement comptées),
# ni liste des appareils du tailnet ; DNS et pare-feu sous forme d'empreintes.
#   .\scripts\pi-run.ps1 deploy\pi\net-snapshot.sh
set -uo pipefail

section() { printf '\n== %s\n' "$1"; }
rss() {
    local pid
    pid="$(systemctl show -p MainPID --value "$1" 2>/dev/null)"
    if [ -n "$pid" ] && [ "$pid" != 0 ] && [ -r "/proc/$pid/status" ]; then
        awk -v s="$1" '/VmRSS/ {r = $2} /VmHWM/ {h = $2} END {printf "%-16s RSS %d Mo, pic %d Mo\n", s, r / 1024, h / 1024}' "/proc/$pid/status"
    else
        printf '%-16s arrêté\n' "$1"
    fi
}

section "Système"
# shellcheck source=/dev/null
. /etc/os-release
echo "$PRETTY_NAME ($ID $VERSION_CODENAME), noyau $(uname -r)"
uptime -p

section "Mémoire"
free -m
for s in localux tailscaled otbr-agent matterjs-server; do rss "$s"; done

section "Services (actif, au démarrage)"
for s in localux tailscaled otbr-agent otbr-firewall matterjs-server ssh systemd-timesyncd; do
    printf '%-18s %-10s %s\n' "$s" "$(systemctl is-active "$s" 2>/dev/null | head -n 1)" "$(systemctl is-enabled "$s" 2>/dev/null | head -n 1)"
done

section "Heure"
if [ -e /run/systemd/timesync/synchronized ]; then echo "synchronisée"; else echo "NON synchronisée"; fi

section "DNS"
ls -l /etc/resolv.conf
sha256sum /etc/resolv.conf

section "Routes"
echo "-- IPv4 (table principale)"; ip route
echo "-- IPv6 hors wpan0 et lien local"; ip -6 route | grep -v -e 'dev wpan0' -e '^fe80' -e '^multicast'
echo "-- IPv6 vers wpan0 : $(ip -6 route | grep -c 'dev wpan0') route(s)"
echo "-- Règles"; ip rule
echo "-- Route suivie par l'OTBR : $(ip -o route show default 2>/dev/null | awk '{for (i = 1; i < NF; i++) if ($i == "dev") { print $(i + 1); exit }}')"

section "Transfert"
sysctl net.ipv4.ip_forward net.ipv6.conf.all.forwarding

section "Pare-feu"
echo "Tables : $(nft list tables 2>/dev/null | tr '\n' ' ')"
echo "Empreinte du jeu de règles : $(nft list ruleset 2>/dev/null | sha256sum | cut -c1-16)"

section "Ports TCP à l'écoute"
ss -ltnH | awk '{print $4}' | sort -u | tr '\n' ' '; echo

section "Tailscale"
if command -v tailscale >/dev/null; then
    echo "version $(tailscale version | head -n 1)"
    if tailscale status >/dev/null 2>&1; then echo "connecté au tailnet"; else echo "non connecté"; fi
else
    echo "non installé"
fi

section "Clé d'hôte SSH"
ssh-keygen -lf /etc/ssh/ssh_host_ed25519_key.pub

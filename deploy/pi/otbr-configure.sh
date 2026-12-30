#!/usr/bin/env bash
# Adapte l'OTBR installé à Localux : interface d'infrastructure choisie au démarrage (Ethernet ou Wi-Fi),
# radio = clé RCP USB, démarrage seulement si une clé série USB est branchée.
# À exécuter en root après install-otbr.sh : .\scripts\pi-run.ps1 deploy\pi\otbr-configure.sh
set -euo pipefail

install -d -m 0755 /usr/local/sbin /etc/localux

cat > /usr/local/sbin/localux-otbr-env <<'SCRIPT'
#!/bin/sh
# Écrit les options d'otbr-agent : interface d'infrastructure = interface de la route par défaut
# (Ethernet ou Wi-Fi), radio = clé RCP en 460800 bauds sans contrôle de flux.
# /etc/localux/otbr-radio (une ligne : chemin du port série) force la clé si plusieurs sont branchées.
set -eu
BAUD=460800
iface="$(ip -o route show default 2>/dev/null | awk '{for (i = 1; i < NF; i++) if ($i == "dev") { print $(i + 1); exit }}')"
[ -n "$iface" ] || iface="$(ip -o -6 route show default 2>/dev/null | awk '{for (i = 1; i < NF; i++) if ($i == "dev") { print $(i + 1); exit }}')"
[ -n "$iface" ] || iface=eth0
if [ -r /etc/localux/otbr-radio ]; then
    dev="$(head -n 1 /etc/localux/otbr-radio)"
else
    dev="$(ls /dev/serial/by-id/* 2>/dev/null | head -n 1 || true)"
fi
[ -n "$dev" ] || { echo "aucune clé RCP série USB trouvée" >&2; exit 1; }
install -d -m 0755 /run/localux
printf 'OTBR_AGENT_OPTS="-I wpan0 -B %s spinel+hdlc+uart://%s?uart-baudrate=%s trel://%s"\n' "$iface" "$dev" "$BAUD" "$iface" > /run/localux/otbr-agent.env
printf '%s\n' "$iface" > /run/localux/otbr-infra-if
SCRIPT
chmod 0755 /usr/local/sbin/localux-otbr-env

# L'installation native de l'OTBR ne livre qu'un script SysV (unité générée en Type=forking, sans redémarrage
# automatique) : on le remplace par une unité systemd native.
cat > /etc/systemd/system/otbr-agent.service <<'UNIT'
[Unit]
Description=OpenThread Border Router Agent (Localux)
Documentation=https://openthread.io/guides/border-router
ConditionPathExists=/usr/sbin/otbr-agent
# Pas de clé série USB branchée : l'unité est simplement ignorée (ni boucle de redémarrage, ni bruit dans les logs).
ConditionDirectoryNotEmpty=/dev/serial/by-id
Requires=dbus.socket
After=dbus.socket network-online.target otbr-firewall.service
Wants=network-online.target

[Service]
ExecStartPre=/usr/local/sbin/localux-otbr-env
EnvironmentFile=-/run/localux/otbr-agent.env
ExecStart=/usr/sbin/otbr-agent $OTBR_AGENT_OPTS
KillMode=mixed
Restart=on-failure
RestartSec=1
RestartPreventExitStatus=SIGKILL
NoNewPrivileges=true
ProtectHome=true
PrivateTmp=true

[Install]
WantedBy=multi-user.target
UNIT
update-rc.d -f otbr-agent remove >/dev/null 2>&1 || true

# Quand la route par défaut change d'interface (câble branché ou débranché, Wi-Fi), l'agent est relancé sur la bonne.
install -d -m 0755 /etc/NetworkManager/dispatcher.d
cat > /etc/NetworkManager/dispatcher.d/90-localux-otbr <<'DISPATCH'
#!/bin/sh
# Relance otbr-agent si l'interface de la route par défaut n'est plus celle qu'il utilise.
case "$2" in up|down|dhcp4-change) ;; *) exit 0 ;; esac
[ -f /run/localux/otbr-infra-if ] || exit 0
systemctl is-active --quiet otbr-agent || exit 0
now="$(ip -o route show default 2>/dev/null | awk '{for (i = 1; i < NF; i++) if ($i == "dev") { print $(i + 1); exit }}')"
[ -n "$now" ] || exit 0
[ "$now" = "$(cat /run/localux/otbr-infra-if)" ] || systemctl restart otbr-agent
DISPATCH
chmod 0755 /etc/NetworkManager/dispatcher.d/90-localux-otbr

# L'IPv4 n'est pas routée (pas de NAT64) : seul le transfert IPv6 est nécessaire à l'OTBR.
if [ -f /etc/sysctl.d/60-otbr-ip-forward.conf ]; then
    printf 'net.ipv6.conf.all.forwarding = 1\nnet.ipv4.ip_forward = 0\n' > /etc/sysctl.d/60-otbr-ip-forward.conf
    sysctl -q -w net.ipv4.ip_forward=0
fi

systemctl daemon-reload
systemctl enable otbr-agent >/dev/null 2>&1 || true
echo "otbr-agent configuré ; état : $(systemctl is-enabled otbr-agent) / $(systemctl is-active otbr-agent || true)"

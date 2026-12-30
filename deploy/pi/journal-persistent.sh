#!/usr/bin/env bash
# Garde le journal système sur la carte SD. Raspberry Pi OS le garde en mémoire seulement
# (/usr/lib/systemd/journald.conf.d/40-rpi-volatile-storage.conf) : un redémarrage l'efface, avec la
# cause d'une éventuelle panne. Taille plafonnée à 50 Mo (les plus anciennes entrées partent
# d'abord). Ce fichier, numéroté après celui de Raspberry Pi OS, l'emporte sur lui.
# Idempotent, aucun secret. .\scripts\pi-run.ps1 deploy\pi\journal-persistent.sh
# Retour arrière : supprimer /etc/systemd/journald.conf.d/60-localux-persistent.conf, puis
# « systemctl restart systemd-journald » ; le journal repart en mémoire, l'ancien reste dans /var/log/journal.
set -euo pipefail

install -d -m 0755 /etc/systemd/journald.conf.d
cat > /etc/systemd/journald.conf.d/60-localux-persistent.conf <<'CONF'
# Localux : journal gardé sur la carte SD pour comprendre une panne après un redémarrage.
[Journal]
Storage=persistent
SystemMaxUse=50M
CONF

install -d -m 2755 -g systemd-journal /var/log/journal
systemd-tmpfiles --create --prefix /var/log/journal
systemctl restart systemd-journald
# Le journal du démarrage en cours, encore en mémoire, rejoint la carte SD.
journalctl --flush

if ls /var/log/journal/*/system.journal >/dev/null 2>&1; then
    echo "journal sur la carte SD : $(journalctl --disk-usage)"
else
    echo "journal toujours en mémoire : réglage non pris en compte" >&2
    exit 1
fi

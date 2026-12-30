#!/usr/bin/env bash
# Installe Tailscale depuis son dépôt officiel (Debian Trixie, arm64), SANS connecter le Pi au tailnet :
# la connexion se fait à la main (sudo tailscale up …, voir docs/DEPLOY.md). Idempotent,
# aucun secret.
#   .\scripts\pi-run.ps1 deploy\pi\install-tailscale.sh
set -euo pipefail

# shellcheck source=/dev/null
. /etc/os-release
if [ "${ID:-}" != debian ] || [ "${VERSION_CODENAME:-}" != trixie ]; then
    echo "Système inattendu (${ID:-?} ${VERSION_CODENAME:-?}) : ce script vise Debian Trixie (Raspberry Pi OS 64 bits)." >&2
    exit 1
fi

# Adresses publiées sur https://pkgs.tailscale.com/stable/ (section Debian Trixie).
base=https://pkgs.tailscale.com/stable/debian/trixie
keyring=/usr/share/keyrings/tailscale-archive-keyring.gpg
list=/etc/apt/sources.list.d/tailscale.list

mkdir -p --mode=0755 /usr/share/keyrings
if [ ! -s "$keyring" ]; then
    curl -fsSL "$base.noarmor.gpg" -o "$keyring.tmp"
    mv "$keyring.tmp" "$keyring"
fi
if [ ! -s "$list" ]; then
    curl -fsSL "$base.tailscale-keyring.list" -o "$list.tmp"
    mv "$list.tmp" "$list"
fi
echo "Dépôt : $(grep -v '^#' "$list")"

apt-get update -qq
DEBIAN_FRONTEND=noninteractive apt-get install -y -qq tailscale
systemctl enable --now tailscaled

echo "Installé : tailscale $(tailscale version | head -n 1)"
# Options de connexion prévues (docs/DEPLOY.md) : vérifiées sur la version installée.
for flag in --accept-dns --advertise-tags; do
    if tailscale login --help 2>&1 | grep -q -- "$flag"; then
        echo "tailscale login $flag : disponible"
    else
        echo "tailscale login $flag : ABSENT, adapter la commande de connexion" >&2
    fi
done
if tailscale status >/dev/null 2>&1; then
    echo "État : connecté au tailnet"
else
    echo "État : non connecté (attendu avant « sudo tailscale login »)"
fi

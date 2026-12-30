#!/usr/bin/env bash
# Compile et installe OpenThread Border Router (ot-br-posix) sur le Pi, sans Docker.
# À exécuter en tant qu'utilisateur d'administration (sudo sans mot de passe), PAS en root :
#   scp deploy/pi/install-otbr.sh pi@localux.local:
#   ssh pi@localux.local 'nohup ./install-otbr.sh > otbr-install.log 2>&1 < /dev/null & disown'
# (le script doit être copié : en arrière-plan, l'entrée standard d'ssh est vide.)
# La compilation dure longtemps sur un Pi 3B : suivre ~/otbr-install.log.
#
# Choix : pas d'interface web, pas d'API REST (sinon port ouvert sans authentification),
# pas de NAT64 (les ampoules n'ont pas besoin d'IPv4), mDNS intégré à OpenThread (pas d'Avahi pour l'OTBR),
# NetworkManager conservé. Le service est installé mais démarre seulement quand la clé existe
# (voir deploy/pi/otbr-configure.sh).
set -euo pipefail

OTBR_TAG="${OTBR_TAG:-v2026.10.0}"
INFRA_IF_NAME="${INFRA_IF_NAME:-eth0}"
JOBS="${JOBS:-2}"     # 1 Gio de RAM : au plus 2 compilations C++ en parallèle

sudo apt-get update -qq
# Équivalent de script/bootstrap sans bind9 (inutile sans NAT64) ni avahi (mDNS intégré).
sudo DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends \
    git wget iproute2 iputils-ping libreadline-dev libncurses-dev build-essential ninja-build cmake \
    rsyslog dbus libdbus-1-dev iptables ipset libjsoncpp-dev libnetfilter-queue1 libnetfilter-queue-dev \
    libnftnl-dev libmnl-dev libprotobuf-dev protobuf-compiler

mkdir -p "$HOME/src"
cd "$HOME/src"
if [ ! -d ot-br-posix ]; then
    git clone --recursive --depth=1 --branch "$OTBR_TAG" https://github.com/openthread/ot-br-posix
fi
cd ot-br-posix
echo "ot-br-posix : $(git describe --tags --always) $(git rev-parse HEAD)"

# `ninja` sans option lancerait nproc+2 compilations : on borne le parallélisme.
mkdir -p "$HOME/shim"
printf '#!/bin/sh\nexec /usr/bin/ninja -j%s "$@"\n' "$JOBS" > "$HOME/shim/ninja"
chmod +x "$HOME/shim/ninja"
export PATH="$HOME/shim:$PATH"

INFRA_IF_NAME="$INFRA_IF_NAME" WEB_GUI=0 REST_API=0 NAT64=0 ./script/setup
echo "OTBR installé : $(command -v otbr-agent) / $(command -v ot-ctl)"

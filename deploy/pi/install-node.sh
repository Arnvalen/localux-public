#!/usr/bin/env bash
# Installe Node.js (binaire officiel nodejs.org) sous /opt, sans toucher au Node de Debian.
# À exécuter en root sur le Pi : ssh pi@localux.local 'sudo bash -s' < deploy/pi/install-node.sh
# Version : NODE_VERSION=v24.22.2 (LTS « Krypton ») ; matter-server exige Node >= 22.13.
set -euo pipefail

NODE_VERSION="${NODE_VERSION:-v24.22.2}"
ARCH="linux-arm64"
BASE="https://nodejs.org/dist/${NODE_VERSION}"
NAME="node-${NODE_VERSION}-${ARCH}"
TARGET="/opt/${NAME}"

if [ -x "${TARGET}/bin/node" ]; then
    echo "déjà installé : $("${TARGET}/bin/node" --version)"
else
    work="$(mktemp -d)"
    trap 'rm -rf "$work"' EXIT
    curl -fsSL -o "$work/${NAME}.tar.xz" "${BASE}/${NAME}.tar.xz"
    curl -fsSL -o "$work/SHASUMS256.txt" "${BASE}/SHASUMS256.txt"
    expected="$(grep " ${NAME}.tar.xz\$" "$work/SHASUMS256.txt" | cut -d' ' -f1)"
    actual="$(sha256sum "$work/${NAME}.tar.xz" | cut -d' ' -f1)"
    if [ -z "$expected" ] || [ "$expected" != "$actual" ]; then
        echo "empreinte SHA-256 invalide pour ${NAME}.tar.xz (attendue : ${expected:-absente})" >&2
        exit 1
    fi
    echo "empreinte SHA-256 vérifiée : ${actual}"
    tar -C /opt -xJf "$work/${NAME}.tar.xz"
fi

ln -sfn "${TARGET}" /opt/node
echo "node : $(/opt/node/bin/node --version), npm : $(PATH=/opt/node/bin:$PATH /opt/node/bin/npm --version)"

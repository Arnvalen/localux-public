#!/usr/bin/env bash
# Installe matterjs-server (paquet npm `matter-server`) sur le Pi : outil de référence, et source des
# certificats racines publics de Matter (voir matter-trust.sh).
# À exécuter en root : ssh pi@localux.local 'sudo bash -s' < deploy/pi/install-matterjs-server.sh
# Prérequis : deploy/pi/install-node.sh. Le service n'est PAS activé ici (voir deploy/matterjs-server.service).
set -euo pipefail

VERSION="${MATTER_SERVER_VERSION:-1.5.5}"
PREFIX=/opt/matterjs-server
DATA=/var/lib/matterjs
NODE_BIN=/opt/node/bin

[ -x "$NODE_BIN/node" ] || { echo "Node absent : lancer deploy/pi/install-node.sh" >&2; exit 1; }

id matterjs >/dev/null 2>&1 || useradd --system --home-dir "$DATA" --shell /usr/sbin/nologin --groups bluetooth matterjs
install -d -m 0750 -o matterjs -g matterjs "$DATA"
install -d -m 0755 -o matterjs -g matterjs "$PREFIX"

# npm s'exécute sous le compte de service, jamais en root (les paquets peuvent lancer des scripts d'installation).
runuser -u matterjs -- env HOME="$DATA" PATH="$NODE_BIN:/usr/bin:/bin" \
    npm install --prefix "$PREFIX" --no-audit --no-fund --loglevel=error "matter-server@${VERSION}"

# Une fois installé, le code appartient à root : le service ne peut pas le modifier.
chown -R root:root "$PREFIX"
rm -rf "$DATA/.npm"

echo "installé : $(PATH=$NODE_BIN:$PATH "$NODE_BIN/node" -p "require('$PREFIX/node_modules/matter-server/package.json').version")"
du -sh "$PREFIX"

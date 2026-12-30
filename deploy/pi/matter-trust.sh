#!/usr/bin/env bash
# Prépare les certificats racines publics de l'attestation Matter pour matter-controller, à partir
# de l'instantané du registre DCL embarqué par matter.js (@matter/dcl-data, installé avec matterjs-server).
#   paa/ : racines PAA de production uniquement (kind = production) ;
#   cd/  : clés de signature des déclarations de certification de la CSA (CSA_Matter_CD_Signing_Key_*),
#          sans le certificat de test Chip-Test-CD-Cert.
# Indispensables pour appairer un appareil du commerce ; inutiles pour le piloter.
# À exécuter en root : ssh pi@localux.local 'sudo bash -s' < deploy/pi/matter-trust.sh
# Dossier : DIR (par défaut celui de Localux), propriétaire : OWNER (compte du service).
set -euo pipefail

SRC=/opt/matterjs-server/node_modules/@matter/dcl-data
DIR="${DIR:-/var/lib/localux/matter}"
OWNER="${OWNER:-localux}"
id "$OWNER" >/dev/null 2>&1 || OWNER=root
install -d -m 0700 -o "$OWNER" -g "$OWNER" "$DIR"
rm -rf "$DIR/paa" "$DIR/cd"
install -d -m 0700 "$DIR/paa" "$DIR/cd"

/opt/node/bin/node - "$SRC/data" "$DIR" <<'EOF'
const fs = require('fs');
const [src, dir] = process.argv.slice(2);
const rows = (f) => fs.readFileSync(`${src}/${f}`, 'utf8').trim().split('\n').map(JSON.parse);
let paa = 0, cd = 0;
for (const r of rows('paa-roots.jsonl')) {
  if (r.kind !== 'production') continue;
  fs.writeFileSync(`${dir}/paa/${r.subjectKeyId}.der`, Buffer.from(r.derHex, 'hex'));
  paa++;
}
for (const r of rows('cd-signers.jsonl')) {
  if (!r.subject.startsWith('CSA_Matter_CD_Signing_Key_')) continue;
  fs.writeFileSync(`${dir}/cd/${r.subjectKeyId}.der`, Buffer.from(r.derHex, 'hex'));
  cd++;
}
console.log(`racines PAA de production : ${paa} ; signataires CD de la CSA : ${cd}`);
EOF
chown -R "$OWNER:$OWNER" "$DIR/paa" "$DIR/cd"
grep -o '"version": *"[^"]*"' "$SRC/package.json" | sed 's/^/@matter\/dcl-data /'

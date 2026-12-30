#!/usr/bin/env bash
# Sauvegarde de Localux, service en marche :
#  - base SQLite : copie cohérente (localux db-snapshot, lancée avec l'utilisateur du service) ;
#  - reste de /var/lib/localux : CA et certificat TLS, magasin Matter (controller.bin, écrit de façon
#    atomique par matter-controller), descriptions des appareils ;
#  - /etc/localux : configuration et jeton ;
#  - /var/lib/thread : réglages de l'OTBR, plus le jeu de données Thread actif (ot-ctl).
# Propriétaires et droits conservés ; manifeste d'empreintes SHA-256 (vérifié par restore.sh).
# L'archive est SECRÈTE (clés, jeton, identifiants Matter et Thread) : droits 0600, propriétaire OWNER,
# à rapatrier puis supprimer (scripts/backup.ps1). Rien de secret n'est affiché.
#   .\scripts\pi-run.ps1 deploy\pi\backup.sh -Env OWNER=pi
set -euo pipefail

OWNER=${OWNER:-pi}
DATA=/var/lib/localux
home=$(getent passwd "$OWNER" | cut -d: -f6)
[ -n "$home" ] && [ -d "$home" ] || { echo "Utilisateur inconnu : $OWNER" >&2; exit 1; }
archive="$home/localux-sauvegarde-$(date +%Y%m%d-%H%M%S).tar.gz"

umask 077
work=$(mktemp -d /run/localux-backup.XXXXXX)
trap 'rm -rf "$work"' EXIT
tree="$work/arbre"
# Traversables (non listables) : l'utilisateur du service écrit la copie de la base dans l'arbre.
chmod 0711 "$work"
install -d -m 0711 "$tree" "$tree/var" "$tree/var/lib"

members="etc/localux var/lib/localux"
[ -d /var/lib/thread ] && members="$members var/lib/thread"
# shellcheck disable=SC2086
tar -C / --numeric-owner \
    --exclude=var/lib/localux/localux.db --exclude=var/lib/localux/localux.db-wal \
    --exclude=var/lib/localux/localux.db-shm \
    -cf - $members | tar -C "$tree" --numeric-owner -xpf -
runuser -u localux -- /opt/localux/bin/localux db-snapshot --data-dir "$DATA" \
    --out "$tree/var/lib/localux/localux.db"

meta="$tree/localux-sauvegarde"
install -d -m 0700 "$meta"
if command -v ot-ctl >/dev/null; then
    # ot-ctl termine ses lignes par un retour chariot.
    dataset=$(ot-ctl dataset active -x 2>/dev/null | head -n 1 | tr -d '\r ' || true)
    if printf '%s' "$dataset" | grep -Eq '^[0-9a-f]+$'; then
        printf '%s\n' "$dataset" > "$meta/thread-dataset.hex"
    fi
    unset dataset
fi
(cd "$tree" && find . -type f | sed 's#^\./##' | sort | xargs -r -d '\n' sha256sum) > "$work/empreintes"
{
    echo "# Localux : sauvegarde du $(date --iso-8601=seconds) sur $(hostname)"
    echo "# $(/opt/localux/bin/localux --version 2>/dev/null | head -n 1)"
    cat "$work/empreintes"
} > "$meta/manifeste.txt"

# Seulement ces dossiers, jamais leurs parents : une restauration ne touche ni /etc ni /var.
# shellcheck disable=SC2086
tar -C "$tree" --numeric-owner -czf "$archive.tmp" $members localux-sauvegarde
chown "$OWNER": "$archive.tmp"
chmod 0600 "$archive.tmp"
mv "$archive.tmp" "$archive"

echo "fichiers : $(wc -l < "$work/empreintes")"
echo "jeu de données Thread : $( [ -s "$meta/thread-dataset.hex" ] && echo inclus || echo absent)"
echo "ARCHIVE=$archive"
echo "TAILLE=$(stat -c %s "$archive")"
echo "SHA256=$(sha256sum "$archive" | cut -d' ' -f1)"

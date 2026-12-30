#!/usr/bin/env bash
# Restaure une sauvegarde faite par backup.sh (ARCHIVE = chemin de l'archive sur le Pi) :
#  1. extraction à part et vérification du manifeste d'empreintes : rien n'est touché s'il ne correspond pas ;
#  2. Localux (et l'OTBR si la sauvegarde contient ses réglages) arrêtés, état actuel mis de côté dans
#     /var/backups/localux (secret, root 0600) ;
#  3. /etc/localux, /var/lib/localux et /var/lib/thread remplacés, propriétaires et droits d'origine ;
#  4. services relancés ; si Localux ne répond pas en 60 s, l'état précédent est remis automatiquement.
# Aucun secret affiché.
#   .\scripts\pi-run.ps1 deploy\pi\restore.sh -Env ARCHIVE=/home/pi/localux-restauration/<archive>
set -euo pipefail

: "${ARCHIVE:?ARCHIVE manquant}"
[ -f "$ARCHIVE" ] || { echo "Archive introuvable : $ARCHIVE" >&2; exit 1; }
umask 077
work=$(mktemp -d /run/localux-restore.XXXXXX)
trap 'rm -rf "$work"' EXIT

tar -C "$work" --numeric-owner -xpzf "$ARCHIVE"
manifest="$work/localux-sauvegarde/manifeste.txt"
[ -f "$manifest" ] || { echo "Manifeste absent : ce n'est pas une sauvegarde de Localux." >&2; exit 1; }
if ! (cd "$work" && grep -v '^#' localux-sauvegarde/manifeste.txt | sha256sum -c --quiet -); then
    echo "Empreintes incorrectes : rien n'est restauré." >&2
    exit 1
fi
grep '^#' "$manifest"
echo "manifeste vérifié : $(grep -vc '^#' "$manifest") fichiers"

members="etc/localux var/lib/localux"
[ -d "$work/var/lib/thread" ] && members="$members var/lib/thread"

healthy() {
    local i
    for i in $(seq 1 60); do
        if curl -fsS --max-time 2 --cacert /var/lib/localux/tls/ca.crt https://localhost:8443/api/health >/dev/null 2>&1; then
            return 0
        fi
        sleep 1
    done
    return 1
}

# Remplace les dossiers par ceux de $1 (arbre extrait), sans toucher à leurs parents.
put_back() {
    local from=$1 m
    for m in $members; do
        rm -rf "/${m:?}"
        [ -e "$from/$m" ] || continue
        tar -C "$from" --numeric-owner -cf - "$m" | tar -C / --numeric-owner -xpf -
    done
}

thread=0
case " $members " in *" var/lib/thread "*) thread=1 ;; esac
systemctl stop localux
[ "$thread" = 1 ] && systemctl stop otbr-agent

install -d -m 0700 /var/backups/localux
before="/var/backups/localux/avant-restauration-$(date +%Y%m%d-%H%M%S).tar.gz"
existing=""
for m in $members; do [ -e "/$m" ] && existing="$existing $m"; done
# shellcheck disable=SC2086
tar -C / --numeric-owner -czf "$before" $existing
echo "état précédent mis de côté : $before"

put_back "$work"
[ "$thread" = 1 ] && systemctl start otbr-agent
systemctl start localux
if healthy; then
    echo "Localux répond après la restauration."
    exit 0
fi

echo "Localux ne répond pas : retour à l'état précédent." >&2
systemctl stop localux
[ "$thread" = 1 ] && systemctl stop otbr-agent
mkdir "$work/avant"
tar -C "$work/avant" --numeric-owner -xpzf "$before"
put_back "$work/avant"
[ "$thread" = 1 ] && systemctl start otbr-agent
systemctl start localux
if healthy; then echo "État précédent remis, Localux répond." >&2; else echo "Localux ne répond toujours pas : voir journalctl -u localux." >&2; fi
exit 1

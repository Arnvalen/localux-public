#!/usr/bin/env bash
# Exécuté sur le Raspberry Pi par scripts/deploy.ps1 (avec sudo). Idempotent.
#   install  : installe ou met à jour Localux ; revient en arrière si le service ne répond pas
#   rollback : revient au binaire précédent
#   status   : état du service, mémoire, derniers logs
set -euo pipefail

ACTION="${1:-install}"
INSTALL_DIR=/opt/localux
BIN_DIR="$INSTALL_DIR/bin"
ETC_DIR=/etc/localux
STATE_DIR=/var/lib/localux
UNIT=/etc/systemd/system/localux.service
HEALTH_URL=https://localhost:8443/api/health

need_root() { [ "$(id -u)" -eq 0 ] || { echo "À exécuter avec sudo." >&2; exit 1; }; }

wait_healthy() {
    local i
    for i in $(seq 1 30); do
        if systemctl is-active --quiet localux \
            && curl -fsS --max-time 2 --cacert "$STATE_DIR/tls/ca.crt" "$HEALTH_URL" >/dev/null 2>&1; then
            return 0
        fi
        sleep 0.5
    done
    return 1
}

restart_and_check() {
    systemctl restart localux
    wait_healthy
}

# Remplace le binaire par renommage : un `cp` par-dessus un exécutable en cours d'exécution
# échoue avec « Text file busy » (ETXTBSY), alors que le renommage est atomique.
replace_binary() {
    install -m 0755 -o root -g root "$1" "$BIN_DIR/localux.tmp"
    mv -f "$BIN_DIR/localux.tmp" "$BIN_DIR/localux"
}

case "$ACTION" in
install)
    need_root
    [ "$(uname -m)" = aarch64 ] || { echo "Architecture inattendue : $(uname -m) (aarch64 requis)." >&2; exit 1; }

    chmod 0755 /tmp/localux.new
    # Le binaire doit s'exécuter ici (architecture et glibc compatibles) avant toute installation.
    /tmp/localux.new --version

    id localux >/dev/null 2>&1 \
        || useradd --system --no-create-home --home-dir /nonexistent --shell /usr/sbin/nologin localux
    install -d -m 0755 -o root -g root "$INSTALL_DIR" "$BIN_DIR"
    install -d -m 0750 -o root -g localux "$ETC_DIR"

    if [ -f /tmp/localux.env ]; then
        if [ ! -f "$ETC_DIR/localux.env" ] || [ "${FORCE_ENV:-0}" = 1 ]; then
            install -m 0640 -o root -g localux /tmp/localux.env "$ETC_DIR/localux.env"
            echo "Configuration installée : $ETC_DIR/localux.env"
        else
            echo "Configuration existante conservée : $ETC_DIR/localux.env"
        fi
    fi

    # Jeton d'accès : créé une seule fois, jamais affiché (la sortie est écartée volontairement).
    if [ ! -s "$ETC_DIR/token" ]; then
        /tmp/localux.new token new --file "$ETC_DIR/token" >/dev/null
        chown root:localux "$ETC_DIR/token"
        chmod 0640 "$ETC_DIR/token"
        echo "Jeton d'accès créé : $ETC_DIR/token"
    fi

    # Conserve la version précédente pour le retour arrière.
    [ -x "$BIN_DIR/localux" ] && cp -p "$BIN_DIR/localux" "$BIN_DIR/localux.prev"
    replace_binary /tmp/localux.new
    install -m 0755 -o root -g root /tmp/remote-install.sh "$INSTALL_DIR/remote-install.sh"
    install -m 0644 -o root -g root /tmp/localux.service "$UNIT"

    systemctl daemon-reload
    systemctl enable localux >/dev/null 2>&1

    if restart_and_check; then
        echo "Localux répond : $("$BIN_DIR/localux" --version)"
    else
        echo "Le service ne répond pas après l'installation." >&2
        journalctl -u localux -n 30 --no-pager >&2 || true
        if [ -x "$BIN_DIR/localux.prev" ]; then
            echo "Retour automatique à la version précédente." >&2
            if replace_binary "$BIN_DIR/localux.prev"; then
                restart_and_check || echo "La version précédente ne répond pas non plus." >&2
            else
                echo "Impossible de restaurer la version précédente." >&2
            fi
        fi
        rm -f /tmp/localux.new /tmp/localux.service /tmp/localux.env /tmp/remote-install.sh
        exit 1
    fi
    rm -f /tmp/localux.new /tmp/localux.service /tmp/localux.env /tmp/remote-install.sh
    ;;

rollback)
    need_root
    [ -x "$BIN_DIR/localux.prev" ] || { echo "Aucune version précédente à restaurer." >&2; exit 1; }
    cp -p "$BIN_DIR/localux" "$BIN_DIR/localux.failed"
    replace_binary "$BIN_DIR/localux.prev"
    if restart_and_check; then
        echo "Version précédente restaurée : $("$BIN_DIR/localux" --version)"
    else
        echo "Le service ne répond pas après le retour arrière." >&2
        exit 1
    fi
    ;;

status)
    systemctl --no-pager --lines=0 status localux || true
    pid="$(systemctl show -p MainPID --value localux 2>/dev/null || true)"
    if [ -n "$pid" ] && [ "$pid" != 0 ]; then
        echo "RSS du processus : $(awk '/VmRSS/ {print $2 " kB"}' "/proc/$pid/status")"
    fi
    free -m | awk 'NR<=2'
    journalctl -u localux -n 15 --no-pager || true
    ;;

*)
    echo "Action inconnue : $ACTION (install | rollback | status)" >&2
    exit 2
    ;;
esac

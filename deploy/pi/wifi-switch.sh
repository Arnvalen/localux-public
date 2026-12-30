#!/usr/bin/env bash
# Fait passer le Wi-Fi du Pi sur le profil NEW (UUID), déposé juste avant par scripts/pi-wifi.ps1, avec retour
# automatique au réseau d'avant. Lancé en root par scripts/pi-run.ps1 -Env NEW=<uuid>. Aucun secret ici.
#  1. contrôles : profil présent, réseau visible en 2,4 GHz, WPA2 accepté (le Pi 3B : WPA3 seul non essayé),
#     canal Wi-Fi assez loin du canal Thread (le Pi émet en 20 MHz à quelques centimètres de la clé Thread) ;
#     un contrôle qui échoue retire le profil et ne change rien ;
#  2. le changement est confié à une tâche systemd détachée (localux-wifi-switch-<8 premiers caractères>), car
#     la connexion SSH tombe avec l'ancien réseau. Si le Pi n'a ni route ni accès Internet 90 s après, il revient
#     au réseau d'avant et le nouveau profil est retiré. Sinon le profil devient automatique, avec la priorité
#     écrite par pi-wifi.ps1 : le Pi le préfère aux réseaux déjà connus, qui restent en secours.
# Compte rendu : journalctl -u localux-wifi-switch-<…> ; dernière ligne « RESULTAT: … ».
set -euo pipefail

NEW=${NEW:?NEW=<uuid du profil> attendu}
FORCE=${FORCE:-non}

drop() {
    echo "ÉCHEC : $1 ; profil retiré, le Pi reste sur son réseau actuel"
    nmcli connection delete "$NEW" >/dev/null 2>&1 || true
    exit 1
}

nmcli -t -g connection.type connection show "$NEW" 2>/dev/null | grep -qx 802-11-wireless \
    || { echo "ÉCHEC : profil $NEW absent"; exit 1; }
ssid=$(nmcli -t --escape no -g 802-11-wireless.ssid connection show "$NEW")
old=$(nmcli -t -g GENERAL.CON-UUID device show wlan0 2>/dev/null || true)
[ "$old" != "$NEW" ] || { echo "Le Pi est déjà sur ce profil."; exit 0; }
echo "réseau actuel : $(nmcli -t -g 802-11-wireless.ssid connection show "$old" 2>/dev/null || echo aucun)"

# Réseau vu par le Pi : la ligne de meilleur signal en 2,4 GHz (SSID en fin de ligne : il peut contenir « : »).
nmcli device wifi rescan ifname wlan0 >/dev/null 2>&1 || true
sleep 4
line=$(nmcli -t --escape no -f FREQ,SIGNAL,SECURITY,SSID device wifi list ifname wlan0 \
    | awk -F: -v s="$ssid" '{ name=$4; for (i = 5; i <= NF; i++) name = name ":" $i }
        name == s && $1 + 0 < 3000 { print $1 + 0 ":" $2 ":" $3 }' | sort -t: -k2 -nr | head -1)
[ -n "$line" ] || drop "réseau « $ssid » invisible en 2,4 GHz (le Pi 3B n'a pas le 5 GHz)"
freq=${line%%:*}; rest=${line#*:}; signal=${rest%%:*}; security=${rest#*:}
echo "réseau « $ssid » : $freq MHz, signal $signal %, sécurité $security"
case " $security " in
    *WPA2*|*WPA1*) ;;
    *) drop "le réseau n'accepte pas WPA2 ($security) ; WPA3 seul n'a pas été essayé sur le Pi 3B" ;;
esac
[ "$signal" -ge 30 ] || echo "ATTENTION : signal faible ($signal %), connexion à surveiller"

# Thread : canal c centré sur 2405 + 5 (c − 11) MHz, 2 MHz de large ; Wi-Fi du Pi : 20 MHz. Moins de 13 MHz entre
# centres : la bande du Wi-Fi touche le canal Thread (marge de 2 MHz pour les flancs du spectre).
# ot-ctl termine ses lignes par CRLF : seuls les chiffres de la première ligne sont gardés.
if thread=$(ot-ctl channel 2>/dev/null | head -1 | tr -cd '0-9') && [[ $thread =~ ^[0-9]+$ ]]; then
    tf=$((2405 + 5 * (thread - 11)))
    gap=$((freq > tf ? freq - tf : tf - freq))
    echo "Thread : canal $thread ($tf MHz), écart avec le Wi-Fi : $gap MHz"
    if [ "$gap" -lt 13 ] && [ "$FORCE" != oui ]; then
        drop "canal Wi-Fi trop proche du canal Thread ; régler la box sur le canal 1 ou 11 à 13, ou relancer avec FORCE=oui"
    fi
else
    echo "Thread : canal illisible (ot-ctl), écart non contrôlé"
fi

unit="localux-wifi-switch-${NEW:0:8}"
cat > /usr/local/sbin/localux-wifi-switch <<'SCRIPT'
#!/bin/sh
# localux-wifi-switch <nouveau> <ancien> : écrit par deploy/pi/wifi-switch.sh (Localux), lancé par systemd-run.
set -u
NEW=$1
OLD=$2
name() { nmcli -t -g 802-11-wireless.ssid connection show "$1" 2>/dev/null || echo "?"; }
# Route par défaut sur le Wi-Fi et réponse d'un serveur HTTPS (adresse, DNS, Internet). Tailscale suit seul.
online() {
    ip -4 route show default dev wlan0 | grep -q . || return 1
    curl -s -o /dev/null -m 8 https://controlplane.tailscale.com/
}
sleep 5   # laisse la connexion SSH qui a lancé le changement rendre la main
echo "passage de « $(name "$OLD") » à « $(name "$NEW") »"
if nmcli --wait 60 connection up "$NEW"; then
    i=0
    while [ "$i" -lt 9 ]; do
        if online; then
            nmcli connection modify "$NEW" connection.autoconnect yes
            echo "liaison : $(iw dev wlan0 link | grep -E 'freq|signal|tx bitrate' | tr -s '\t ' ' ' | tr '\n' ';')"
            t=0
            until tailscale status --peers=false >/dev/null 2>&1 || [ "$t" -ge 12 ]; do sleep 5; t=$((t + 1)); done
            if tailscale status --peers=false >/dev/null 2>&1; then ts=connecté; else ts="pas encore connecté"; fi
            echo "RESULTAT: nouveau réseau adopté, Tailscale $ts ; ancien réseau gardé en secours"
            exit 0
        fi
        sleep 10
        i=$((i + 1))
    done
    echo "connecté, mais sans accès Internet après 90 s"
else
    echo "connexion refusée ou impossible (mot de passe, signal)"
fi
nmcli connection delete "$NEW" >/dev/null 2>&1
if [ -n "$OLD" ] && nmcli --wait 60 connection up "$OLD"; then
    echo "RESULTAT: échec, retour sur « $(name "$OLD") » ; nouveau profil retiré"
else
    echo "RESULTAT: échec, retour impossible ; NetworkManager essaie seul les réseaux connus"
fi
exit 1
SCRIPT
chmod 0755 /usr/local/sbin/localux-wifi-switch

systemd-run --unit "$unit" --collect --quiet /usr/local/sbin/localux-wifi-switch "$NEW" "$old"
echo "changement lancé (tâche $unit) : la connexion SSH peut tomber pendant une minute"

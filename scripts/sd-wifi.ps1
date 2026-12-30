<#
.SYNOPSIS
    Donne le Wi-Fi au Pi sans câble Ethernet, depuis le PC, par sa carte SD.

.DESCRIPTION
    Le compte « pi » n'a pas de mot de passe : pas de connexion au clavier. Sans câble, la carte SD est la seule
    voie. À lancer carte SD du Pi dans le lecteur du PC :
      1. trouve la partition de démarrage (bootfs) de la carte Localux (user-data : nom d'hôte localux) ;
      2. demande le nom (SSID) et le mot de passe de chaque réseau Wi-Fi, saisis ici, jamais affichés ni enregistrés
         ailleurs que sur la carte ;
      3. y dépose localux-wifi.sh et ajoute à cmdline.txt de quoi l'exécuter une seule fois au prochain démarrage
         (mécanisme de Raspberry Pi Imager : systemd.run=…, puis redémarrage).
    Sur le Pi, localux-wifi.sh rétablit d'abord cmdline.txt, écrit un profil NetworkManager par réseau (droits 600),
    règle le pays Wi-Fi (raspi-config nonint do_wifi_country), puis s'efface et redémarre le Pi.
    Compte rendu sans secret : localux-wifi.log sur la partition de démarrage. Copie de cmdline.txt avant
    modification : cmdline.txt.avant-wifi.

.EXAMPLE
    .\scripts\sd-wifi.ps1
    .\scripts\sd-wifi.ps1 -BootPath E:\ -Country CH
#>
[CmdletBinding()]
param(
    # Racine de la partition de démarrage ; détectée si absente (une seule carte Raspberry Pi attendue).
    [string]$BootPath,
    [ValidatePattern('^[A-Z]{2}$')][string]$Country = 'CH',
    # Essais seulement : réseaux fournis sans saisie (UserName = SSID, mot de passe = clé).
    [pscredential[]]$Network
)

$ErrorActionPreference = 'Stop'
$utf8 = New-Object Text.UTF8Encoding($false)
$cmdArgs = 'systemd.run=/boot/firmware/localux-wifi.sh systemd.run_success_action=reboot systemd.unit=kernel-command-line.target'

function Find-BootPath {
    $found = @(Get-Volume | Where-Object { $_.DriveLetter -and $_.FileSystem -match 'FAT' } |
        ForEach-Object { "$($_.DriveLetter):\" } |
        Where-Object { (Test-Path (Join-Path $_ 'cmdline.txt')) -and (Test-Path (Join-Path $_ 'config.txt')) })
    if ($found.Count -ne 1) { throw "Partition de démarrage du Pi introuvable ou ambiguë ($($found.Count)) : préciser -BootPath." }
    $found[0]
}

function Read-Network {
    $list = @()
    do {
        $ssid = Read-Host 'Nom du réseau Wi-Fi (SSID)'
        if (-not $ssid) { throw 'SSID vide.' }
        $key = Read-Host 'Mot de passe Wi-Fi (non affiché)' -AsSecureString
        $list += New-Object pscredential($ssid, $key)
        $more = Read-Host 'Ajouter un autre réseau, par exemple un partage de connexion ? (o/N)'
    } while ($more -match '^[oOyY]')
    $list
}

# ConvertTo-KeyfileValue, New-WifiProfile : profil NetworkManager, commun avec pi-wifi.ps1.
. (Join-Path $PSScriptRoot 'wifi-profile.ps1')

$piScript = @'
#!/bin/sh
# Écrit par scripts/sd-wifi.ps1 (Localux). Exécuté une seule fois au démarrage (systemd.run= dans cmdline.txt) :
# profils Wi-Fi, pays Wi-Fi, puis effacement de ce fichier et redémarrage.
# Contient des mots de passe Wi-Fi : il s'efface lui-même ; le compte rendu (localux-wifi.log) n'en contient aucun.
BOOT=${LOCALUX_WIFI_ROOT:-}/boot/firmware
NM_DIR=${LOCALUX_WIFI_ROOT:-}/etc/NetworkManager/system-connections
exec >>"$BOOT/localux-wifi.log" 2>&1
echo "== localux-wifi, horloge du Pi : $(date -u '+%F %T') UTC"

# D'abord la ligne de démarrage normale : quoi qu'il arrive ensuite, le prochain démarrage est ordinaire.
sed -i 's| systemd\.run[^ ]*||g; s| systemd\.unit=kernel-command-line\.target||g' "$BOOT/cmdline.txt"
if grep -q 'systemd\.run' "$BOOT/cmdline.txt"; then echo "ERREUR : cmdline.txt garde systemd.run"; else echo "cmdline.txt rétabli"; fi

umask 077
mkdir -p "$NM_DIR"
while read -r id data; do
    [ -n "$id" ] || continue
    if printf '%s' "$data" | base64 -d >"$NM_DIR/$id.nmconnection"; then
        chmod 600 "$NM_DIR/$id.nmconnection"
        echo "profil écrit : $id"
    else
        rm -f "$NM_DIR/$id.nmconnection"
        echo "ERREUR : profil $id illisible"
    fi
done <<'PROFILS'
@@PROFILES@@
PROFILS

if [ -z "${LOCALUX_WIFI_ROOT:-}" ]; then
    if raspi-config nonint do_wifi_country @@COUNTRY@@; then echo "pays Wi-Fi : @@COUNTRY@@"; else echo "ERREUR : pays Wi-Fi non réglé"; fi
    rfkill list wifi 2>/dev/null | sed 's/^/rfkill : /'
fi
grep -o 'cfg80211\.ieee80211_regdom=[A-Z]*' "$BOOT/cmdline.txt" || echo "ERREUR : pays Wi-Fi absent de cmdline.txt"
echo "terminé ; redémarrage"

# Ce fichier contient les mots de passe : écrasé puis supprimé. Avec exec, le shell ne le relit plus.
exec sh -c 'shred -u "$1" 2>/dev/null || rm -f "$1"; exit 0' sh "$0"
'@

if (-not $BootPath) { $BootPath = Find-BootPath }
$cmdlinePath = Join-Path $BootPath 'cmdline.txt'
$userData = Join-Path $BootPath 'user-data'
if (-not (Test-Path $cmdlinePath)) { throw "Pas de cmdline.txt dans $BootPath." }
if (-not (Test-Path $userData) -or ([IO.File]::ReadAllText($userData) -notmatch '(?m)^hostname:\s*"?localux"?\s*$')) {
    throw "$BootPath n'est pas la carte de Localux (user-data absent ou autre nom d'hôte)."
}
$cmdline = [IO.File]::ReadAllText($cmdlinePath).TrimEnd("`r", "`n")
if ($cmdline -match "[`r`n]") { throw 'cmdline.txt doit tenir sur une seule ligne.' }
if ($cmdline -notmatch '(^| )root=') { throw 'cmdline.txt inattendu (pas de root=).' }
if ($cmdline -match 'systemd\.run') {
    throw 'cmdline.txt contient déjà systemd.run : une exécution est en attente (démarrer le Pi, ou remettre cmdline.txt.avant-wifi).'
}

if (-not $Network) { $Network = Read-Network }
$profiles = @($Network | ForEach-Object { New-WifiProfile $_ })

$script = $piScript.Replace('@@PROFILES@@', (($profiles | ForEach-Object { "$($_.Id) $($_.Data)" }) -join "`n")).Replace('@@COUNTRY@@', $Country)
[IO.File]::WriteAllText((Join-Path $BootPath 'localux-wifi.sh'), $script.Replace("`r`n", "`n"), $utf8)
Copy-Item $cmdlinePath (Join-Path $BootPath 'cmdline.txt.avant-wifi') -Force
[IO.File]::WriteAllText($cmdlinePath, "$cmdline $cmdArgs`n", $utf8)

if ([IO.File]::ReadAllText($cmdlinePath) -notmatch [regex]::Escape($cmdArgs)) { throw 'cmdline.txt non modifié : relire la carte.' }
Write-Host "Carte prête ($BootPath) : $($profiles.Count) réseau(x), pays $Country."
$profiles | ForEach-Object { Write-Host "  $($_.Id) : $($_.Ssid)" }
Write-Host @'

Ensuite : éjecter la carte (clic droit > Éjecter), la remettre dans le Pi, puis l'alimenter. Le Pi règle le Wi-Fi,
redémarre seul (2 à 3 minutes), puis répond à « ssh pi@localux.local » depuis le même réseau Wi-Fi.
En cas de problème : localux-wifi.log sur la carte. Annuler avant de démarrer le Pi : remettre cmdline.txt.avant-wifi
à la place de cmdline.txt et supprimer localux-wifi.sh.
'@

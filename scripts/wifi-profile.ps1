# Profil NetworkManager (fichier clé) d'un réseau Wi-Fi WPA2, commun à sd-wifi.ps1 et pi-wifi.ps1 (chargé par « . »).
# Le mot de passe ne sort d'ici que dans le contenu du profil, encodé en base64 : jamais affiché ni journalisé.

# Valeur de fichier clé GLib (lu par NetworkManager) : \ doublé ; espace initial ou final en \s, sinon perdu à la lecture.
function ConvertTo-KeyfileValue([string]$Value) { (($Value -replace '\\', '\\') -replace '^ ', '\s') -replace ' $', '\s' }

# -Autoconnect $false : profil chargé sans être utilisé de lui-même (pi-wifi.ps1 l'active après essai).
# -Priority : priorité de connexion automatique ; NetworkManager choisit le réseau visible de plus haute priorité.
function New-WifiProfile([pscredential]$Cred, [bool]$Autoconnect = $true, [int]$Priority = 0) {
    $utf8 = New-Object Text.UTF8Encoding($false)
    $ssid = $Cred.UserName
    $psk = $Cred.GetNetworkCredential().Password
    $ssidBytes = $utf8.GetByteCount($ssid)
    if ($ssidBytes -lt 1 -or $ssidBytes -gt 32) { throw "SSID invalide : 1 à 32 octets ($ssidBytes)." }
    if ($ssid.Contains(';')) { throw 'SSID contenant « ; » : non pris en charge par ce script.' }
    $hex = $psk -match '^[0-9A-Fa-f]{64}$'
    if (-not $hex -and ($psk.Length -lt 8 -or $psk.Length -gt 63 -or $psk -notmatch '^[\x20-\x7E]+$')) {
        throw "Mot de passe WPA invalide pour « $ssid » : 8 à 63 caractères ASCII imprimables."
    }
    $uuid = [guid]::NewGuid().ToString()
    $id = 'localux-wifi-' + $uuid.Substring(0, 8)
    $connection = @('[connection]', "id=$id", "uuid=$uuid", 'type=wifi', "autoconnect=$($Autoconnect.ToString().ToLower())")
    if ($Priority -ne 0) { $connection += "autoconnect-priority=$Priority" }
    $text = ($connection + @(
        '',
        '[wifi]', 'mode=infrastructure', "ssid=$(ConvertTo-KeyfileValue $ssid)", '',
        '[wifi-security]', 'key-mgmt=wpa-psk', "psk=$(ConvertTo-KeyfileValue $psk)", '',
        '[ipv4]', 'method=auto', '',
        '[ipv6]', 'addr-gen-mode=default', 'method=auto', ''
    )) -join "`n"
    $psk = $null
    [pscustomobject]@{ Id = $id; Uuid = $uuid; Ssid = $ssid; Data = [Convert]::ToBase64String($utf8.GetBytes($text)) }
}

<#
.SYNOPSIS
    Fait passer le Pi, en marche, sur un autre réseau Wi-Fi, avec retour automatique à l'ancien en cas d'échec.

.DESCRIPTION
    À lancer dans votre propre terminal : le mot de passe Wi-Fi est saisi ici, jamais affiché, jamais
    passé en argument d'une commande, et écrit seulement dans le profil NetworkManager du Pi (droits 600).
      1. construit le profil (même format que sd-wifi.ps1), d'abord sans connexion automatique, avec la priorité 10 :
         une fois adopté, le Pi le préfère aux réseaux déjà connus (priorité 0), qui restent en secours ;
      2. l'envoie au Pi par l'entrée standard de SSH (base64, décodé dans « install -m 600 /dev/stdin … ») ;
      3. lance deploy/pi/wifi-switch.sh : contrôles (réseau visible en 2,4 GHz, WPA2, canal assez loin du canal
         Thread), puis changement confié à une tâche détachée sur le Pi, avec retour à l'ancien réseau si le Pi n'a pas
         d'accès Internet 90 s après ;
      4. attend le compte rendu de cette tâche et l'affiche.
    Passer par le nom Tailscale du Pi : il répond sur l'ancien comme sur le nouveau réseau.

.EXAMPLE
    .\scripts\pi-wifi.ps1 -Ssid MonReseau -PiHost localux.<tailnet>.ts.net
#>
[CmdletBinding()]
param(
    [string]$Ssid,
    [string]$PiHost = 'localux.local',
    [string]$User = 'pi',
    [ValidateRange(1, 999)][int]$Priority = 10,
    # Canal Wi-Fi proche du canal Thread accepté quand même.
    [switch]$Force,
    # Essais seulement : réseau fourni sans saisie (UserName = SSID, mot de passe = clé).
    [pscredential]$Credential
)

$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'wifi-profile.ps1')
$target = "$User@$PiHost"
$previousEncoding = [Console]::OutputEncoding
[Console]::OutputEncoding = New-Object Text.UTF8Encoding($false)   # accents des messages du Pi

function Invoke-Pi([string]$Command, [string]$InputText) {
    $previous = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    try {
        if ($PSBoundParameters.ContainsKey('InputText')) {
            $InputText | & ssh -o BatchMode=yes -o ConnectTimeout=10 $target $Command 2>&1 | ForEach-Object { "$_" }
        } else {
            & ssh -o BatchMode=yes -o ConnectTimeout=10 $target $Command 2>&1 | ForEach-Object { "$_" }
        }
    } finally { $ErrorActionPreference = $previous }
}

try {
    $hostname = Invoke-Pi 'hostname'
    if ($LASTEXITCODE -ne 0 -or "$hostname".Trim() -ne 'localux') { throw "Pi injoignable par SSH ($target) : $hostname" }

    if (-not $Credential) {
        if (-not $Ssid) { $Ssid = Read-Host 'Nom du réseau Wi-Fi (SSID)' }
        $key = Read-Host "Mot de passe de « $Ssid » (non affiché)" -AsSecureString
        $Credential = New-Object pscredential($Ssid, $key)
        $key = $null
    }
    $wifi = New-WifiProfile $Credential -Autoconnect $false -Priority $Priority
    $Credential = $null

    $path = "/etc/NetworkManager/system-connections/$($wifi.Id).nmconnection"
    # Windows PowerShell 5.1 fait précéder le texte envoyé d'un BOM UTF-8 et le termine par CRLF : seuls les caractères
    # base64 sont gardés. Le profil n'est laissé sur le Pi que si NetworkManager le charge.
    $loaded = "nmcli -t -g connection.uuid connection show $($wifi.Uuid) >/dev/null 2>&1"
    $out = Invoke-Pi ("set -o pipefail; tr -cd 'A-Za-z0-9+/=' | base64 -d | sudo install -m 600 /dev/stdin $path " +
        "&& sudo nmcli connection reload && $loaded && echo profil-depose " +
        "|| { sudo rm -f $path; sudo nmcli connection reload; echo profil-refuse; }") $wifi.Data
    $wifi = $wifi | Select-Object Id, Uuid, Ssid   # plus de mot de passe en mémoire au-delà de ce point
    if ($LASTEXITCODE -ne 0 -or ($out -notcontains 'profil-depose')) { throw "Profil non déposé : $out" }
    Write-Host "Profil $($wifi.Id) déposé sur le Pi (droits 600)."

    $runEnv = @("NEW=$($wifi.Uuid)")
    if ($Force) { $runEnv += 'FORCE=oui' }
    & (Join-Path $PSScriptRoot 'pi-run.ps1') (Join-Path $PSScriptRoot '..\deploy\pi\wifi-switch.sh') -PiHost $PiHost -User $User -Env $runEnv

    $unit = "localux-wifi-switch-$($wifi.Uuid.Substring(0, 8))"
    Write-Host "Attente du compte rendu du Pi (jusqu'à 4 min) : il peut disparaître une minute du réseau..."
    Start-Sleep -Seconds 20
    $deadline = (Get-Date).AddMinutes(4)
    $log = @()
    do {
        $log = @(Invoke-Pi "sudo journalctl -u $unit -o cat --no-pager")
        if ($log -match '^RESULTAT:') { break }
        Start-Sleep -Seconds 10
    } while ((Get-Date) -lt $deadline)
    $log | Where-Object { $_ -notmatch '^(Started|Finished)|: (Main process|Deactivated|Consumed|Failed with)' } | ForEach-Object { "  $_" }
    if (-not ($log -match '^RESULTAT:')) {
        throw "Pas de compte rendu après 4 min. À relire plus tard : ssh $target `"sudo journalctl -u $unit -o cat`""
    }
    if ($log -match '^RESULTAT: échec') { throw 'Le Pi est revenu sur son ancien réseau : voir le compte rendu ci-dessus.' }
    Write-Host 'Le Pi est sur le nouveau réseau.'
} finally {
    [Console]::OutputEncoding = $previousEncoding
}

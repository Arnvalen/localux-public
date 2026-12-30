<#
.SYNOPSIS
    Lance Localux (adaptateur simulé) sur ce PC, joignable depuis le téléphone, pour tester
    l'installation de la CA locale et de la PWA sur un vrai téléphone, sans Raspberry Pi.

.DESCRIPTION
    - écoute sur le réseau local (HTTPS 8443, HTTP 8080 pour télécharger la CA) ;
    - exige un jeton d'accès, généré dans data\token (jamais affiché par ce script) ;
    - le certificat couvre l'adresse IP privée de ce PC et son nom .local.
    Windows demandera d'autoriser le pare-feu : choisissez « Réseaux privés » uniquement.
    Arrêt : Ctrl+C. Après le test, supprimez la CA de test du téléphone (elle sera remplacée par
    celle du Pi) et, si vous le souhaitez, le dossier data\.

.EXAMPLE
    .\scripts\lan-test.ps1
#>
[CmdletBinding()]
param(
    [string]$DataDir = 'data'
)

$ErrorActionPreference = 'Stop'
Set-Location (Split-Path -Parent $PSScriptRoot)

$config = Get-NetIPConfiguration | Where-Object { $_.IPv4DefaultGateway -and $_.NetAdapter.Status -eq 'Up' } | Select-Object -First 1
if (-not $config) { throw "Aucune connexion réseau active avec passerelle n'a été trouvée." }
$ip = ($config.IPv4Address | Select-Object -First 1).IPAddress
if ($ip -notmatch '^(10\.|192\.168\.|172\.(1[6-9]|2\d|3[01])\.)') {
    throw "L'adresse $ip n'est pas une adresse privée : la CA locale refuse de la certifier."
}
$name = "$($env:COMPUTERNAME.ToLower()).local"

$tokenFile = Join-Path $DataDir 'token'
if (-not (Test-Path $tokenFile)) {
    $previous = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    cargo run -q -p localux-server -- token new --file $tokenFile 2>&1 | Out-Null
    $ErrorActionPreference = $previous
}

Write-Host ''
Write-Host "Sur le téléphone (même Wi-Fi que ce PC) :"
Write-Host "  1. ouvrez  http://${ip}:8080  et installez le certificat (voir docs/DEPLOY.md)"
Write-Host "  2. ouvrez  https://${ip}:8443  puis saisissez le jeton"
Write-Host "Le jeton est dans $tokenFile : ouvrez ce fichier vous-même, il n'est pas affiché ici."
Write-Host 'Ctrl+C pour arrêter.'
Write-Host ''

cargo run -q -p localux-server -- serve --data-dir $DataDir `
    --https-addr 0.0.0.0:8443 --http-addr 0.0.0.0:8080 `
    --san "$ip,$name" --token-file $tokenFile

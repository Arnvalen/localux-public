<#
.SYNOPSIS
    Sauvegarde de Localux rapatriée sur le PC, ou restauration d'une sauvegarde sur le Pi.

.DESCRIPTION
    Sans -Restore : lance deploy/pi/backup.sh sur le Pi (service en marche), copie l'archive par scp dans
    -OutDir (dossier réservé à l'utilisateur Windows), vérifie son empreinte, puis la supprime du Pi.
    Avec -Restore : copie l'archive sur le Pi dans un dossier privé, lance deploy/pi/restore.sh (Localux et
    l'OTBR arrêtés quelques secondes, retour automatique à l'état précédent si Localux ne répond plus),
    puis supprime la copie du Pi.
    L'archive est SECRÈTE (clés TLS, jeton, identifiants Matter, jeu de données Thread) : jamais dans Git,
    jamais partagée. Rien de secret n'est affiché.

.EXAMPLE
    .\scripts\backup.ps1
    .\scripts\backup.ps1 -Restore "$HOME\Localux-sauvegardes\localux-sauvegarde-20261104-091500.tar.gz"
#>
[CmdletBinding()]
param(
    [string]$PiHost = 'localux.local',
    [string]$User = 'pi',
    [string]$OutDir = (Join-Path $HOME 'Localux-sauvegardes'),
    [string]$Restore
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$piRun = Join-Path $PSScriptRoot 'pi-run.ps1'

function Get-Field([object[]]$Lines, [string]$Name) {
    $line = $Lines | Where-Object { "$_" -match "^$Name=" } | Select-Object -Last 1
    if ($line) { "$line".Substring($Name.Length + 1).Trim() }
}

if (-not $Restore) {
    $lines = @(& $piRun (Join-Path $root 'deploy\pi\backup.sh') -PiHost $PiHost -User $User -Env "OWNER=$User")
    $lines | Where-Object { "$_" -notmatch '^(ARCHIVE|TAILLE|SHA256)=' } | ForEach-Object { Write-Host $_ }
    $remote = Get-Field $lines 'ARCHIVE'
    $sha = Get-Field $lines 'SHA256'
    if (-not $remote -or -not $sha) { throw 'Le Pi n''a pas produit de sauvegarde.' }

    if (-not (Test-Path $OutDir)) {
        New-Item -ItemType Directory $OutDir | Out-Null
        # Réservé à l'utilisateur Windows courant et au système (S-1-5-18), sans héritage.
        & icacls $OutDir /inheritance:r /grant:r "${env:USERNAME}:(OI)(CI)F" '*S-1-5-18:(OI)(CI)F' | Out-Null
        if ($LASTEXITCODE -ne 0) { throw "Droits du dossier $OutDir non appliqués." }
    }
    $local = Join-Path $OutDir (Split-Path -Leaf $remote)
    & scp -q "${User}@${PiHost}:$remote" $local
    if ($LASTEXITCODE -ne 0) { throw 'Copie de l''archive impossible ; elle reste sur le Pi.' }
    $got = (Get-FileHash -Algorithm SHA256 $local).Hash.ToLowerInvariant()
    if ($got -ne $sha) { throw "Empreinte différente après la copie : $local est inutilisable ; l'archive reste sur le Pi." }
    & ssh "$User@$PiHost" "rm -f '$remote'"
    Write-Host ("Sauvegarde : {0} ({1:N0} Kio, empreinte vérifiée, supprimée du Pi)" -f $local, ((Get-Item $local).Length / 1KB))
    Write-Host 'Archive secrète : hors de Git, à copier aussi sur un support séparé.'
    return
}

if (-not (Test-Path -LiteralPath $Restore)) { throw "Archive introuvable : $Restore" }
$name = Split-Path -Leaf $Restore
if ($name -notmatch '^localux-sauvegarde-\d{8}-\d{6}\.tar\.gz$') { throw "Nom d'archive inattendu : $name" }
$dir = 'localux-restauration'
& ssh "$User@$PiHost" "install -d -m 0700 ~/$dir"
if ($LASTEXITCODE -ne 0) { throw "Pi injoignable par $PiHost." }
$remoteHome = (& ssh "$User@$PiHost" 'printf %s "$HOME"')
$remote = "$remoteHome/$dir/$name"
try {
    & scp -q $Restore "${User}@${PiHost}:$remote"
    if ($LASTEXITCODE -ne 0) { throw 'Copie de l''archive vers le Pi impossible.' }
    & $piRun (Join-Path $root 'deploy\pi\restore.sh') -PiHost $PiHost -User $User -Env "ARCHIVE=$remote"
} finally {
    & ssh "$User@$PiHost" "rm -rf ~/$dir"
}

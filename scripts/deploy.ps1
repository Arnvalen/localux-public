<#
.SYNOPSIS
    Compile, envoie sur le Raspberry Pi par SSH/SCP, redémarre le service systemd et affiche les logs.

.DESCRIPTION
    Actions :
      deploy   (défaut) compile, envoie le binaire, installe/redémarre le service, vérifie la santé,
               et revient automatiquement à la version précédente si le service ne répond pas ;
      status   état du service, mémoire du processus, derniers logs ;
      logs     suit les logs (journalctl -f) ;
      rollback revient à la version précédente du binaire.

    Rien n'est exécuté sur le Pi sans appel explicite à ce script. Le jeton d'accès n'est jamais
    affiché : lisez-le vous-même avec  ssh <hôte> "sudo cat /etc/localux/token".

.EXAMPLE
    .\scripts\deploy.ps1 -PiHost localux.local -User pi -San localux.local
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$PiHost,
    [Parameter(Mandatory)][string]$User,
    [int]$Port = 22,
    [string]$KeyFile,
    # Noms à inscrire dans le certificat HTTPS (utilisés à la première installation, ou avec -ForceEnv).
    # Les adresses IPv4 privées du Pi s'y ajoutent toutes seules (LOCALUX_SAN_AUTO).
    [string[]]$San = @(),
    [ValidateSet('deploy', 'status', 'logs', 'rollback')][string]$Action = 'deploy',
    [switch]$NoBuild,
    # Remplace /etc/localux/localux.env s'il existe déjà.
    [switch]$ForceEnv,
    # Accepte la clé SSH du Pi à la première connexion (confiance au premier contact).
    [switch]$AcceptNewHostKey
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$bin = Join-Path $root 'target\aarch64-unknown-linux-gnu\release\localux'
$target = "$User@$PiHost"

$sshArgs = @('-p', $Port)
$scpArgs = @('-P', $Port)
if ($KeyFile) { $sshArgs += @('-i', $KeyFile); $scpArgs += @('-i', $KeyFile) }
if ($AcceptNewHostKey) { $o = @('-o', 'StrictHostKeyChecking=accept-new'); $sshArgs += $o; $scpArgs += $o }

function Invoke-Native([scriptblock]$Command) {
    $previous = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    try { & $Command 2>&1 | ForEach-Object { "$_" } } finally { $ErrorActionPreference = $previous }
    if ($LASTEXITCODE -ne 0) { throw "Échec (code $LASTEXITCODE)." }
}

function Invoke-Remote([string]$RemoteCommand, [switch]$Tty) {
    $extra = if ($Tty) { @('-t') } else { @() }
    Invoke-Native { ssh @sshArgs @extra $target $RemoteCommand }
}

switch ($Action) {
    'logs' { Invoke-Remote 'sudo journalctl -u localux -f -n 50 --no-pager' -Tty; return }
    'status' { Invoke-Remote 'sudo bash /opt/localux/remote-install.sh status'; return }
    'rollback' { Invoke-Remote 'sudo bash /opt/localux/remote-install.sh rollback'; return }
}

# --- deploy ---
if (-not $NoBuild) { & (Join-Path $PSScriptRoot 'build-arm64.ps1') }
if (-not (Test-Path $bin)) { throw "Binaire absent : lancez d'abord scripts\build-arm64.ps1" }

# Configuration d'environnement (installée seulement si absente, sauf -ForceEnv).
$envFile = Join-Path ([IO.Path]::GetTempPath()) 'localux.env'
$envLines = Get-Content (Join-Path $root 'deploy\localux.env.example') | ForEach-Object {
    if ($San.Count -gt 0 -and $_ -like 'LOCALUX_SAN=*') { "LOCALUX_SAN=$($San -join ',')" } else { $_ }
}
[IO.File]::WriteAllText($envFile, (($envLines -join "`n") + "`n"))   # LF, sans BOM

Write-Host "Envoi vers $target ..."
Invoke-Native { scp @scpArgs $bin "${target}:/tmp/localux.new" }
Invoke-Native { scp @scpArgs (Join-Path $root 'deploy\localux.service') "${target}:/tmp/localux.service" }
Invoke-Native { scp @scpArgs (Join-Path $root 'deploy\remote-install.sh') "${target}:/tmp/remote-install.sh" }
Invoke-Native { scp @scpArgs $envFile "${target}:/tmp/localux.env" }
Remove-Item $envFile -Force

$force = if ($ForceEnv) { 'FORCE_ENV=1 ' } else { '' }
Invoke-Remote "sudo ${force}bash /tmp/remote-install.sh install"
Write-Host ""
Write-Host "Terminé. Pour lire le jeton d'accès (à saisir une fois dans l'interface) :"
Write-Host "  ssh $target `"sudo cat /etc/localux/token`""

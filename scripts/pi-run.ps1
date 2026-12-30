<#
.SYNOPSIS
    Exécute sur le Raspberry Pi un script de deploy/pi (installation Node, OTBR, flash du RCP, etc.).

.DESCRIPTION
    Le script est envoyé par SSH en base64 (fins de ligne LF garanties, rien à copier sur le Pi) et exécuté
    avec sudo, sauf avec -NoSudo (scripts qui appellent sudo eux-mêmes, comme install-otbr.sh).
    Aucun secret ne transite : les scripts de deploy/pi n'en demandent pas. Les variables d'environnement
    éventuelles (-Env FLASH=oui) sont limitées à des valeurs simples.

.EXAMPLE
    .\scripts\pi-run.ps1 deploy\pi\install-node.sh
    .\scripts\pi-run.ps1 deploy\pi\flash-rcp.sh -Env FLASH=oui
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory, Position = 0)][string]$Script,
    [string]$PiHost = 'localux.local',
    [string]$User = 'pi',
    [string[]]$Env = @(),
    [switch]$NoSudo,
    # Pour les tâches longues : le script est déposé sur le Pi et lancé en arrière-plan (nohup),
    # sa sortie va dans ~/<nom>.log ; la connexion SSH peut se fermer sans l'interrompre.
    [switch]$Background
)

$ErrorActionPreference = 'Stop'
$path = Resolve-Path -LiteralPath $Script
$text = [IO.File]::ReadAllText($path.Path).Replace("`r`n", "`n")
$b64 = [Convert]::ToBase64String((New-Object Text.UTF8Encoding($false)).GetBytes($text))

foreach ($pair in $Env) {
    if ($pair -notmatch '^[A-Z_][A-Z0-9_]*=[A-Za-z0-9_./:@+,-]*$') { throw "Variable refusée : $pair" }
}
$envPart = if ($Env.Count) { 'env ' + ($Env -join ' ') + ' ' } else { '' }
$runner = if ($NoSudo) { "${envPart}bash -s" } else { "sudo ${envPart}bash -s" }

if ($Background) {
    $name = [IO.Path]::GetFileNameWithoutExtension($path.Path)
    $sudoPart = if ($NoSudo) { '' } else { 'sudo ' }
    $remote = "echo $b64 | base64 -d > ~/$name.sh && chmod +x ~/$name.sh && (${sudoPart}${envPart}nohup ~/$name.sh > ~/$name.log 2>&1 < /dev/null &) ; echo lancé : ~/$name.log"
} else {
    $remote = "echo $b64 | base64 -d | $runner"
}

$previous = $ErrorActionPreference
$ErrorActionPreference = 'Continue'
try { & ssh "$User@$PiHost" $remote 2>&1 | ForEach-Object { "$_" } } finally { $ErrorActionPreference = $previous }
if ($LASTEXITCODE -ne 0) { throw "Échec (code $LASTEXITCODE)." }

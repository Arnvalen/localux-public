<#
.SYNOPSIS
    Compile Localux pour Linux ARM64 (Raspberry Pi) depuis Windows, sans Docker ni machine virtuelle.

.DESCRIPTION
    Utilise cargo-zigbuild (zig sert de compilateur C et d'éditeur de liens). La glibc cible est
    la 2.36 (Raspberry Pi OS Bookworm), compatible avec les versions plus récentes.
    Prérequis : rustup target add aarch64-unknown-linux-gnu ; cargo install cargo-zigbuild ;
    winget install zig.zig. Voir docs/DEV.md.

.EXAMPLE
    .\scripts\build-arm64.ps1
#>
[CmdletBinding()]
param(
    [string]$GlibcMin = '2.36',
    # Backend Matter réel et appairage BLE ; '' pour un binaire avec l'adaptateur simulé seul.
    [string]$Features = 'matter,ble'
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot

function Find-Zig {
    if (Get-Command zig -ErrorAction SilentlyContinue) { return }
    # winget met zig dans le PATH utilisateur : une session déjà ouverte ne le voit pas encore.
    $pkg = Join-Path $env:LOCALAPPDATA 'Microsoft\WinGet\Packages'
    $zig = Get-ChildItem $pkg -Filter 'zig.exe' -Recurse -ErrorAction SilentlyContinue | Select-Object -First 1
    if (-not $zig) { throw "zig est introuvable. Installez-le : winget install zig.zig (voir docs/DEV.md)." }
    $env:Path = "$($zig.DirectoryName);$env:Path"
}

# Lance une commande native sans que PowerShell 5.1 prenne sa sortie d'erreur pour un échec.
function Invoke-Native([scriptblock]$Command) {
    $previous = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    try { & $Command 2>&1 | ForEach-Object { "$_" } } finally { $ErrorActionPreference = $previous }
    if ($LASTEXITCODE -ne 0) { throw "Échec (code $LASTEXITCODE)." }
}

Find-Zig
Set-Location $root
$target = "aarch64-unknown-linux-gnu.$GlibcMin"
Write-Host "Compilation de localux pour $target ..."
$featureArgs = if ($Features) { @('--features', $Features) } else { @() }
Write-Host "Fonctionnalités : $(if ($Features) { $Features } else { '(aucune)' })"
Invoke-Native { cargo zigbuild --release --target $target -p localux-server @featureArgs }

$bin = Join-Path $root 'target\aarch64-unknown-linux-gnu\release\localux'
if (-not (Test-Path $bin)) { throw "Binaire introuvable : $bin" }

# Vérifie que le fichier est bien un ELF 64 bits AArch64 (e_machine = 183).
$header = [IO.File]::ReadAllBytes($bin)[0..19]
$isElf = ($header[0] -eq 0x7F) -and ($header[1] -eq 0x45) -and ($header[4] -eq 2)
$machine = [BitConverter]::ToUInt16($header, 18)
if (-not $isElf -or $machine -ne 183) { throw "Le binaire n'est pas un ELF AArch64 (e_machine=$machine)." }

$sha = (Get-FileHash $bin -Algorithm SHA256).Hash.ToLower()
Write-Host ("OK : {0} ({1:N0} octets)" -f $bin, (Get-Item $bin).Length)
Write-Host "sha256 : $sha"

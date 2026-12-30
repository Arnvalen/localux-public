<#
.SYNOPSIS
    Accès à distance par Tailscale : relevés, installation, publication, confiance SSH et contrôles depuis le PC.

.DESCRIPTION
    Actions, dans l'ordre de l'installation (docs/DEPLOY.md, « Accès à distance par Tailscale ») :
      snapshot    relevé réseau, mémoire et services du Pi (deploy/pi/net-snapshot.sh), enregistré dans -OutDir ;
      install     installe Tailscale sur le Pi sans le connecter (deploy/pi/install-tailscale.sh) ;
      serve       publie Localux dans le tailnet (deploy/pi/tailscale-serve.sh) ;
      trust-host  enregistre la clé d'hôte du Pi sous son nom Tailscale, seulement si elle est identique à
                  celle vue par -PiHost (réseau local, clé déjà connue) ;
      check       contrôles depuis le PC par le nom Tailscale : certificat, santé, jeton exigé, manifeste,
                  ports, latence.
    Aucun secret n'est lu ni affiché. La connexion du Pi au tailnet (sudo tailscale up …) se fait à la main,
    sur le Pi.

.EXAMPLE
    .\scripts\remote-access.ps1 snapshot
    .\scripts\remote-access.ps1 trust-host -TailnetHost localux.<tailnet>.ts.net
    .\scripts\remote-access.ps1 check -TailnetHost localux.<tailnet>.ts.net
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory, Position = 0)]
    [ValidateSet('snapshot', 'install', 'serve', 'trust-host', 'check')][string]$Action,
    # Pi joint par SSH pour snapshot, install, serve et trust-host (réseau local, ou nom Tailscale ensuite).
    [string]$PiHost = 'localux.local',
    [string]$User = 'pi',
    # Nom Tailscale du Pi (localux.<tailnet>.ts.net), pour trust-host et check.
    [string]$TailnetHost,
    [string]$OutDir = (Join-Path ([IO.Path]::GetTempPath()) 'localux-remote'),
    [ValidateRange(2, 200)][int]$Samples = 20
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$piRun = Join-Path $PSScriptRoot 'pi-run.ps1'

function Invoke-PiScript([string]$Name) {
    & $piRun (Join-Path $root "deploy\pi\$Name") -PiHost $PiHost -User $User
}

function Assert-TailnetHost {
    if (-not $TailnetHost) { throw '-TailnetHost localux.<tailnet>.ts.net est requis pour cette action.' }
    if ($TailnetHost -notmatch '^[a-z0-9-]+(\.[a-z0-9-]+)*\.ts\.net$') { throw "Nom Tailscale inattendu : $TailnetHost" }
}

# Empreinte « SHA256:… » d'une sortie de ssh-keygen -l.
function Get-Fingerprint([string]$Text) {
    $m = [regex]::Match($Text, 'SHA256:[A-Za-z0-9+/=]+')
    if (-not $m.Success) { throw "Empreinte introuvable dans : $Text" }
    $m.Value
}

function Test-TcpPort([string]$Address, [int]$Port, [int]$TimeoutMs = 3000) {
    $client = New-Object Net.Sockets.TcpClient
    try {
        $task = $client.ConnectAsync($Address, $Port)
        return ($task.Wait($TimeoutMs) -and $client.Connected)
    } catch {
        return $false
    } finally {
        $client.Dispose()
    }
}

$results = New-Object System.Collections.Generic.List[object]
function Add-Check([string]$Name, [bool]$Pass, [string]$Detail = '') {
    $results.Add([pscustomobject]@{ Résultat = $(if ($Pass) { 'PASS' } else { 'FAIL' }); Contrôle = $Name; Détail = $Detail })
}

switch ($Action) {
    'snapshot' {
        New-Item -ItemType Directory -Force $OutDir | Out-Null
        $file = Join-Path $OutDir ("snapshot-{0:yyyyMMdd-HHmmss}.txt" -f (Get-Date))
        Invoke-PiScript 'net-snapshot.sh' | Tee-Object -FilePath $file
        Write-Host "`nRelevé enregistré : $file"
    }
    'install' { Invoke-PiScript 'install-tailscale.sh' }
    'serve' { Invoke-PiScript 'tailscale-serve.sh' }
    'trust-host' {
        Assert-TailnetHost
        $known = (& ssh "$User@$PiHost" 'ssh-keygen -lf /etc/ssh/ssh_host_ed25519_key.pub') -join ' '
        if ($LASTEXITCODE -ne 0) { throw "Pi injoignable par $PiHost." }
        $expected = Get-Fingerprint $known
        # Le ssh-keyscan de Windows échoue face à OpenSSH 10 (« choose_kex ») : la clé est relevée par ssh lui-même,
        # sans authentification (aucune clé ni mot de passe proposés), dans un fichier temporaire.
        $tmp = New-TemporaryFile
        try {
            $ErrorActionPreference = 'Continue'
            & ssh -o "UserKnownHostsFile=$($tmp.FullName)" -o GlobalKnownHostsFile=NUL -o StrictHostKeyChecking=accept-new `
                -o HashKnownHosts=no -o HostKeyAlgorithms=ssh-ed25519 -o PreferredAuthentications=none -o BatchMode=yes `
                -o ConnectTimeout=10 "$User@$TailnetHost" exit 2>$null
            $ErrorActionPreference = 'Stop'
            $line = Get-Content $tmp.FullName | Where-Object { $_ -match '^\S+ ssh-ed25519 ' } | Select-Object -First 1
            if (-not $line) { throw "Aucune clé ed25519 reçue de $TailnetHost (Tailscale actif sur le PC et le Pi ? port 22 autorisé ?)." }
            $seen = Get-Fingerprint ((& ssh-keygen -lf $tmp.FullName) -join ' ')
        } finally {
            Remove-Item $tmp -Force
        }
        Write-Host "Clé vue par $PiHost      : $expected"
        Write-Host "Clé vue par le tailnet : $seen"
        if ($seen -ne $expected) { throw 'Clés différentes : rien n''est enregistré. Ne pas se connecter par ce nom.' }
        $knownHosts = Join-Path $HOME '.ssh\known_hosts'
        & ssh-keygen -F $TailnetHost -f $knownHosts *> $null
        if ($LASTEXITCODE -eq 0) {
            Write-Host "$TailnetHost est déjà dans known_hosts."
        } else {
            Add-Content -Path $knownHosts -Value $line -Encoding ascii
            Write-Host "Clé identique : $TailnetHost ajouté à known_hosts."
        }
    }
    'check' {
        Assert-TailnetHost
        $base = "https://$TailnetHost"
        # Chaque échec est consigné comme FAIL : sous Windows PowerShell 5.1, « Stop » ferait d'un message de curl
        # sur stderr une exception.
        $ErrorActionPreference = 'Continue'

        $address = Resolve-DnsName $TailnetHost -Type A -ErrorAction SilentlyContinue |
            Where-Object { $_.IPAddress } | Select-Object -First 1 -ExpandProperty IPAddress
        Add-Check 'nom Tailscale résolu (MagicDNS)' ([bool]$address) $(if ($address) { 'adresse du tailnet' } else { 'Tailscale actif sur le PC ?' })

        # curl.exe (Windows) vérifie le certificat avec le magasin du système : aucune exception.
        $health = (& curl.exe -sS --ssl-revoke-best-effort --max-time 10 "$base/api/health" 2>&1) -join ' '
        Add-Check 'certificat reconnu et Localux en bonne santé' ($health -match '"status"\s*:\s*"ok"') $health

        $code = (& curl.exe -s --ssl-revoke-best-effort --max-time 10 -o NUL -w '%{http_code}' "$base/api/devices") -join ''
        Add-Check 'jeton toujours exigé (/api/devices sans jeton)' ($code -eq '401') "HTTP $code"

        $manifest = $null
        try { $manifest = (& curl.exe -s --ssl-revoke-best-effort --max-time 10 "$base/manifest.webmanifest") -join "`n" | ConvertFrom-Json } catch { }
        $short = if ($manifest) { $manifest.short_name } else { '(illisible)' }
        Add-Check 'application installable sous le nom « Localux distant »' ($short -eq 'Localux distant') $short

        if ($address) {
            foreach ($p in @(443, 22)) {
                Add-Check "port $p du Pi joignable par le tailnet" (Test-TcpPort $address $p) ''
            }
            foreach ($p in @(8443, 8080)) {
                Add-Check "port $p du Pi fermé au tailnet (politique d'accès)" (-not (Test-TcpPort $address $p)) ''
            }
        }

        # Latence : une seule connexion réutilisée ; la première requête (poignée de main TLS) est à part.
        $curlArgs = @('-s', '--ssl-revoke-best-effort', '--max-time', '30', '-w', '%{time_total}\n')
        for ($i = 0; $i -lt $Samples; $i++) { $curlArgs += @('-o', 'NUL', "$base/api/health") }
        $times = @(& curl.exe @curlArgs | ForEach-Object { [double]::Parse($_, [Globalization.CultureInfo]::InvariantCulture) * 1000 })
        if ($times.Count -eq $Samples) {
            $rest = @($times | Select-Object -Skip 1 | Sort-Object)
            $median = $rest[[int][math]::Floor($rest.Count / 2)]
            $detail = 'première {0:N0} ms ; médiane {1:N0} ms, max {2:N0} ms sur {3} requêtes' -f $times[0], $median, ($rest | Measure-Object -Maximum).Maximum, $rest.Count
            Add-Check 'latence à distance mesurée (santé, mesure seulement)' $true $detail
        } else {
            Add-Check 'latence à distance mesurée' $false "$($times.Count) réponse(s) sur $Samples"
        }

        $results | Format-Table -AutoSize -Wrap
        Write-Host 'Type de liaison (directe ou relais DERP) :'
        & tailscale ping $TailnetHost 2>&1 | Select-Object -Last 1
        Write-Host "`nContrôle complet de la PWA par le tailnet (jeton dans `$env:LOCALUX_TOKEN, jamais affiché) :"
        Write-Host "  node scripts\pwa-check.mjs `$env:TEMP $base/"
        if ($results | Where-Object { $_.Résultat -eq 'FAIL' }) { exit 1 }
    }
}

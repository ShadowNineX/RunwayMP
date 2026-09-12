# Integration checks against the already-running local platform; never launches games.
#requires -Version 7.0
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot -Parent
$statePath = Join-Path $root 'dist/platform-local/master-state.json'
$platform = Get-Content -LiteralPath $statePath -Raw | ConvertFrom-Json
$before = Get-Process -Id $platform.process_id
$fixture = Join-Path $root ('dist/dev-tests/' + [guid]::NewGuid().ToString('N'))
$game = Join-Path $fixture 'game/Runway/Binaries/Win64'
$configPath = Join-Path $game 'Mods/RunwayMP/client.json'
New-Item -ItemType Directory -Path (Split-Path $configPath -Parent) -Force | Out-Null
New-Item -ItemType File -Path (Join-Path $game 'Runway-Win64-Shipping.exe') | Out-Null
$original = '{"master_url":"https://operator.example","allow_loopback_http":false,"custom_setting":{"keep":42}}'
[IO.File]::WriteAllText($configPath, $original)
& (Join-Path $root 'tools/install.ps1') -GameDirectory $game -GraphicsAPI keep
if ([IO.File]::ReadAllText($configPath) -cne $original) { throw 'Deployment overwrote an existing client configuration.' }
& (Join-Path $root 'tools/dev.ps1') -NoLaunch -Instances 2 -GameDirectory $game
$client = Get-Content -LiteralPath $configPath -Raw | ConvertFrom-Json
if ($client.master_url -ne $platform.master_url -or $client.allow_loopback_http -ne $true -or $client.custom_setting.keep -ne 42) {
    throw 'Dev setup failed to provision loopback settings and preserve unrelated values.'
}
$after = Get-Process -Id $platform.process_id
if ($before.StartTime -ne $after.StartTime) { throw 'Dev setup replaced the existing platform.' }
if (Test-Path -LiteralPath (Join-Path $root 'dist/dev/local-server.json')) { throw 'Dev setup left a stale ownership record.' }
$hash = (Get-FileHash -LiteralPath $configPath).Hash
& (Join-Path $root 'tools/install.ps1') -GameDirectory $game -GraphicsAPI keep
if ((Get-FileHash -LiteralPath $configPath).Hash -ne $hash) { throw 'A subsequent deployment reset the dev configuration.' }
$newGame = Join-Path $fixture 'fresh/Runway/Binaries/Win64'
New-Item -ItemType Directory -Path $newGame -Force | Out-Null
New-Item -ItemType File -Path (Join-Path $newGame 'Runway-Win64-Shipping.exe') | Out-Null
& (Join-Path $root 'tools/install.ps1') -GameDirectory $newGame -GraphicsAPI keep
$newConfig = Join-Path $newGame 'Mods/RunwayMP/client.json'
if ((Get-FileHash -LiteralPath $newConfig).Hash -ne (Get-FileHash -LiteralPath (Join-Path $root 'dist/client/Mods/RunwayMP/client.json')).Hash) {
    throw 'A fresh installation did not receive the package default.'
}
Write-Host 'Dev setup, platform reuse, configuration preservation and fresh-install checks passed.'

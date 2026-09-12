param(
    [string]$GameDirectory = 'G:\SteamLibrary\steamapps\common\Neodash\Runway\Binaries\Win64'
)
$ErrorActionPreference = 'Stop'
$gameRoot = (Resolve-Path -LiteralPath $GameDirectory).Path
if (!(Test-Path -LiteralPath (Join-Path $gameRoot 'Runway-Win64-Shipping.exe'))) {
    throw 'GameDirectory does not contain the Neodash shipping executable.'
}
if (Get-Process -Name Runway-Win64-Shipping -ErrorAction SilentlyContinue) {
    throw 'Close Neodash before installing; no process was stopped.'
}
$target = Join-Path $gameRoot 'Mods\CustomServer\Scripts\main.lua'
if (!(Test-Path -LiteralPath $target)) {
    throw 'This repair requires an existing CustomServer installation.'
}
if (![IO.File]::ReadAllText($target).Contains('https://neodash-api.qubiplex.com/')) {
    throw 'The existing CustomServer uses a different endpoint; preserve its configuration before applying this repair.'
}
$projectRoot = Split-Path (Split-Path $PSScriptRoot -Parent) -Parent
$backupRoot = Join-Path $projectRoot ('dist\backups\custom-server-' + (Get-Date -Format 'yyyyMMdd-HHmmss-fff'))
New-Item -ItemType Directory -Path $backupRoot -Force | Out-Null
Copy-Item -LiteralPath $target -Destination (Join-Path $backupRoot 'main.lua')
$source = Join-Path $PSScriptRoot 'Scripts\main.lua'
Copy-Item -LiteralPath $source -Destination $target -Force
if ((Get-FileHash -LiteralPath $source).Hash -ne (Get-FileHash -LiteralPath $target).Hash) {
    throw "CustomServer verification failed. Previous script: $backupRoot\main.lua"
}
Write-Host "Installed CustomServer timing repair. Previous script: $backupRoot\main.lua"

param()
$ErrorActionPreference = 'Stop'
$projectRoot = Split-Path $PSScriptRoot -Parent
Push-Location $projectRoot
try {
    xmake build RunwayMP
    if ($LASTEXITCODE -ne 0) { throw 'Mod build failed.' }
    $modOutput = Join-Path $projectRoot 'dist\Mods\RunwayMP'
    $clientOutput = Join-Path $projectRoot 'dist\client\Mods\RunwayMP'
    foreach ($relative in @('dlls\main.dll', 'dlls\RunwayMP.dll', 'enabled.txt')) {
        if (!(Test-Path -LiteralPath (Join-Path $modOutput $relative))) {
            throw "Mod build did not produce $relative."
        }
    }
    if (Test-Path -LiteralPath (Join-Path $clientOutput 'server')) {
        throw "Refusing to package a stale server directory at $clientOutput\server. Remove that explicit staging directory before packaging."
    }
    New-Item -ItemType Directory -Force -Path $clientOutput | Out-Null
    New-Item -ItemType Directory -Force -Path (Join-Path $clientOutput 'dlls') | Out-Null
    Copy-Item -LiteralPath (Join-Path $modOutput 'dlls\main.dll') -Destination (Join-Path $clientOutput 'dlls\main.dll') -Force
    Copy-Item -LiteralPath (Join-Path $modOutput 'dlls\RunwayMP.dll') -Destination (Join-Path $clientOutput 'dlls\RunwayMP.dll') -Force
    Copy-Item -LiteralPath (Join-Path $modOutput 'enabled.txt') -Destination (Join-Path $clientOutput 'enabled.txt') -Force
    if (Test-Path -LiteralPath (Join-Path $modOutput 'Scripts\main.lua')) {
        New-Item -ItemType Directory -Force -Path (Join-Path $clientOutput 'Scripts') | Out-Null
        Copy-Item -LiteralPath (Join-Path $modOutput 'Scripts\main.lua') -Destination (Join-Path $clientOutput 'Scripts\main.lua') -Force
    }
    Copy-Item -LiteralPath (Join-Path $projectRoot 'config\client.json') -Destination (Join-Path $clientOutput 'client.json') -Force
    Write-Host "Client package ready: $projectRoot\dist\client\Mods\RunwayMP"
} finally { Pop-Location }

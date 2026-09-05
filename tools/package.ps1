param()
$ErrorActionPreference = 'Stop'
$projectRoot = Split-Path $PSScriptRoot -Parent
Push-Location $projectRoot
try {
    xmake build RunwayMP
    if ($LASTEXITCODE -ne 0) { throw 'Mod build failed.' }
    $serverOutput = Join-Path $projectRoot 'dist\Mods\RunwayMP\server'
    New-Item -ItemType Directory -Force -Path $serverOutput | Out-Null
    $env:GOCACHE = Join-Path $projectRoot '.gocache'
    Push-Location (Join-Path $projectRoot 'server')
    try {
        go build -o (Join-Path $serverOutput 'runwaymp.exe') .
        if ($LASTEXITCODE -ne 0) { throw 'Server build failed.' }
        Copy-Item -LiteralPath 'server.cfg' -Destination $serverOutput -Force
    } finally { Pop-Location }
    Write-Host "Package ready: $projectRoot\dist\Mods\RunwayMP"
} finally { Pop-Location }

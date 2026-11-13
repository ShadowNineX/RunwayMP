[CmdletBinding()]
param([switch]$DevTools)

$ErrorActionPreference = 'Stop'
$projectRoot = Split-Path -Parent $PSScriptRoot
Push-Location $projectRoot
try {
    & (Join-Path $PSScriptRoot 'build-ue4ss-sdk.ps1')
    if ($LASTEXITCODE -ne 0) { throw 'Pinned UE4SS import-library preparation failed.' }
    & (Join-Path $PSScriptRoot 'prepare-ue4ss-headers.ps1')
    $features = if ($DevTools) { 'ue4ss,dev-tools' } else { 'ue4ss' }
    & cargo build --locked --release --target x86_64-pc-windows-msvc --features $features --lib
    if ($LASTEXITCODE -ne 0) { throw 'Rust client build failed.' }
    $modOutput = Join-Path $projectRoot $(if ($DevTools) { 'dist\dev-build\Mods\RunwayMP' } else { 'dist\Mods\RunwayMP' })
    $dllOutput = Join-Path $modOutput 'dlls'
    New-Item -ItemType Directory -Force -Path $dllOutput | Out-Null
    $builtDll = Join-Path $projectRoot 'target\x86_64-pc-windows-msvc\release\runwaymp.dll'
    if (!(Test-Path -LiteralPath $builtDll -PathType Leaf)) { throw 'Cargo did not produce the client DLL.' }
    Copy-Item -LiteralPath $builtDll -Destination (Join-Path $dllOutput 'main.dll') -Force
    [IO.File]::WriteAllText((Join-Path $modOutput 'enabled.txt'), '')
    Write-Host "Rust client ready: $dllOutput\main.dll"
} finally { Pop-Location }

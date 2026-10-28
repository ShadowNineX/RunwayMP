#requires -Version 7.0
[CmdletBinding()]
param(
    [switch]$Offline,
    [switch]$Native
)

$ErrorActionPreference = 'Stop'
$projectRoot = Split-Path -Parent $PSScriptRoot
$reportDirectory = Join-Path $projectRoot 'build/prototype'
New-Item -ItemType Directory -Force -Path $reportDirectory | Out-Null
$reportPath = Join-Path $reportDirectory 'verification.json'
$checks = [Collections.Generic.List[object]]::new()
$cargoOptions = @('--locked')
if ($Offline) { $cargoOptions += '--offline' }

function Invoke-Check([string]$Name, [string]$Program, [string[]]$Arguments) {
    $started = [DateTime]::UtcNow
    Write-Host "Checking $Name"
    $code = -1
    $invocationError = $null
    try {
        & $Program @Arguments
        $code = $LASTEXITCODE
    } catch { $invocationError = $_ }
    $checks.Add([pscustomobject]@{
        name = $Name
        passed = ($code -eq 0)
        exit_code = $code
        started_utc = $started.ToString('o')
        elapsed_seconds = ([DateTime]::UtcNow - $started).TotalSeconds
    })
    if ($invocationError) { throw $invocationError }
    if ($code -ne 0) { throw "$Name failed (exit $code)." }
}

$completed = $false
Push-Location $projectRoot
try {
    Invoke-Check 'Rust formatting' cargo @('fmt', '--all', '--check')
    Invoke-Check 'Rust tests' cargo (@('test', '--all-targets') + $cargoOptions)
    Invoke-Check 'Rust lint' cargo (@('clippy', '--all-targets') + $cargoOptions + @('--', '-D', 'warnings'))
    Push-Location (Join-Path $projectRoot 'server')
    try {
        Invoke-Check 'Go tests' go @('test', './...')
        Invoke-Check 'Go race tests' go @('test', '-race', './...')
        Invoke-Check 'Go vet' go @('vet', './...')
        $managedFixture = Join-Path $reportDirectory 'managed-smoke-fixture.exe'
        Invoke-Check 'Managed fixture build' go @('test', '-c', '-o', $managedFixture, '.')
    } finally { Pop-Location }
    Invoke-Check 'Managed two-client interoperability' cargo (@('run', '--bin', 'managed_smoke') + $cargoOptions + @('--', $managedFixture))
    Invoke-Check 'Catalog publication and local content pipeline' pwsh @('-NoProfile', '-File', 'tests/catalog_pipeline.ps1')
    if ($Native) {
        Invoke-Check 'Native object identity regressions' pwsh @('-NoProfile', '-File', 'tests/bridge_identity.ps1')
        # This builds workspace artifacts and installs only into the existing
        # isolated test fixture. It never deploys to the real game directory.
        Invoke-Check 'Native client package' pwsh @('-NoProfile', '-File', 'tools/package.ps1')
        Invoke-Check 'Installer preservation fixture' pwsh @('-NoProfile', '-File', 'tests/install_runtime.ps1')
    }
    $completed = $true
} finally {
    [pscustomobject]@{
        schema = 1
        completed_utc = [DateTime]::UtcNow.ToString('o')
        automated_checks_passed = $completed
        native_build_requested = [bool]$Native
        native_game_verified = $false
        checks = @($checks.ToArray())
    } | ConvertTo-Json -Depth 5 | Set-Content -LiteralPath $reportPath -Encoding utf8
    Pop-Location
}
Write-Host "Automated verification passed. Evidence: $reportPath"
Write-Host 'Live Neodash acceptance remains a separate prototype gate (docs/prototype-1.0.md).'

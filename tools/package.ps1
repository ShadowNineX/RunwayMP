param()
$ErrorActionPreference = 'Stop'
$projectRoot = Split-Path $PSScriptRoot -Parent
Push-Location $projectRoot
try {
    & (Join-Path $PSScriptRoot 'build.ps1')
    if ($LASTEXITCODE -ne 0) { throw 'Mod build failed.' }
    $modOutput = Join-Path $projectRoot 'dist\Mods\RunwayMP'
    $clientOutput = Join-Path $projectRoot 'dist\client\Mods\RunwayMP'
    foreach ($relative in @('dlls\main.dll', 'enabled.txt')) {
        if (!(Test-Path -LiteralPath (Join-Path $modOutput $relative))) {
            throw "Mod build did not produce $relative."
        }
    }
    # Each package starts with an empty mod tree. Preserve prior staging in a
    # recoverable backup so stale Lua, operator binaries or runtime DLLs cannot
    # accidentally become part of the Rust client package.
    if (Test-Path -LiteralPath $clientOutput) {
        $resolvedOutput = [IO.Path]::GetFullPath($clientOutput)
        $expectedOutput = [IO.Path]::GetFullPath((Join-Path $projectRoot 'dist\client\Mods\RunwayMP'))
        $backupOutput = [IO.Path]::GetFullPath((Join-Path $projectRoot ('dist\backups\package-' + [Guid]::NewGuid().ToString('N') + '\RunwayMP')))
        $backupBoundary = [IO.Path]::GetFullPath((Join-Path $projectRoot 'dist\backups')) + [IO.Path]::DirectorySeparatorChar
        if ($resolvedOutput -cne $expectedOutput -or !$backupOutput.StartsWith($backupBoundary, [StringComparison]::OrdinalIgnoreCase)) {
            throw 'Refusing to move package staging outside its explicit workspace paths.'
        }
        New-Item -ItemType Directory -Force -Path (Split-Path -Parent $backupOutput) | Out-Null
        Move-Item -LiteralPath $resolvedOutput -Destination $backupOutput
    }
    New-Item -ItemType Directory -Force -Path $clientOutput | Out-Null
    New-Item -ItemType Directory -Force -Path (Join-Path $clientOutput 'dlls') | Out-Null
    Copy-Item -LiteralPath (Join-Path $modOutput 'dlls\main.dll') -Destination (Join-Path $clientOutput 'dlls\main.dll') -Force
    Copy-Item -LiteralPath (Join-Path $modOutput 'enabled.txt') -Destination (Join-Path $clientOutput 'enabled.txt') -Force
    Copy-Item -LiteralPath (Join-Path $projectRoot 'config\client.json') -Destination (Join-Path $clientOutput 'client.json') -Force
    Write-Host "Client package ready: $projectRoot\dist\client\Mods\RunwayMP"
} finally { Pop-Location }

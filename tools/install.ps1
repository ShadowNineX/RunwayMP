param(
    [string]$GameDirectory = 'G:\SteamLibrary\steamapps\common\Neodash\Runway\Binaries\Win64',
    [ValidateSet('dx11', 'opengl', 'keep')][string]$GraphicsAPI = 'keep',
    [switch]$DevTools
)
$ErrorActionPreference = 'Stop'
$projectRoot = Split-Path $PSScriptRoot -Parent
$gameRoot = (Resolve-Path -LiteralPath $GameDirectory).Path
if (!(Test-Path -LiteralPath (Join-Path $gameRoot 'Runway-Win64-Shipping.exe'))) {
    throw 'GameDirectory does not contain the Neodash shipping executable.'
}
if (Get-Process -Name Runway-Win64-Shipping -ErrorAction SilentlyContinue) {
    throw 'Close Neodash before installing; no process was stopped.'
}
$sources = @{
    'Mods\RunwayMP\dlls\main.dll' = 'dist\client\Mods\RunwayMP\dlls\main.dll'
    'Mods\RunwayMP\client.json' = 'dist\client\Mods\RunwayMP\client.json'
}
if ($DevTools) {
    $sources['Mods\RunwayMP\dlls\main.dll'] = 'dist\dev-build\Mods\RunwayMP\dlls\main.dll'
    $sources['Mods\RunwayMP\client.json'] = 'config\client.json'
}
# client.json belongs to the operator. Package defaults only seed new installs.
if (Test-Path -LiteralPath (Join-Path $gameRoot 'Mods\RunwayMP\client.json')) {
    $sources.Remove('Mods\RunwayMP\client.json')
}
foreach ($relative in $sources.Keys) {
    if (!(Test-Path -LiteralPath (Join-Path $projectRoot $sources[$relative]))) {
        throw "Missing package file: $($sources[$relative]). Run tools/package.ps1 first."
    }
}
$backupRoot = Join-Path $projectRoot ('dist\backups\' + (Get-Date -Format 'yyyyMMdd-HHmmss-fff'))
foreach ($relative in $sources.Keys) {
    $target = Join-Path $gameRoot $relative
    if (Test-Path -LiteralPath $target) {
        $backup = Join-Path $backupRoot $relative
        New-Item -ItemType Directory -Force -Path (Split-Path $backup -Parent) | Out-Null
        Copy-Item -LiteralPath $target -Destination $backup
    }
    New-Item -ItemType Directory -Force -Path (Split-Path $target -Parent) | Out-Null
    Copy-Item -LiteralPath (Join-Path $projectRoot $sources[$relative]) -Destination $target -Force
}
$enabled = Join-Path $gameRoot 'Mods\RunwayMP\enabled.txt'
if (!(Test-Path -LiteralPath $enabled)) { New-Item -ItemType File -Path $enabled | Out-Null }
if ($GraphicsAPI -ne 'keep') {
    # The bundled GLFW/OpenGL backend crashed in glfwPollEventsWin32 during
    # multi-instance testing. DirectX uses UE4SS's other supported backend.
    $settingsPath = Join-Path $gameRoot 'UE4SS-settings.ini'
    if (Test-Path -LiteralPath $settingsPath) {
        New-Item -ItemType Directory -Force -Path $backupRoot | Out-Null
        Copy-Item -LiteralPath $settingsPath -Destination (Join-Path $backupRoot 'UE4SS-settings.ini')
        $settings = [IO.File]::ReadAllText($settingsPath)
        if ($settings -match '(?m)^GraphicsAPI\s*=') {
            $settings = $settings -replace '(?m)^GraphicsAPI\s*=.*$', "GraphicsAPI = $GraphicsAPI"
        } elseif ($settings.Contains('[Debug]')) {
            $settings = $settings.Replace('[Debug]', "[Debug]`r`nGraphicsAPI = $GraphicsAPI")
        } else { $settings += "`r`n[Debug]`r`nGraphicsAPI = $GraphicsAPI`r`n" }
    } else {
        $settings = "[Debug]`r`nGraphicsAPI = $GraphicsAPI`r`nGuiConsoleEnabled = 1`r`nGuiConsoleVisible = 1`r`n"
    }
    [IO.File]::WriteAllText($settingsPath, $settings)
}
Write-Host "Installed RunwayMP. Previous files backed up to $backupRoot"

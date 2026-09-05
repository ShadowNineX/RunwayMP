param(
    [string]$GameDirectory = 'G:\SteamLibrary\steamapps\common\Neodash\Runway\Binaries\Win64',
    [ValidateSet('dx11', 'opengl', 'keep')][string]$GraphicsAPI = 'dx11'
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
    'UE4SS.dll' = 'Binaries\Game__Shipping__Win64\UE4SS\UE4SS.dll'
    'dwmapi.dll' = 'Binaries\Game__Shipping__Win64\proxy\dwmapi.dll'
    'Mods\RunwayMP\dlls\main.dll' = 'dist\Mods\RunwayMP\dlls\main.dll'
    'Mods\RunwayMP\server\runwaymp.exe' = 'dist\Mods\RunwayMP\server\runwaymp.exe'
}
foreach ($relative in $sources.Keys) {
    if (!(Test-Path -LiteralPath (Join-Path $projectRoot $sources[$relative]))) {
        throw "Missing package file: $($sources[$relative]). Run tools/package.ps1 first."
    }
}
$backupRoot = Join-Path $projectRoot ('dist\backups\' + (Get-Date -Format 'yyyyMMdd-HHmmss-fff'))
if (!(Test-Path -LiteralPath (Join-Path $projectRoot 'dist\Mods\RunwayMP\server\server.cfg'))) {
    throw 'Missing packaged server.cfg. Run tools/package.ps1 first.'
}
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
$serverConfig = Join-Path $gameRoot 'Mods\RunwayMP\server\server.cfg'
if (!(Test-Path -LiteralPath $serverConfig)) {
    Copy-Item -LiteralPath (Join-Path $projectRoot 'dist\Mods\RunwayMP\server\server.cfg') -Destination $serverConfig
}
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

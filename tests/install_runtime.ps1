# Run the installer against a temporary fixture, never the installed game.
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot -Parent
$fixture = Join-Path $root ('dist/install-tests/' + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $fixture -Force | Out-Null
$preserved = @{
    'UE4SS.dll' = 'user-managed v3.0.1 runtime sentinel'
    'dwmapi.dll' = 'user-managed proxy sentinel'
    'UE4SS-settings.ini' = "[Debug]`nGraphicsAPI=dx11`nCustomSetting=preserve"
    'Mods/RunwayMP/client.json' = '{"master_url":"https://operator.example","allow_loopback_http":false}'
}
New-Item -ItemType File -Path (Join-Path $fixture 'Runway-Win64-Shipping.exe') | Out-Null
foreach ($name in $preserved.Keys) {
    $path = Join-Path $fixture $name
    New-Item -ItemType Directory -Path (Split-Path $path -Parent) -Force | Out-Null
    [IO.File]::WriteAllText($path, $preserved[$name])
}
& {
    # A running real game is irrelevant to this isolated fixture installation.
    function Get-Process { param([string]$Name) return $null }
    & (Join-Path $root 'tools/install.ps1') -GameDirectory $fixture
}
foreach ($name in $preserved.Keys) {
    if ([IO.File]::ReadAllText((Join-Path $fixture $name)) -cne $preserved[$name]) {
        throw "Installer overwrote user-managed file: $name"
    }
}
if (!(Test-Path -LiteralPath (Join-Path $fixture 'Mods/RunwayMP/dlls/main.dll'))) {
    throw 'Installer failed to install the mod itself.'
}
Write-Host 'Installer preserves UE4SS runtime, proxy, settings and client configuration.'

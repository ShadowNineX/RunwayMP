#requires -Version 7.0
[CmdletBinding()]
param(
    [ValidateRange(1, 16)][int]$Instances = 1,
    [switch]$Stop,
    [switch]$NoLaunch,
    [string]$CatalogPath,
    [string]$ContentDirectory,
    [string]$StateDirectory,
    [string]$PlatformStateDirectory,
    [ValidatePattern('^[A-Za-z0-9_-]{1,64}$')]
    [string]$CampaignRunId,
    [string]$CampaignRunDirectory,
    [ValidateScript({ $_ -gt 0 })]
    [long]$ContentBudgetBytes = 1073741824,
    [string]$GameDirectory = 'G:\SteamLibrary\steamapps\common\Neodash\Runway\Binaries\Win64'
)
$ErrorActionPreference = 'Stop'
$projectRoot = Split-Path $PSScriptRoot -Parent
$gameBinaryDirectory = [IO.Path]::GetFullPath($GameDirectory)
$gameRoot = [IO.Path]::GetFullPath((Join-Path $gameBinaryDirectory '..\..\..'))
$gameLauncher = Join-Path $gameRoot 'Runway.exe'
if ($CampaignRunId -or $CampaignRunDirectory) {
    if ($PSVersionTable.PSVersion -lt [version]'7.4') {
        throw 'Campaign coverage requires PowerShell 7.4 or newer to configure both client processes.'
    }
    if (!$CampaignRunId -or !$CampaignRunDirectory -or $Instances -ne 2 -or $Stop -or $NoLaunch) {
        throw 'Campaign coverage needs a run ID, a run directory, and exactly two clients.'
    }
    $CampaignRunDirectory = [IO.Path]::GetFullPath($CampaignRunDirectory)
    if (![IO.Path]::GetRelativePath($projectRoot, $CampaignRunDirectory).StartsWith('build\', [StringComparison]::OrdinalIgnoreCase)) {
        throw 'Put campaign run directories under the workspace build folder.'
    }
}
$stateDirectory = if ($StateDirectory) { [IO.Path]::GetFullPath($StateDirectory) } else { Join-Path $projectRoot 'dist\dev' }
$stateFile = Join-Path $stateDirectory 'local-server.json'
$settingsFile = Join-Path $stateDirectory 'platform-settings.json'
$platformStateDirectoryPath = if ($PlatformStateDirectory) { [IO.Path]::GetFullPath($PlatformStateDirectory) } else { Join-Path $projectRoot 'dist\platform-local' }
$platformStateFile = Join-Path $platformStateDirectoryPath 'master-state.json'
$platformScript = Join-Path $PSScriptRoot 'platform-local.ps1'

function Read-State([string]$Path) {
    if (Test-Path -LiteralPath $Path) { return Get-Content -LiteralPath $Path -Raw | ConvertFrom-Json }
    return $null
}
function Get-OwnedProcess($State) {
    if (!$State) { return $null }
    $process = Get-Process -Id $State.process_id -ErrorAction SilentlyContinue
    if (!$process) { return $null }
    try {
        $started = ([datetime]$State.process_started_utc).ToUniversalTime()
        if ($process.Path -eq $State.executable -and $process.StartTime.ToUniversalTime().Ticks -eq $started.Ticks) {
            return $process
        }
    } catch { }
    return $null
}
function Stop-OwnedServer {
    $state = Read-State $stateFile
    if (!$state) { Write-Host 'No task dev service is recorded; no process was stopped.'; return }
    # Old dev records represented owned relays and have no owns_platform field.
    if ($state.owns_platform -ne $false) {
        $process = Get-OwnedProcess $state
        if ($process) {
            Stop-Process -Id $process.Id
            $platform = Read-State $platformStateFile
            if ($platform -and $platform.process_id -eq $state.process_id -and
                $platform.process_started_utc -eq $state.process_started_utc) {
                Remove-Item -LiteralPath $platformStateFile -Force
            }
            Write-Host "Stopped task dev service PID $($process.Id)."
        }
    } else { Write-Host 'The existing local platform was reused and remains running.' }
    Remove-Item -LiteralPath $stateFile -Force
}
if ($Stop) { Stop-OwnedServer; return }

if (!(Test-Path -LiteralPath (Join-Path $gameBinaryDirectory 'Runway-Win64-Shipping.exe'))) {
    throw "GameDirectory does not contain Neodash: $gameBinaryDirectory"
}
if (!$NoLaunch -and (Get-Process -Name Runway-Win64-Shipping -ErrorAction SilentlyContinue)) {
    throw 'Close the existing game instances before starting another task dev session.'
}
if (!$NoLaunch -and !(Test-Path -LiteralPath $gameLauncher)) { throw "Missing launcher: $gameLauncher" }
$existing = Read-State $stateFile
if (Get-OwnedProcess $existing) { throw 'A task dev session is already recorded. Run task dev-stop before starting another.' }
if ($existing) { Remove-Item -LiteralPath $stateFile -Force }

$platform = Read-State $platformStateFile
$server = Get-OwnedProcess $platform
$ownsPlatform = $false
$settings = Read-State $settingsFile
if ($server -and $platform.backend -ne 'rust') {
    throw 'The recorded local platform is from an older build. Stop it explicitly with tools/platform-local.ps1 -Stop before starting the Rust platform.'
}
if ($server -and $CatalogPath -and (Resolve-Path -LiteralPath $CatalogPath).Path -ne $platform.catalog) {
    throw 'The running local platform uses another catalog. Stop it explicitly before changing catalogs.'
}
if ($server -and $ContentDirectory -and (Resolve-Path -LiteralPath $ContentDirectory).Path -ne $platform.content_directory) {
    throw 'The running local platform uses another content directory. Stop it explicitly before changing content.'
}
if ($server -and $PSBoundParameters.ContainsKey('ContentBudgetBytes') -and $ContentBudgetBytes -ne $platform.content_budget_bytes) {
    throw 'The running local platform uses another content budget. Stop it explicitly before changing the budget.'
}
if (!$server) {
    if (!$CatalogPath) {
        # A fresh local service always derives the stock campaign catalog from
        # the installed CSVs. Do not silently reuse a remembered draft.
        $manifest = Join-Path $projectRoot 'config\campaign-identities.json'
        $levels = Join-Path $gameRoot 'Runway\Content\external\levels'
        if (!(Test-Path -LiteralPath $manifest -PathType Leaf)) { throw "Missing campaign identity manifest: $manifest" }
        if (!(Test-Path -LiteralPath $levels -PathType Container)) { throw "Missing installed campaign levels: $levels" }
        New-Item -ItemType Directory -Force -Path $stateDirectory | Out-Null
        $CatalogPath = Join-Path $stateDirectory 'local-campaign-catalog.json'
        Push-Location $projectRoot
        try {
            $catalogJson = & cargo run --quiet --locked --bin catalog_inventory -- local-campaign $manifest $levels
            if ($LASTEXITCODE -ne 0) { throw 'Installed campaign catalog generation failed.' }
            ($catalogJson -join "`n") | Set-Content -LiteralPath $CatalogPath -Encoding utf8NoBOM
        } finally { Pop-Location }
    }
    $startOptions = @{Start = $true; LocalDevAuth = $true; CatalogPath = $CatalogPath}
    $startOptions.StateDirectory = $platformStateDirectoryPath
    $previous = if ($settings) { $settings } else { $platform }
    if (!$ContentDirectory -and $previous) { $ContentDirectory = $previous.content_directory }
    if ($ContentDirectory) { $startOptions.ContentDirectory = $ContentDirectory }
    if (!$PSBoundParameters.ContainsKey('ContentBudgetBytes') -and $previous -and $previous.content_budget_bytes) {
        $ContentBudgetBytes = [long]$previous.content_budget_bytes
    }
    $startOptions.ContentBudgetBytes = $ContentBudgetBytes
    if ($previous) {
        $startOptions.HttpPort = ([uri]$previous.master_url).Port
        $startOptions.WorkerBasePort = [int]$previous.worker_base_port
        $startOptions.MaxRooms = [int]$previous.worker_last_port - [int]$previous.worker_base_port + 1
        $startOptions.SteamApiPath = $previous.steam_api
    }
    & $platformScript @startOptions
    $platform = Read-State $platformStateFile
    $server = Get-OwnedProcess $platform
    if (!$server) { throw 'Local platform startup did not produce a verified process.' }
    $ownsPlatform = $true
}

if (!$NoLaunch -and !$platform.local_dev_auth) {
    throw 'Two-instance dev testing needs the loopback local-dev platform. Stop the existing local platform and rerun task dev.'
}

New-Item -ItemType Directory -Force -Path $stateDirectory | Out-Null
try {
    $master = [uri]$platform.master_url
    if ($master.Scheme -ne 'http' -or $master.Host -ne '127.0.0.1' -or $master.UserInfo -or
        $master.AbsolutePath -ne '/' -or $master.Query -or $master.Fragment) { throw 'Local platform state has an invalid loopback master URL.' }
    $catalog = Invoke-RestMethod -Uri "$($platform.master_url)/v1/catalog" -TimeoutSec 5
    if ($null -eq $catalog.maps) { throw 'The local service did not return a multiplayer catalog.' }
    [ordered]@{
        catalog = $platform.catalog; steam_api = $platform.steam_api; master_url = $platform.master_url
        content_directory = $platform.content_directory; content_budget_bytes = $platform.content_budget_bytes
        worker_base_port = $platform.worker_base_port; worker_last_port = $platform.worker_last_port
    } | ConvertTo-Json | Set-Content -LiteralPath $settingsFile -Encoding utf8NoBOM
    [ordered]@{
        process_id = $server.Id; executable = $platform.executable
        process_started_utc = $platform.process_started_utc; owns_platform = $ownsPlatform
    } | ConvertTo-Json | Set-Content -LiteralPath $stateFile -Encoding utf8NoBOM

    $clientPath = Join-Path $gameBinaryDirectory 'Mods\RunwayMP\client.json'
    $client = if (Test-Path -LiteralPath $clientPath) {
        Get-Content -LiteralPath $clientPath -Raw | ConvertFrom-Json -AsHashtable
    } else { @{} }
    if ($client -isnot [System.Collections.IDictionary]) { throw 'Installed client.json must contain a JSON object.' }
    $client.master_url = $platform.master_url
    $client.allow_loopback_http = $true
    $client.local_dev_auth = [bool]$platform.local_dev_auth
    if (Test-Path -LiteralPath $clientPath) {
        $backup = Join-Path $projectRoot ('dist\backups\dev-config-' + (Get-Date -Format 'yyyyMMdd-HHmmss-fff'))
        New-Item -ItemType Directory -Path $backup -Force | Out-Null
        Copy-Item -LiteralPath $clientPath -Destination (Join-Path $backup 'client.json')
    }
    New-Item -ItemType Directory -Path (Split-Path $clientPath -Parent) -Force | Out-Null
    $client | ConvertTo-Json -Depth 32 | Set-Content -LiteralPath $clientPath -Encoding utf8NoBOM
    $installed = Get-Content -LiteralPath $clientPath -Raw | ConvertFrom-Json
    if ($installed.master_url -ne $platform.master_url -or $installed.allow_loopback_http -ne $true) {
        throw 'Development client configuration verification failed.'
    }
    Write-Host "RunwayMP lobby service verified: $($platform.master_url)"
    Write-Host "Client configured: $clientPath"
    Write-Host 'Open Multiplayer in Neodash to use lobbies, parties and Quick Play.'
    if ($NoLaunch) { return }

    Set-Content -LiteralPath (Join-Path $gameBinaryDirectory 'steam_appid.txt') -Value 1514950
    $shippingExecutable = Join-Path $gameBinaryDirectory 'Runway-Win64-Shipping.exe'
    $games = @()
    foreach ($index in 1..$Instances) {
        $priorGames = @(Get-Process -Name 'Runway-Win64-Shipping' -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq $shippingExecutable } | Select-Object -ExpandProperty Id)
        $launchTime = Get-Date
        $launchOptions = @{
            FilePath = $gameLauncher
            WorkingDirectory = $gameRoot
            ArgumentList = '-ALLOW_MULTIPLE_INSTANCES -windowed -ResX=1280 -ResY=720'
        }
        if ($CampaignRunId) {
            # Each automation client gets its own Unreal save directory.
            # The shipping game must not share the operator's progress files.
            $role = if ($index -eq 1) { 'host' } else { 'guest' }
            $profilePath = Join-Path $CampaignRunDirectory "profile-$role"
            [IO.Directory]::CreateDirectory($profilePath) | Out-Null
            $launchOptions.ArgumentList += " -NoSteam -UserDir=`"$profilePath`""
            $launchOptions.Environment = @{
                RUNWAYMP_CAMPAIGN_RUN_ID = $CampaignRunId
                RUNWAYMP_CAMPAIGN_ROLE = $role
                RUNWAYMP_CAMPAIGN_COMMAND = Join-Path $CampaignRunDirectory 'command.json'
            }
        }
        Start-Process @launchOptions | Out-Null
        $game = $null
        foreach ($attempt in 1..40) {
            Start-Sleep -Milliseconds 500
            $game = Get-Process -Name 'Runway-Win64-Shipping' -ErrorAction SilentlyContinue |
                Where-Object { $_.Id -notin $priorGames -and $_.Path -eq $shippingExecutable -and $_.StartTime -ge $launchTime.AddSeconds(-2) } |
                Select-Object -First 1
            if ($game) { break }
        }
        if (!$game) { throw "Game instance $index did not produce a new Runway-Win64-Shipping process within 20 seconds." }
        $games += $game
    }
    Write-Host "Launched $Instances game instance(s). Keep this terminal open; a service started by this task stops after all instances close."
    while ($true) {
        if ($server.HasExited) { throw 'The local lobby service exited unexpectedly. Check dist/platform-local logs.' }
        if (@($games | Where-Object { -not $_.HasExited }).Count -eq 0) { break }
        Start-Sleep -Seconds 1
    }
} finally {
    if ($ownsPlatform -and (Get-OwnedProcess $platform)) {
        # Stop only this exact process, even if another launcher replaced its state.
        Stop-Process -Id $platform.process_id
        $current = Read-State $platformStateFile
        if ($current -and $current.process_id -eq $platform.process_id -and
            $current.process_started_utc -eq $platform.process_started_utc) {
            Remove-Item -LiteralPath $platformStateFile -Force
        }
        Write-Host 'Stopped the local platform started by this task dev session.'
    }
    Remove-Item -LiteralPath $stateFile -Force -ErrorAction SilentlyContinue
}

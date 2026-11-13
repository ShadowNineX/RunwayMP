[CmdletBinding(DefaultParameterSetName = 'Status')]
param(
    [string]$StateDirectory,
    [Parameter(Mandatory, ParameterSetName = 'Start')]
    [string]$CatalogPath,
    [Parameter(ParameterSetName = 'Start')]
    [string]$ContentDirectory,
    [Parameter(ParameterSetName = 'Start')]
    [ValidateScript({ $_ -gt 0 })]
    [long]$ContentBudgetBytes = 1073741824,
    [Parameter(ParameterSetName = 'Start')]
    [string]$SteamApiPath,
    [Parameter(Mandatory, ParameterSetName = 'Start')]
    [switch]$Start,
    [Parameter(ParameterSetName = 'Start')]
    [switch]$LocalDevAuth,
    [Parameter(Mandatory, ParameterSetName = 'Stop')]
    [switch]$Stop,
    [Parameter(ParameterSetName = 'Status')]
    [switch]$Status,
    [Parameter(ParameterSetName = 'Start')]
    [ValidateRange(1, 65535)]
    [int]$HttpPort = 13001,
    [Parameter(ParameterSetName = 'Start')]
    [ValidateRange(1, 65532)]
    [int]$WorkerBasePort = 18800,
    [Parameter(ParameterSetName = 'Start')]
    [ValidateRange(1, 32)]
    [int]$MaxRooms = 4
)

$ErrorActionPreference = 'Stop'

$projectRoot = Split-Path $PSScriptRoot -Parent
$stateDirectory = if ($StateDirectory) { [IO.Path]::GetFullPath($StateDirectory) } else { Join-Path $projectRoot 'dist\platform-local' }
$stateFile = Join-Path $stateDirectory 'master-state.json'
$operatorPath = Join-Path $stateDirectory 'runwaymp.exe'
$helperPath = Join-Path $stateDirectory 'SteamAuthHelper.exe'
$keyPath = Join-Path $stateDirectory 'admission-key.bin'
$clientConfigPath = Join-Path $stateDirectory 'client.json'

function Get-OwnedProcess($State) {
    if ($null -eq $State -or $null -eq $State.process_id) { return $null }
    $process = Get-Process -Id $State.process_id -ErrorAction SilentlyContinue
    if ($null -eq $process) { return $null }
    try {
        $sameExecutable = [IO.Path]::GetFullPath($process.Path) -eq [IO.Path]::GetFullPath([string]$State.executable)
        # ConvertFrom-Json may materialize ISO 8601 values as DateTime. Compare
        # normalized ticks instead of serializing that value through the local
        # culture, which would otherwise make our own state look stale.
        $recordedStart = if ($State.process_started_utc -is [datetime]) {
            $State.process_started_utc.ToUniversalTime()
        } else {
            [datetime]::Parse([string]$State.process_started_utc, [Globalization.CultureInfo]::InvariantCulture, [Globalization.DateTimeStyles]::RoundtripKind).ToUniversalTime()
        }
        $sameStart = $process.StartTime.ToUniversalTime().Ticks -eq $recordedStart.Ticks
        if ($sameExecutable -and $sameStart) { return $process }
    } catch { }
    return $null
}

function Read-State {
    if (!(Test-Path -LiteralPath $stateFile)) { return $null }
    try { return Get-Content -LiteralPath $stateFile -Raw | ConvertFrom-Json }
    catch { throw "Local platform state is unreadable: $stateFile" }
}

function Show-Status {
    $state = Read-State
    if ($null -eq $state) {
        Write-Host "RunwayMP local platform is stopped. State directory: $stateDirectory"
        return
    }
    $process = Get-OwnedProcess $state
    if ($null -eq $process) {
        Write-Host "RunwayMP local platform has stale state (PID $($state.process_id) is not this launcher). No process was stopped."
        return
    }
    Write-Host "RunwayMP local platform is running (PID $($process.Id))."
    Write-Host "Master: $($state.master_url)"
    Write-Host "Workers: UDP $($state.worker_base_port)-$($state.worker_last_port)"
    Write-Host "Logs: $($state.stdout_log) and $($state.stderr_log)"
    Write-Host "Generated client config: $($state.client_config)"
}

function Stop-OwnedPlatform {
    $state = Read-State
    if ($null -eq $state) {
        Write-Host 'No local platform state exists; no process was stopped.'
        return
    }
    $process = Get-OwnedProcess $state
    if ($null -eq $process) {
        Write-Host 'The recorded process is not running or does not match this launcher; no process was stopped.'
        Remove-Item -LiteralPath $stateFile -Force
        return
    }
    Stop-Process -Id $process.Id
    Remove-Item -LiteralPath $stateFile -Force
    Write-Host "Stopped RunwayMP local platform PID $($process.Id)."
}

function Test-AvailableTcpPort([int]$Port) {
    $listener = $null
    try {
        $listener = [Net.Sockets.TcpListener]::new([Net.IPAddress]::Loopback, $Port)
        $listener.Start()
    } catch {
        throw "TCP port $Port is unavailable. The launcher will not stop another process."
    } finally {
        if ($null -ne $listener) { $listener.Stop() }
    }
}

function Test-AvailableUdpPort([int]$Port) {
    $client = $null
    try {
        $client = [Net.Sockets.UdpClient]::new([Net.IPEndPoint]::new([Net.IPAddress]::Loopback, $Port))
    } catch {
        throw "UDP worker port $Port is unavailable. The launcher will not stop another process."
    } finally {
        if ($null -ne $client) { $client.Dispose() }
    }
}

function Find-SteamApi([string]$RequestedPath) {
    $candidates = @()
    if (![string]::IsNullOrWhiteSpace($RequestedPath)) { $candidates += $RequestedPath }
    $candidates += @(
        'G:\SteamLibrary\steamapps\common\Neodash\Engine\Binaries\ThirdParty\Steamworks\Steamv147\Win64\steam_api64.dll'
    )
    foreach ($candidate in $candidates) {
        if (Test-Path -LiteralPath $candidate -PathType Leaf) {
            return (Resolve-Path -LiteralPath $candidate).Path
        }
    }
    if (![string]::IsNullOrWhiteSpace($RequestedPath)) {
        throw "SteamApiPath does not name a file: $RequestedPath"
    }
    throw 'Could not find Neodash steam_api64.dll. Supply -SteamApiPath with the game Steam API DLL.'
}

function New-AdmissionKeyIfMissing {
    if (Test-Path -LiteralPath $keyPath) {
        if ((Get-Item -LiteralPath $keyPath).Length -lt 32) { throw "Existing admission key is too short: $keyPath" }
        return
    }
    $bytes = [byte[]]::new(64)
    [Security.Cryptography.RandomNumberGenerator]::Fill($bytes)
    [IO.File]::WriteAllBytes($keyPath, $bytes)
    Write-Host "Created a new local admission key: $keyPath"
}

function Find-BuiltHelper {
    $target = Join-Path $projectRoot 'target\release\steam_auth_helper.exe'
    if (!(Test-Path -LiteralPath $target -PathType Leaf)) { throw "Cargo did not produce the Steam helper: $target" }
    return (Resolve-Path -LiteralPath $target).Path
}

function Quote-CommandValue([string]$Value) {
    return '"' + $Value.Replace('"', '\"') + '"'
}

if ($Stop) {
    Stop-OwnedPlatform
    return
}
if ($PSCmdlet.ParameterSetName -eq 'Status') {
    Show-Status
    return
}

$catalog = (Resolve-Path -LiteralPath $CatalogPath -ErrorAction Stop).Path
if (!(Test-Path -LiteralPath $catalog -PathType Leaf)) { throw "CatalogPath does not name a file: $CatalogPath" }
if ((Get-Item -LiteralPath $catalog).Length -lt 2) { throw "CatalogPath is empty: $catalog" }
$contentDirectoryPath = ''
if ($ContentDirectory) {
    $contentDirectoryPath = (Resolve-Path -LiteralPath $ContentDirectory -ErrorAction Stop).Path
    if (!(Test-Path -LiteralPath $contentDirectoryPath -PathType Container)) { throw 'ContentDirectory must name an existing directory.' }
}
if ($WorkerBasePort + $MaxRooms - 1 -gt 65535) { throw 'WorkerBasePort plus MaxRooms exceeds the UDP port range.' }

$existing = Read-State
if ($null -ne $existing) {
    $existingProcess = Get-OwnedProcess $existing
    if ($null -ne $existingProcess) { throw "RunwayMP local platform is already running (PID $($existingProcess.Id)). Use -Stop first." }
    Remove-Item -LiteralPath $stateFile -Force
}

$steamApi = if ($LocalDevAuth) { '' } else { Find-SteamApi $SteamApiPath }
Test-AvailableTcpPort $HttpPort
foreach ($port in $WorkerBasePort..($WorkerBasePort + $MaxRooms - 1)) { Test-AvailableUdpPort $port }

New-Item -ItemType Directory -Force -Path $stateDirectory | Out-Null
New-AdmissionKeyIfMissing

Push-Location $projectRoot
try {
    $cargoTarget = if ($env:CARGO_TARGET_DIR) { [IO.Path]::GetFullPath($env:CARGO_TARGET_DIR) } else { Join-Path $projectRoot 'target' }
    $cargoArgs = @('build', '--locked', '--release', '-p', 'runwaymp-server', '--bin', 'runwaymp-server', '--target-dir', $cargoTarget)
    if ($LocalDevAuth) { $cargoArgs += @('--features', 'dev-tools') }
    & cargo @cargoArgs
    if ($LASTEXITCODE -ne 0) { throw 'Operator build failed.' }
    $builtOperator = if ($env:CARGO_BUILD_TARGET) { Join-Path $cargoTarget "$($env:CARGO_BUILD_TARGET)\release\runwaymp-server.exe" } else { Join-Path $cargoTarget 'release\runwaymp-server.exe' }
    if (!(Test-Path -LiteralPath $builtOperator -PathType Leaf)) { throw "Cargo did not produce the operator: $builtOperator" }
    Copy-Item -LiteralPath $builtOperator -Destination $operatorPath -Force
} finally { Pop-Location }

if (!$LocalDevAuth) {
    Push-Location $projectRoot
    try {
        & cargo build --locked --release --bin steam_auth_helper
        if ($LASTEXITCODE -ne 0) { throw 'SteamAuthHelper build failed.' }
    } finally { Pop-Location }
    Copy-Item -LiteralPath (Find-BuiltHelper) -Destination $helperPath -Force
}

$masterUrl = "http://127.0.0.1:$HttpPort"
@{ master_url = $masterUrl; allow_loopback_http = $true; local_dev_auth = [bool]$LocalDevAuth } |
    ConvertTo-Json | Set-Content -LiteralPath $clientConfigPath -Encoding utf8

$stamp = Get-Date -Format 'yyyyMMdd-HHmmss'
$stdoutLog = Join-Path $stateDirectory "master-$stamp.stdout.log"
$stderrLog = Join-Path $stateDirectory "master-$stamp.stderr.log"
$arguments = @(
    '--config=', '--role', 'master',
    "--catalog=$(Quote-CommandValue $catalog)",
    "--steam-helper=$(Quote-CommandValue $helperPath)",
    "--admission-key-file=$(Quote-CommandValue $keyPath)",
    '--advertise-host', '127.0.0.1',
    '--http-address', "127.0.0.1:$HttpPort",
    '--worker-base-port', "$WorkerBasePort",
    '--max-rooms', "$MaxRooms"
)
if ($LocalDevAuth) { $arguments += '--local-dev-auth' }
if ($contentDirectoryPath) {
    $arguments += "--content-dir=$(Quote-CommandValue $contentDirectoryPath)"
    $arguments += "--content-budget-bytes=$ContentBudgetBytes"
}

$previousSteamApi = $env:RUNWAYMP_STEAM_API_DLL
try {
    if (!$LocalDevAuth) {
        $env:RUNWAYMP_STEAM_API_DLL = $steamApi
        $probe = (& $helperPath '--probe-login' 2>&1 | Out-String)
        if ($LASTEXITCODE -ne 0 -or $probe -notmatch '"runtime_ready"\s*:\s*true' -or $probe -notmatch '"logged_on"\s*:\s*true') {
            throw "SteamAuthHelper probe failed. $probe"
        }
    }
    $master = Start-Process -FilePath $operatorPath -WorkingDirectory $stateDirectory -ArgumentList $arguments -WindowStyle Hidden -RedirectStandardOutput $stdoutLog -RedirectStandardError $stderrLog -PassThru
} finally {
    if ($null -eq $previousSteamApi) { Remove-Item Env:RUNWAYMP_STEAM_API_DLL -ErrorAction SilentlyContinue }
    else { $env:RUNWAYMP_STEAM_API_DLL = $previousSteamApi }
}

$state = [ordered]@{
    backend = 'rust'
    process_id = $master.Id
    executable = (Resolve-Path -LiteralPath $operatorPath).Path
    process_started_utc = $master.StartTime.ToUniversalTime().ToString('o')
    master_url = $masterUrl
    worker_base_port = $WorkerBasePort
    worker_last_port = $WorkerBasePort + $MaxRooms - 1
    catalog = $catalog
    content_directory = $contentDirectoryPath
    content_budget_bytes = $ContentBudgetBytes
    steam_api = $steamApi
    local_dev_auth = [bool]$LocalDevAuth
    stdout_log = $stdoutLog
    stderr_log = $stderrLog
    client_config = $clientConfigPath
    started_at_utc = (Get-Date).ToUniversalTime().ToString('o')
}
$state | ConvertTo-Json | Set-Content -LiteralPath $stateFile -Encoding utf8

$ready = $false
foreach ($attempt in 1..40) {
    Start-Sleep -Milliseconds 250
    if ($master.HasExited) {
        $errorText = if (Test-Path -LiteralPath $stderrLog) { Get-Content -LiteralPath $stderrLog -Raw } else { '' }
        Remove-Item -LiteralPath $stateFile -Force -ErrorAction SilentlyContinue
        throw "Local master exited before it was ready. $errorText"
    }
    try {
        $response = Invoke-WebRequest -UseBasicParsing -Uri "$masterUrl/v1/catalog" -TimeoutSec 1
        if ($response.StatusCode -eq 200) { $ready = $true; break }
    } catch { }
}
if (!$ready) {
    Stop-Process -Id $master.Id -ErrorAction SilentlyContinue
    Remove-Item -LiteralPath $stateFile -Force -ErrorAction SilentlyContinue
    throw "Local master did not answer at $masterUrl/v1/catalog within 10 seconds. See $stderrLog"
}

Write-Host "RunwayMP local master is ready: $masterUrl (PID $($master.Id))"
Write-Host "Worker UDP range: $WorkerBasePort-$($WorkerBasePort + $MaxRooms - 1)"
Write-Host "Generated client config for manual installation: $clientConfigPath"
Write-Host "Logs: $stdoutLog and $stderrLog"

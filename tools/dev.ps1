[CmdletBinding()]
param(
    [ValidateRange(1, 16)]
    [int]$Instances = 1,
    [switch]$Stop,
    [switch]$NoLaunch,
    [string]$ServerConfigPath
)

$ErrorActionPreference = 'Stop'

$projectRoot = Split-Path $PSScriptRoot -Parent
$gameRoot = 'G:\SteamLibrary\steamapps\common\Neodash'
$gameBinaryDirectory = Join-Path $gameRoot 'Runway\Binaries\Win64'
$gameLauncher = Join-Path $gameRoot 'Runway.exe'
$serverDirectory = Join-Path $projectRoot 'server'
$serverExecutable = Join-Path $serverDirectory 'runwaymp-dev.exe'
$serverConfig = if ([string]::IsNullOrWhiteSpace($ServerConfigPath)) {
    Join-Path $serverDirectory 'server.cfg'
} else {
    [IO.Path]::GetFullPath($ServerConfigPath)
}
$stateDirectory = Join-Path $projectRoot 'dist\dev'
$stateFile = Join-Path $stateDirectory 'local-server.json'

function Get-ConfigValue([string]$Name, [string]$Default) {
    if (!(Test-Path -LiteralPath $serverConfig)) { return $Default }
    foreach ($line in Get-Content -LiteralPath $serverConfig) {
        if ($line -match ('^\s*' + [regex]::Escape($Name) + '\s*=\s*"?([^"#\s]+)"?\s*(?:#.*)?$')) {
            return $Matches[1]
        }
    }
    return $Default
}

function Test-OwnedProcess($Process, $State) {
    if (!$Process -or !$State) { return $false }
    try {
        return $Process.Path -eq $State.executable -and
            $Process.StartTime.ToUniversalTime().ToString('o') -eq $State.process_started_utc
    } catch {
        return $false
    }
}

function Stop-OwnedServer {
    if (!(Test-Path -LiteralPath $stateFile)) {
        Write-Host 'No task dev local-server state file found; no server was stopped.'
        return
    }

    $state = Get-Content -LiteralPath $stateFile -Raw | ConvertFrom-Json
    $process = Get-Process -Id $state.process_id -ErrorAction SilentlyContinue
    if (Test-OwnedProcess $process $state) {
        Stop-Process -Id $process.Id
        Write-Host "Stopped task dev relay process $($process.Id)."
    } else {
        Write-Host 'The recorded relay is no longer running; no process was stopped.'
    }
    Remove-Item -LiteralPath $stateFile -Force -ErrorAction SilentlyContinue
}

if ($Stop) {
    Stop-OwnedServer
    return
}

foreach ($path in @($gameLauncher, $serverConfig)) {
    if (!(Test-Path -LiteralPath $path)) { throw "Required dev file is missing: $path. Run tools/install.ps1 first." }
}
if (!(Test-Path -LiteralPath $serverExecutable)) {
    $previousLocation = Get-Location
    try {
        Set-Location $serverDirectory
        & go build -o $serverExecutable .
        if ($LASTEXITCODE -ne 0) { throw 'Local development relay build failed.' }
    } finally { Set-Location $previousLocation }
}

if (Test-Path -LiteralPath $stateFile) {
    $existing = Get-Content -LiteralPath $stateFile -Raw | ConvertFrom-Json
    $existingProcess = Get-Process -Id $existing.process_id -ErrorAction SilentlyContinue
    if (Test-OwnedProcess $existingProcess $existing) {
        throw "A task dev relay is already recorded (PID $($existing.process_id)). Use 'task dev-stop' or stop that test first."
    }
    Remove-Item -LiteralPath $stateFile -Force
}

$enetPort = [int](Get-ConfigValue 'enet_port' '7777')
$httpAddress = Get-ConfigValue 'http_address' ':3000'
$httpPort = [int]($httpAddress -replace '^.*:', '')
if ($enetPort -lt 1 -or $enetPort -gt 65535 -or $httpPort -lt 1 -or $httpPort -gt 65535) {
    throw "Invalid ports in $serverConfig."
}

$udpListener = Get-NetUDPEndpoint -LocalPort $enetPort -ErrorAction SilentlyContinue | Select-Object -First 1
if ($udpListener) {
    throw "UDP port $enetPort is already in use by PID $($udpListener.OwningProcess). task dev will not stop an existing server."
}
$tcpListener = Get-NetTCPConnection -LocalPort $httpPort -State Listen -ErrorAction SilentlyContinue | Select-Object -First 1
if ($tcpListener) {
    throw "HTTP port $httpPort is already in use by PID $($tcpListener.OwningProcess). task dev will not stop an existing server."
}

New-Item -ItemType Directory -Force -Path $stateDirectory | Out-Null
$stamp = Get-Date -Format 'yyyyMMdd-HHmmss'
$stdoutLog = Join-Path $stateDirectory "server-$stamp.stdout.log"
$stderrLog = Join-Path $stateDirectory "server-$stamp.stderr.log"
$serverArguments = "--config=`"$serverConfig`""
$server = Start-Process -FilePath $serverExecutable -WorkingDirectory $serverDirectory -ArgumentList $serverArguments -WindowStyle Hidden -RedirectStandardOutput $stdoutLog -RedirectStandardError $stderrLog -PassThru
[pscustomobject]@{
    process_id = $server.Id
    executable = $serverExecutable
    process_started_utc = $server.StartTime.ToUniversalTime().ToString('o')
    enet_port = $enetPort
    http_port = $httpPort
    started_at = (Get-Date).ToString('o')
} | ConvertTo-Json | Set-Content -LiteralPath $stateFile -Encoding utf8

$serverStarted = $true
try {
    $ready = $false
    foreach ($attempt in 1..40) {
        Start-Sleep -Milliseconds 250
        if ($server.HasExited) {
            $errorText = if (Test-Path -LiteralPath $stderrLog) { Get-Content -LiteralPath $stderrLog -Raw } else { '' }
            throw "The task dev relay exited before it was ready. $errorText"
        }
        try {
            $response = Invoke-WebRequest -UseBasicParsing -Uri "http://127.0.0.1:$httpPort/api/status" -TimeoutSec 1
            if ($response.StatusCode -eq 200) { $ready = $true; break }
        } catch { }
    }
    if (!$ready) { throw "The relay did not answer at http://127.0.0.1:$httpPort/api/status within 10 seconds." }

    Write-Host "RunwayMP local relay is ready: UDP $enetPort, status http://127.0.0.1:$httpPort/api/status"
    Write-Host "Logs: $stdoutLog and $stderrLog"
    Write-Host 'In every game instance, use Join server with 127.0.0.1 and this UDP port. Do not use Host locally; task dev already owns this relay.'
    if ($NoLaunch) { return }

    Set-Content -LiteralPath (Join-Path $gameBinaryDirectory 'steam_appid.txt') -Value 1585250
    $shippingExecutable = Join-Path $gameBinaryDirectory 'Runway-Win64-Shipping.exe'
    $games = @()
    foreach ($index in 1..$Instances) {
        $priorGames = @(Get-Process -Name 'Runway-Win64-Shipping' -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq $shippingExecutable } | Select-Object -ExpandProperty Id)
        $launchTime = Get-Date
        Start-Process -FilePath $gameLauncher -WorkingDirectory $gameRoot -ArgumentList '-ALLOW_MULTIPLE_INSTANCES -windowed -ResX=1280 -ResY=720' -WindowStyle Hidden | Out-Null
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
    Write-Host "Launched $Instances game instance(s). Keep this terminal open; the relay stops after all instances close."
    while ($true) {
        if ($server.HasExited) { throw 'The task dev relay exited unexpectedly. See the relay logs above.' }
        if (($games | Where-Object { -not $_.HasExited }).Count -eq 0) { break }
        Start-Sleep -Seconds 1
    }
} finally {
    if ($serverStarted) {
        $runningServer = Get-Process -Id $server.Id -ErrorAction SilentlyContinue
        if (Test-OwnedProcess $runningServer ([pscustomobject]@{
            executable = $serverExecutable
            process_started_utc = $server.StartTime.ToUniversalTime().ToString('o')
        })) { Stop-Process -Id $server.Id }
        Remove-Item -LiteralPath $stateFile -Force -ErrorAction SilentlyContinue
        Write-Host 'Stopped the relay started by this task dev session.'
    }
}

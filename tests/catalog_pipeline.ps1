#requires -Version 7.0
# Uses synthetic metadata and an isolated local platform. Never launches games.
$ErrorActionPreference = 'Stop'
$projectRoot = Split-Path -Parent $PSScriptRoot
$fixture = Join-Path $projectRoot ('build/prototype/catalog-pipeline-tests/' + [Guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $fixture | Out-Null
$cache = Join-Path $fixture 'content'
$platformState = Join-Path $fixture 'platform'
$devState = Join-Path $fixture 'dev'
New-Item -ItemType Directory -Path $cache | Out-Null
$csv = "metadata,difficultyMultiplier,0.8,associatedSong,None,isCampaign,0`nVectorVariables,heightFogColor,0,0.1,0.2,sunColor,1,0,0`ndeleterPoints,timePoints,0,1,posPoints,1,2`nstartLine,1,2,3,0,0,0,1,1,1`nfinishLine,10,0,0,0,0,0,1,1,1`nmultiCube,5,1,2,0,0,0,1,1,1`n"
$bytes = [Text.Encoding]::UTF8.GetBytes($csv)
$hash = [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($bytes)).ToLowerInvariant()
[IO.File]::WriteAllBytes((Join-Path $cache $hash), $bytes)
$campaign = Join-Path $fixture 'campaign.json'
$online = Join-Path $fixture 'online.json'
$metadata = Join-Path $fixture 'fixture-approvals.json'
$catalog = Join-Path $fixture 'catalog.json'
Set-Content -LiteralPath $campaign -Value '[]' -Encoding utf8NoBOM
@(@{ source='custom_server_public'; source_identity='https://fixture.invalid'; encoded_id='UGlwZWxpbmU='; encoded_author=''; sha256=$hash; bytes=$bytes.Length; approval_required=$true }) |
    ConvertTo-Json -AsArray | Set-Content -LiteralPath $online -Encoding utf8NoBOM
$tcp = [Net.Sockets.TcpListener]::new([Net.IPAddress]::Loopback, 0)
$tcp.Start(); $httpPort = $tcp.LocalEndpoint.Port; $tcp.Stop()
$udp = [Net.Sockets.UdpClient]::new([Net.IPEndPoint]::new([Net.IPAddress]::Loopback, 0))
$workerPort = $udp.Client.LocalEndPoint.Port; $udp.Dispose()
$baseUrl = "http://127.0.0.1:$httpPort"
$platformScript = Join-Path $projectRoot 'tools/platform-local.ps1'
Push-Location $projectRoot
try {
    $templateJson = & cargo run --quiet --locked --bin catalog_build -- metadata-template --campaign $campaign --online $online
    if ($LASTEXITCODE -ne 0) { throw 'Approval template generation failed.' }
    $template = ($templateJson -join "`n") | ConvertFrom-Json
    if ($template.approvals.Count -ne 1 -or $template.approvals[0].approved -or $null -ne $template.approvals[0].start) { throw 'Template was silently approved.' }
    # Deliberately synthetic integration fixture, never native qualification.
    $entry = $template.approvals[0]
    $entry.approved = $true
    $entry.evidence = 'TEST FIXTURE ONLY: synthetic bounds, not game qualification'
    $entry.start = @(1.0, 2.0, 3.0); $entry.rotation = @(0.0, 0.0, 0.0)
    $entry.finish_min = @(8.0, -4.0, -4.0); $entry.finish_max = @(12.0, 4.0, 4.0)
    $entry.modes = @('retry')
    $template | ConvertTo-Json -Depth 8 | Set-Content -LiteralPath $metadata -Encoding utf8NoBOM
    $json = & cargo run --quiet --locked --bin catalog_build -- --campaign $campaign --online $online --approvals $metadata --content-base-url $baseUrl --allow-loopback-http
    if ($LASTEXITCODE -ne 0) { throw 'Fixture catalog build failed.' }
    $json | Set-Content -LiteralPath $catalog -Encoding utf8NoBOM
    & $platformScript -Start -LocalDevAuth -CatalogPath $catalog -ContentDirectory $cache -StateDirectory $platformState -HttpPort $httpPort -WorkerBasePort $workerPort -MaxRooms 1
    $state = Get-Content -LiteralPath (Join-Path $platformState 'master-state.json') -Raw | ConvertFrom-Json
    $processBefore = Get-Process -Id $state.process_id
    if ($state.content_directory -ne (Resolve-Path -LiteralPath $cache).Path) { throw 'Launcher lost the content directory.' }
    $listing = Invoke-RestMethod -Uri "$baseUrl/v1/catalog" -TimeoutSec 5
    if ($listing.total -ne 1 -or $listing.maps[0].id -ne $entry.id) { throw 'The Rust server catalog does not match the published catalog.' }
    $response = Invoke-WebRequest -Uri "$baseUrl/v1/content/$hash" -TimeoutSec 5
    if ($response.Content -is [byte[]]) { $download = $response.Content } else { $download = [Text.Encoding]::UTF8.GetBytes([string]$response.Content) }
    if ([Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($download)).ToLowerInvariant() -ne $hash) { throw 'The downloaded bytes do not match the published revision.' }
    $proof = [Convert]::ToHexString([Text.Encoding]::UTF8.GetBytes('runwaymp-local:local-pipeline:1')).ToLowerInvariant()
    $auth = Invoke-RestMethod -Method Post -Uri "$baseUrl/v1/auth" -ContentType 'application/json' -Body (@{steam_id='local-pipeline'; ticket=$proof} | ConvertTo-Json) -TimeoutSec 5
    $headers = @{Authorization="Bearer $($auth.access_token)"}
    $room = Invoke-RestMethod -Method Post -Uri "$baseUrl/v1/rooms" -Headers $headers -ContentType 'application/json' -Body (@{name='Catalog fixture';public=$false;mode='retry';playlist=@(@{id=$entry.id;revision=$hash})} | ConvertTo-Json -Depth 6) -TimeoutSec 15
    if (!$room.room.id -or $room.room.playlist[0].sha256 -ne $hash -or $room.room.playlist[0].download_url -ne "$baseUrl/v1/content/$hash") { throw 'Managed room lost the published immutable map manifest.' }
    $game = Join-Path $fixture 'game/Runway/Binaries/Win64'
    $client = Join-Path $game 'Mods/RunwayMP/client.json'
    New-Item -ItemType Directory -Path (Split-Path -Parent $client) -Force | Out-Null
    New-Item -ItemType File -Path (Join-Path $game 'Runway-Win64-Shipping.exe') | Out-Null
    Set-Content -LiteralPath $client -Value '{"custom_setting":{"keep":42}}' -Encoding utf8NoBOM
    & (Join-Path $projectRoot 'tools/dev.ps1') -NoLaunch -Instances 2 -GameDirectory $game -ContentDirectory $cache -StateDirectory $devState -PlatformStateDirectory $platformState
    $configured = Get-Content -LiteralPath $client -Raw | ConvertFrom-Json
    if ($configured.master_url -ne $baseUrl -or !$configured.local_dev_auth -or !$configured.allow_loopback_http -or $configured.custom_setting.keep -ne 42) { throw 'Local setup lost content permission or existing client settings.' }
    $processAfter = Get-Process -Id $state.process_id
    if ($processAfter.StartTime -ne $processBefore.StartTime) { throw 'Dev setup replaced the existing platform.' }
    Write-Host 'Catalog publication, immutable content download and isolated local launcher reuse passed.'
} finally {
    if (Test-Path -LiteralPath (Join-Path $platformState 'master-state.json')) {
        & $platformScript -Stop -StateDirectory $platformState
    }
    # A stopped master must also release its leased room worker port.
    if ($room -and $room.room.id) {
        $released = $false
        $deadline = [DateTime]::UtcNow.AddSeconds(5)
        do {
            try {
                $probe = [Net.Sockets.UdpClient]::new([Net.IPEndPoint]::new([Net.IPAddress]::Loopback, $workerPort))
                $probe.Dispose(); $released = $true
            } catch { Start-Sleep -Milliseconds 50 }
        } while (!$released -and [DateTime]::UtcNow -lt $deadline)
        if (!$released) { throw 'Local worker survived its stopped master and retained the UDP port.' }
    }
    Pop-Location
}

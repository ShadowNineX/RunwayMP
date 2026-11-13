#requires -Version 7.4
[CmdletBinding()]
param()

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

$repoRoot = Split-Path -Parent $PSScriptRoot
$tool = Join-Path $repoRoot 'tools\run-native-campaign.ps1'
$manifestPath = Join-Path $repoRoot 'config\campaign-identities.json'
$fixtureRoot = Join-Path $PSScriptRoot ".tmp\native-campaign-controller-$([Guid]::NewGuid().ToString('N'))"
$runRoot = Join-Path $fixtureRoot 'run'
$catalogPath = Join-Path $fixtureRoot 'catalog.json'

function Assert-True {
    param([bool]$Condition, [string]$Message)
    if (-not $Condition) { throw $Message }
}

function New-Spawn {
    param([object]$Map, [int]$Sequence, [UInt32]$ProcessId, [UInt64]$PlayerId, [UInt64]$RemoteId, [UInt64]$Epoch)

    return [ordered]@{
        schema = 1
        kind = 'native_campaign_spawn'
        run_id = 'controller-fixture'
        sequence = $Sequence
        recorded_utc = '2026-11-13T12:00:00.0000000Z'
        pid = $ProcessId
        player_id = $PlayerId
        remote_player_id = $RemoteId
        room_id = 'qualification-room'
        worker_instance_id = 'qualification-worker'
        map_id = [string]$Map.id
        revision = [string]$Map.revision
        content_hash = [string]$Map.sha256
        native_id = [string]$Map.id
        map_epoch = $Epoch
        round_id = 1
        spawn_generation = 1
        server_phase = 'racing'
        content_verified = $true
        start_anchor_verified = $true
        finish_hook_supported = $true
        gameplay_ready = $true
        authorized_spawn_applied = $true
    }
}

function New-Step {
    param([object]$Map, [int]$Sequence, [UInt32]$ProcessId, [string]$Role)

    return [ordered]@{
        schema = 1
        run_id = 'controller-fixture'
        sequence = $Sequence
        pid = $ProcessId
        role = $Role
        map_id = [string]$Map.id
        state = 'ready'
    }
}

try {
    [IO.Directory]::CreateDirectory($runRoot) | Out-Null
    $manifest = Get-Content -LiteralPath $manifestPath -Raw | ConvertFrom-Json
    $catalog = @($manifest.campaigns | ForEach-Object {
        $hash = [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData([Text.Encoding]::UTF8.GetBytes($_.native_id))).ToLowerInvariant()
        [ordered]@{
            id = $_.native_id
            revision = $hash
            sha256 = $hash
            display_name = $_.display_name
            local_campaign = $true
        }
    })
    Assert-True ($catalog.Count -eq 73) 'Fixture must use every bundled campaign identity'
    $catalog | ConvertTo-Json -Depth 4 | Set-Content -LiteralPath $catalogPath -Encoding utf8NoBOM
    $maps = @($catalog | Select-Object -First 2)
    Assert-True ($maps.Count -eq 2) 'Fixture could not read two local campaign maps'

    foreach ($role in @('host', 'guest')) {
        $processId = if ($role -eq 'host') { 101 } else { 202 }
        $playerId = if ($role -eq 'host') { 1001 } else { 2002 }
        $remoteId = if ($role -eq 'host') { 2002 } else { 1001 }
        $logLines = [System.Collections.Generic.List[string]]::new()
        for ($index = 0; $index -lt $maps.Count; $index++) {
            $sequence = $index + 1
            $epoch = [UInt64]($index + 10)
            $logLines.Add("Native campaign step: $((New-Step $maps[$index] $sequence $processId $role) | ConvertTo-Json -Compress)")
            $logLines.Add("Native campaign spawn: $((New-Spawn $maps[$index] $sequence $processId $playerId $remoteId $epoch) | ConvertTo-Json -Compress)")
        }
        [IO.File]::WriteAllLines((Join-Path $runRoot "$role.log"), $logLines, [Text.UTF8Encoding]::new($false))
    }

    & $tool -RunId 'controller-fixture' -CatalogPath $catalogPath -RunDirectory $runRoot -MapId @($maps.id) -PerMapTimeoutSeconds 2 -PollMilliseconds 50

    $command = Get-Content -LiteralPath (Join-Path $runRoot 'command.json') -Raw | ConvertFrom-Json
    Assert-True ($command.schema -eq 1 -and $command.run_id -ceq 'controller-fixture') 'Terminal command identity is invalid'
    Assert-True ($command.sequence -eq 3 -and [string]$command.map_id -ceq '' -and [string]$command.revision -ceq '') 'Terminal command did not advance with empty identities'

    $report = Get-Content -LiteralPath (Join-Path $runRoot 'controller-report.json') -Raw | ConvertFrom-Json
    Assert-True $report.subset_run 'Two-map controller fixture was not labeled as a subset'
    Assert-True $report.requested_coverage_complete 'Matching host and guest receipts did not complete requested coverage'
    Assert-True ($report.passed_map_count -eq 2) 'Controller did not pass both requested maps'
    Assert-True (-not $report.validator_passed) 'Subset unexpectedly passed the full validator'
    Assert-True (-not $report.evidence_complete) 'Subset unexpectedly completed qualification evidence'
    Assert-True (-not $report.native_qualification_claimed) 'Controller claimed native qualification'

    $qualification = Get-Content -LiteralPath (Join-Path $runRoot 'qualification-report.json') -Raw | ConvertFrom-Json
    Assert-True (-not $qualification.evidence_complete) 'Subset qualification report unexpectedly reported complete evidence'
    Assert-True ($qualification.covered_map_count -eq 2) 'Full validator did not preserve two-map smoke evidence'
    Assert-True (@($qualification.missing_map_ids).Count -eq 71) 'Full validator did not identify the remaining 71 maps'

    $badRun = Join-Path $fixtureRoot 'wrong-remote'
    [IO.Directory]::CreateDirectory($badRun) | Out-Null
    $guestLog = Join-Path $runRoot 'guest.log'
    $wrongGuest = (Get-Content -LiteralPath $guestLog -Raw).Replace('"remote_player_id":1001', '"remote_player_id":2002')
    [IO.File]::WriteAllText((Join-Path $badRun 'guest.log'), $wrongGuest, [Text.UTF8Encoding]::new($false))
    Copy-Item -LiteralPath (Join-Path $runRoot 'host.log') -Destination (Join-Path $badRun 'host.log')
    $rejected = $false
    try {
        & $tool -RunId 'controller-fixture' -CatalogPath $catalogPath -RunDirectory $badRun -MapId $maps[0].id -PerMapTimeoutSeconds 2 -PollMilliseconds 50
    }
    catch {
        if ($_.Exception.Message -notlike 'Native campaign controller failed*') { throw }
        $rejected = $true
    }
    Assert-True $rejected 'Controller accepted a client reporting its own car as the other racer'
    $badReport = Get-Content -LiteralPath (Join-Path $badRun 'controller-report.json') -Raw | ConvertFrom-Json
    Assert-True ($badReport.maps[0].problem -ceq 'each client must observe the other racer') 'Controller reported the wrong failure'

    Write-Host 'PASS: native campaign filesystem controller'
}
finally {
    if (Test-Path -LiteralPath $fixtureRoot) {
        $resolvedFixture = (Resolve-Path -LiteralPath $fixtureRoot).ProviderPath
        $fixtureParent = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '.tmp')) + [IO.Path]::DirectorySeparatorChar
        if ($resolvedFixture.StartsWith($fixtureParent, [StringComparison]::OrdinalIgnoreCase)) {
            Remove-Item -LiteralPath $resolvedFixture -Recurse -Force
        }
    }
    $temporaryParent = Join-Path $PSScriptRoot '.tmp'
    if ((Test-Path -LiteralPath $temporaryParent) -and @(Get-ChildItem -LiteralPath $temporaryParent -Force).Count -eq 0) {
        Remove-Item -LiteralPath $temporaryParent -Force
    }
}

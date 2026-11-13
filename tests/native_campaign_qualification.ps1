#requires -Version 7.4
[CmdletBinding()]
param()

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

$repoRoot = Split-Path -Parent $PSScriptRoot
$tool = Join-Path $repoRoot 'tools\native-campaign-qualification.ps1'
$fixtureRoot = Join-Path ([IO.Path]::GetTempPath()) "runwaymp-native-qualification-$([Guid]::NewGuid().ToString('N'))"

function Assert-True {
    param([bool]$Condition, [string]$Message)
    if (-not $Condition) {
        throw $Message
    }
}

function New-Receipt {
    param(
        [string]$MapId,
        [string]$Hash,
        [UInt32]$ProcessId,
        [UInt64]$PlayerId
    )

    return [ordered]@{
        schema = 1
        kind = 'native_campaign_spawn'
        run_id = 'fixture-run'
        recorded_utc = '2026-11-13T12:00:00.0000000Z'
        pid = $ProcessId
        player_id = $PlayerId
        room_id = 'room-fixture'
        worker_instance_id = 'worker-fixture'
        map_id = $MapId
        revision = $Hash
        content_hash = $Hash
        native_id = $MapId
        map_epoch = 7
        round_id = 3
        spawn_generation = 2
        server_phase = 'racing'
        content_verified = $true
        start_anchor_verified = $true
        finish_hook_supported = $true
        gameplay_ready = $true
        authorized_spawn_applied = $true
        client_sha256 = ('a' * 64)
    }
}

try {
    [IO.Directory]::CreateDirectory($fixtureRoot) | Out-Null
    $manifestPath = Join-Path $fixtureRoot 'campaign-identities.json'
    $catalogPath = Join-Path $fixtureRoot 'catalog.json'
    $ndjsonPath = Join-Path $fixtureRoot 'client-one.ndjson'
    $logPath = Join-Path $fixtureRoot 'client-two.log'
    $reportPath = Join-Path $fixtureRoot 'report.json'

    $ids = @('level-a', 'level-b', 'level-c')
    $hashes = @{
        'level-a' = ('1' * 64)
        'level-b' = ('2' * 64)
        'level-c' = ('3' * 64)
    }
    $manifest = [ordered]@{
        campaigns = @($ids | ForEach-Object {
            [ordered]@{ native_id = $_; display_name = $_; x_index = 0; y_index = 0 }
        })
    }
    $catalog = @($ids | ForEach-Object {
        [ordered]@{
            id = $_
            revision = $hashes[$_]
            build_identifier = $_
            sha256 = $hashes[$_]
            display_name = $_
            download_url = ''
            custom_content = $false
            local_campaign = $true
        }
    })
    [IO.File]::WriteAllText($manifestPath, ($manifest | ConvertTo-Json -Depth 5), [Text.UTF8Encoding]::new($false))
    [IO.File]::WriteAllText($catalogPath, ($catalog | ConvertTo-Json -Depth 5), [Text.UTF8Encoding]::new($false))

    $clientOne = @($ids | ForEach-Object { (New-Receipt $_ $hashes[$_] 101 1001) | ConvertTo-Json -Compress })
    [IO.File]::WriteAllLines($ndjsonPath, $clientOne, [Text.UTF8Encoding]::new($false))

    $clientTwo = @(
        '[UE4SS] unrelated startup line',
        "[RunwayMP] Native campaign spawn: $((New-Receipt 'level-a' $hashes['level-a'] 202 2002) | ConvertTo-Json -Compress)",
        "[RunwayMP] Native campaign spawn: $((New-Receipt 'level-b' $hashes['level-b'] 202 2002) | ConvertTo-Json -Compress)"
    )
    $bad = New-Receipt 'level-c' $hashes['level-c'] 202 2002
    $bad.content_hash = '4' * 64
    $clientTwo += "[RunwayMP] Native campaign spawn: $($bad | ConvertTo-Json -Compress)"
    [IO.File]::WriteAllLines($logPath, $clientTwo, [Text.UTF8Encoding]::new($false))

    $failedAsExpected = $false
    try {
        & $tool -CatalogPath $catalogPath -ReceiptPath @($ndjsonPath, $logPath) -RunId 'fixture-run' -ReportPath $reportPath -CampaignManifestPath $manifestPath -ExpectedCount 3
    }
    catch {
        $failedAsExpected = $true
        if (-not (Test-Path -LiteralPath $reportPath)) {
            throw "Validator failed before writing its report: $($_.Exception.Message)"
        }
    }
    Assert-True $failedAsExpected 'Validator unexpectedly accepted incomplete evidence'
    $incomplete = Get-Content -LiteralPath $reportPath -Raw | ConvertFrom-Json
    Assert-True (-not $incomplete.evidence_complete) 'Incomplete report claimed complete evidence'
    Assert-True (-not $incomplete.native_qualification_claimed) 'Incomplete report claimed native qualification'
    Assert-True ($incomplete.covered_map_count -eq 2) "Incomplete report covered $($incomplete.covered_map_count) maps instead of two; invalid=$($incomplete.invalid_receipts | ConvertTo-Json -Compress -Depth 5)"
    Assert-True ($incomplete.invalid_receipt_count -eq 1) 'Catalog hash mismatch was not reported as invalid'
    Assert-True ((@($incomplete.incomplete_map_ids) -contains 'level-c')) 'Incomplete report did not identify level-c'

    $clientTwo[-1] = "[RunwayMP] Native campaign spawn: $((New-Receipt 'level-c' $hashes['level-c'] 202 2002) | ConvertTo-Json -Compress)"
    [IO.File]::WriteAllLines($logPath, $clientTwo, [Text.UTF8Encoding]::new($false))

    & $tool -CatalogPath $catalogPath -ReceiptPath @($ndjsonPath, $logPath) -RunId 'fixture-run' -ReportPath $reportPath -CampaignManifestPath $manifestPath -ExpectedCount 3
    $complete = Get-Content -LiteralPath $reportPath -Raw | ConvertFrom-Json
    Assert-True $complete.evidence_complete 'Complete two-client evidence was rejected'
    Assert-True (-not $complete.native_qualification_claimed) 'Offline validation must not claim native qualification'
    Assert-True ($complete.covered_map_count -eq 3) 'Complete report did not cover all fixture maps'
    Assert-True ($complete.valid_receipt_count -eq 6) 'Complete report did not retain all six receipts'
    Assert-True ($complete.invalid_receipt_count -eq 0) 'Complete report contains invalid receipts'
    Assert-True (@($complete.observed_pids).Count -eq 2) 'Complete report did not identify two client processes'

    Write-Host 'PASS: native campaign qualification report validation'
}
finally {
    if (Test-Path -LiteralPath $fixtureRoot) {
        Remove-Item -LiteralPath $fixtureRoot -Recurse -Force
    }
}

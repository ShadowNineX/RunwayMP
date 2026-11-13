#requires -Version 7.4
[CmdletBinding()]
param(
    [Parameter(Mandatory)]
    [string]$CatalogPath,

    [Parameter(Mandatory)]
    [string[]]$ReceiptPath,

    [Parameter(Mandatory)]
    [ValidatePattern('^[A-Za-z0-9_-]{1,64}$')]
    [string]$RunId,

    [Parameter(Mandatory)]
    [string]$ReportPath,

    [string]$CampaignManifestPath = (Join-Path $PSScriptRoot '..\config\campaign-identities.json'),

    [ValidateRange(1, 8192)]
    [int]$ExpectedCount = 73
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

$maxFileBytes = 16MB
$maxReceiptFiles = 256
$maxEvidenceLines = 4096
$maxLineCharacters = 65536
$marker = 'Native campaign spawn: '
$shaPattern = '^[0-9a-f]{64}$'
$idPattern = '^[A-Za-z0-9_.:-]{1,128}$'
$allowedPhases = @('staging', 'countdown', 'racing')
$requiredTrueFields = @(
    'content_verified',
    'start_anchor_verified',
    'finish_hook_supported',
    'gameplay_ready',
    'authorized_spawn_applied'
)

function Read-BoundedJson {
    param([Parameter(Mandatory)][string]$Path)

    $item = Get-Item -LiteralPath $Path
    if ($item.PSIsContainer) {
        throw "Expected a JSON file, but found a directory: $Path"
    }
    if ($item.Length -gt $maxFileBytes) {
        throw "JSON file exceeds the $maxFileBytes byte limit: $Path"
    }

    try {
        return Get-Content -LiteralPath $item.FullName -Raw | ConvertFrom-Json
    }
    catch {
        throw "Invalid JSON in '$Path': $($_.Exception.Message)"
    }
}

function Has-Property {
    param([object]$Value, [string]$Name)
    return $null -ne $Value -and $null -ne $Value.PSObject.Properties[$Name]
}

function Read-PositiveUInt64 {
    param([object]$Value, [string]$Field, [System.Collections.Generic.List[string]]$Problems)

    [UInt64]$parsed = 0
    if ($null -eq $Value -or -not [UInt64]::TryParse([string]$Value, [ref]$parsed) -or $parsed -eq 0) {
        $Problems.Add("$Field must be a positive unsigned integer")
        return [UInt64]0
    }
    return $parsed
}

function Read-BoundedId {
    param([object]$Value, [string]$Field, [System.Collections.Generic.List[string]]$Problems)

    $parsed = [string]$Value
    if ($parsed -cnotmatch $idPattern) {
        $Problems.Add("$Field must match $idPattern")
    }
    return $parsed
}

function Add-InvalidReceipt {
    param(
        [System.Collections.Generic.List[object]]$Target,
        [string]$Source,
        [int]$Line,
        [string[]]$Problems
    )

    $Target.Add([pscustomobject]@{
        source = $Source
        line = $Line
        problems = @($Problems)
    })
}

function Read-ReceiptLines([string]$Path) {
    $stream = [IO.File]::Open($Path, [IO.FileMode]::Open, [IO.FileAccess]::Read, [IO.FileShare]::ReadWrite)
    try {
        $reader = [IO.StreamReader]::new($stream)
        try {
            while ($null -ne ($line = $reader.ReadLine())) { $line }
        }
        finally { $reader.Dispose() }
    }
    finally { $stream.Dispose() }
}

$manifest = Read-BoundedJson -Path $CampaignManifestPath
if (-not (Has-Property $manifest 'campaigns')) {
    throw "Campaign manifest has no campaigns array: $CampaignManifestPath"
}
$manifestIds = @($manifest.campaigns | ForEach-Object { [string]$_.native_id })
if ($manifestIds.Count -ne $ExpectedCount) {
    throw "Campaign manifest contains $($manifestIds.Count) entries; expected $ExpectedCount"
}
if (@($manifestIds | Where-Object { $_ -cnotmatch $idPattern }).Count -ne 0) {
    throw 'Campaign manifest contains an invalid native_id'
}
if (@($manifestIds | Group-Object -CaseSensitive | Where-Object Count -ne 1).Count -ne 0) {
    throw 'Campaign manifest contains duplicate native_id values'
}

$catalogJson = Read-BoundedJson -Path $CatalogPath
$catalog = @($catalogJson | Where-Object { $_.local_campaign -is [bool] -and $_.local_campaign })
if ($catalog.Count -ne $ExpectedCount) {
    throw "Catalog contains $($catalog.Count) local_campaign entries; expected $ExpectedCount"
}

$catalogById = @{}
foreach ($entry in $catalog) {
    $id = [string]$entry.id
    if ($id -cnotmatch $idPattern) {
        throw "Catalog contains an invalid id: '$id'"
    }
    if ($catalogById.ContainsKey($id)) {
        throw "Catalog contains duplicate local campaign id: $id"
    }
    if ([string]$entry.revision -cnotmatch $shaPattern) {
        throw "Catalog revision is not a lowercase SHA-256 for $id"
    }
    if ([string]$entry.sha256 -cnotmatch $shaPattern) {
        throw "Catalog sha256 is not a lowercase SHA-256 for $id"
    }
    if ([string]$entry.revision -cne [string]$entry.sha256) {
        throw "Local campaign revision and sha256 differ for $id"
    }
    $catalogById[$id] = $entry
}

$missingCatalogIds = @($manifestIds | Where-Object { -not $catalogById.ContainsKey($_) })
$extraCatalogIds = @($catalogById.Keys | Where-Object { $_ -cnotin $manifestIds })
if ($missingCatalogIds.Count -ne 0 -or $extraCatalogIds.Count -ne 0) {
    throw "Catalog/manifest identity mismatch (missing: $($missingCatalogIds -join ', '); extra: $($extraCatalogIds -join ', '))"
}

$receiptFiles = [System.Collections.Generic.List[System.IO.FileInfo]]::new()
foreach ($path in $ReceiptPath) {
    $item = Get-Item -LiteralPath $path
    if ($item.PSIsContainer) {
        foreach ($file in Get-ChildItem -LiteralPath $item.FullName -File | Where-Object Extension -in @('.ndjson', '.log')) {
            $receiptFiles.Add($file)
        }
    }
    else {
        $receiptFiles.Add($item)
    }
}
$receiptFiles = @($receiptFiles | Sort-Object FullName -Unique)
if ($receiptFiles.Count -eq 0) {
    throw 'No receipt files were found'
}
if ($receiptFiles.Count -gt $maxReceiptFiles) {
    throw "Receipt file count exceeds the $maxReceiptFiles file limit"
}
foreach ($file in $receiptFiles) {
    if ($file.Length -gt $maxFileBytes) {
        throw "Receipt file exceeds the $maxFileBytes byte limit: $($file.FullName)"
    }
}

$validReceipts = [System.Collections.Generic.List[object]]::new()
$invalidReceipts = [System.Collections.Generic.List[object]]::new()
$evidenceLineCount = 0

foreach ($file in $receiptFiles) {
    $lineNumber = 0
    foreach ($line in (Read-ReceiptLines $file.FullName)) {
        $lineNumber++
        if ([string]::IsNullOrWhiteSpace($line)) {
            continue
        }
        if ($line.Length -gt $maxLineCharacters) {
            Add-InvalidReceipt $invalidReceipts $file.FullName $lineNumber @("line exceeds $maxLineCharacters characters")
            continue
        }

        $jsonText = $null
        $markerOffset = $line.IndexOf($marker, [StringComparison]::Ordinal)
        if ($markerOffset -ge 0) {
            $jsonText = $line.Substring($markerOffset + $marker.Length).Trim()
        }
        elseif ($line.TrimStart().StartsWith('{', [StringComparison]::Ordinal)) {
            $jsonText = $line.Trim()
        }
        elseif ($file.Extension -ieq '.ndjson') {
            Add-InvalidReceipt $invalidReceipts $file.FullName $lineNumber @('non-JSON line in NDJSON input')
            continue
        }
        else {
            continue
        }

        $evidenceLineCount++
        if ($evidenceLineCount -gt $maxEvidenceLines) {
            throw "Evidence line count exceeds the $maxEvidenceLines line limit"
        }

        try {
            $receipt = $jsonText | ConvertFrom-Json
        }
        catch {
            Add-InvalidReceipt $invalidReceipts $file.FullName $lineNumber @("invalid receipt JSON: $($_.Exception.Message)")
            continue
        }

        $problems = [System.Collections.Generic.List[string]]::new()
        foreach ($required in @('schema', 'kind', 'run_id', 'recorded_utc', 'pid', 'player_id', 'room_id', 'worker_instance_id', 'map_id', 'revision', 'content_hash', 'native_id', 'map_epoch', 'round_id', 'spawn_generation', 'server_phase')) {
            if (-not (Has-Property $receipt $required)) {
                $problems.Add("missing $required")
            }
        }
        foreach ($required in $requiredTrueFields) {
            if (-not (Has-Property $receipt $required)) {
                $problems.Add("missing $required")
            }
            elseif ($receipt.$required -isnot [bool] -or -not $receipt.$required) {
                $problems.Add("$required must be true")
            }
        }

        if ((Has-Property $receipt 'schema') -and $receipt.schema -ne 1) { $problems.Add('schema must be 1') }
        if ((Has-Property $receipt 'kind') -and [string]$receipt.kind -cne 'native_campaign_spawn') { $problems.Add('kind must be native_campaign_spawn') }
        if ((Has-Property $receipt 'run_id') -and [string]$receipt.run_id -cne $RunId) { $problems.Add('run_id does not match the requested run') }

        [DateTimeOffset]$recorded = [DateTimeOffset]::MinValue
        if (Has-Property $receipt 'recorded_utc') {
            $timestamp = $receipt.recorded_utc
            if ($timestamp -is [DateTime] -and $timestamp.Kind -eq [DateTimeKind]::Utc) {
                $recorded = [DateTimeOffset]::new($timestamp)
            }
            elseif ($timestamp -is [DateTimeOffset] -and $timestamp.Offset -eq [TimeSpan]::Zero) {
                $recorded = $timestamp
            }
            elseif ($timestamp -is [string]) {
                if (-not [DateTimeOffset]::TryParse($timestamp, [Globalization.CultureInfo]::InvariantCulture, [Globalization.DateTimeStyles]::RoundtripKind, [ref]$recorded)) {
                    $problems.Add('recorded_utc is not an ISO-8601 timestamp')
                }
                elseif ($timestamp -cnotmatch '(?:Z|[+]00:00)$') {
                    $problems.Add('recorded_utc must use UTC')
                }
            }
            else {
                $problems.Add('recorded_utc is not an ISO-8601 UTC timestamp')
            }
        }

        $processId = if (Has-Property $receipt 'pid') { Read-PositiveUInt64 $receipt.pid 'pid' $problems } else { [UInt64]0 }
        if ($processId -gt [UInt32]::MaxValue) { $problems.Add('pid exceeds UInt32') }
        $playerId = if (Has-Property $receipt 'player_id') { Read-PositiveUInt64 $receipt.player_id 'player_id' $problems } else { [UInt64]0 }
        $mapEpoch = if (Has-Property $receipt 'map_epoch') { Read-PositiveUInt64 $receipt.map_epoch 'map_epoch' $problems } else { [UInt64]0 }
        $roundId = if (Has-Property $receipt 'round_id') { Read-PositiveUInt64 $receipt.round_id 'round_id' $problems } else { [UInt64]0 }
        $spawnGeneration = if (Has-Property $receipt 'spawn_generation') { Read-PositiveUInt64 $receipt.spawn_generation 'spawn_generation' $problems } else { [UInt64]0 }

        $roomId = if (Has-Property $receipt 'room_id') { Read-BoundedId $receipt.room_id 'room_id' $problems } else { '' }
        $workerId = if (Has-Property $receipt 'worker_instance_id') { Read-BoundedId $receipt.worker_instance_id 'worker_instance_id' $problems } else { '' }
        $mapId = if (Has-Property $receipt 'map_id') { Read-BoundedId $receipt.map_id 'map_id' $problems } else { '' }
        $nativeId = if (Has-Property $receipt 'native_id') { Read-BoundedId $receipt.native_id 'native_id' $problems } else { '' }
        $revision = if (Has-Property $receipt 'revision') { [string]$receipt.revision } else { '' }
        $contentHash = if (Has-Property $receipt 'content_hash') { [string]$receipt.content_hash } else { '' }
        $phase = if (Has-Property $receipt 'server_phase') { [string]$receipt.server_phase } else { '' }

        if ($revision -cnotmatch $shaPattern) { $problems.Add('revision must be a lowercase SHA-256') }
        if ($contentHash -cnotmatch $shaPattern) { $problems.Add('content_hash must be a lowercase SHA-256') }
        if ($phase -cnotin $allowedPhases) { $problems.Add("server_phase must be one of: $($allowedPhases -join ', ')") }
        if ((Has-Property $receipt 'client_sha256') -and [string]$receipt.client_sha256 -cnotmatch $shaPattern) {
            $problems.Add('client_sha256 must be a lowercase SHA-256 when present')
        }

        if ($catalogById.ContainsKey($mapId)) {
            $expected = $catalogById[$mapId]
            if ($revision -cne [string]$expected.revision) { $problems.Add('revision does not match the catalog') }
            if ($contentHash -cne [string]$expected.sha256) { $problems.Add('content_hash does not match the catalog') }
            if ($nativeId -cne [string]$expected.id) { $problems.Add('native_id does not match the catalog id') }
        }
        elseif ($mapId) {
            $problems.Add('map_id is not an authoritative local campaign id')
        }

        if ($problems.Count -ne 0) {
            Add-InvalidReceipt $invalidReceipts $file.FullName $lineNumber $problems.ToArray()
            continue
        }

        $validReceipts.Add([pscustomobject]@{
            source = $file.FullName
            line = $lineNumber
            pid = $processId
            player_id = $playerId
            room_id = $roomId
            worker_instance_id = $workerId
            map_id = $mapId
            revision = $revision
            content_hash = $contentHash
            native_id = $nativeId
            map_epoch = $mapEpoch
            round_id = $roundId
            spawn_generation = $spawnGeneration
            server_phase = $phase
            recorded_utc = $recorded.ToUniversalTime().ToString('O')
        })
    }
}

$mapReports = [System.Collections.Generic.List[object]]::new()
$coveredMapIds = [System.Collections.Generic.List[string]]::new()
$incompleteMapIds = [System.Collections.Generic.List[string]]::new()

foreach ($mapId in $manifestIds) {
    $mapReceipts = @($validReceipts | Where-Object map_id -CEQ $mapId)
    $problems = [System.Collections.Generic.List[string]]::new()
    $selected = [System.Collections.Generic.List[object]]::new()
    $duplicateCount = 0

    foreach ($pidGroup in @($mapReceipts | Group-Object pid)) {
        $variants = @($pidGroup.Group | ForEach-Object {
            [pscustomobject]@{
                player_id = $_.player_id
                room_id = $_.room_id
                worker_instance_id = $_.worker_instance_id
                map_epoch = $_.map_epoch
                round_id = $_.round_id
                spawn_generation = $_.spawn_generation
                server_phase = $_.server_phase
            } | ConvertTo-Json -Compress
        } | Sort-Object -Unique)
        if ($variants.Count -ne 1) {
            $problems.Add("pid $($pidGroup.Name) has conflicting receipts")
            continue
        }
        $selected.Add($pidGroup.Group[0])
        $duplicateCount += $pidGroup.Count - 1
    }

    if ($selected.Count -ne 2) {
        $problems.Add("expected exactly two distinct client pids; observed $($selected.Count)")
    }
    if (@($selected | ForEach-Object player_id | Sort-Object -Unique).Count -ne $selected.Count) {
        $problems.Add('client receipts do not contain distinct player_id values')
    }
    foreach ($field in @('room_id', 'worker_instance_id', 'map_epoch', 'round_id')) {
        if (@($selected | ForEach-Object { $_.$field } | Sort-Object -Unique).Count -gt 1) {
            $problems.Add("client receipts disagree on $field")
        }
    }

    $complete = $problems.Count -eq 0
    if ($complete) {
        $coveredMapIds.Add($mapId)
    }
    else {
        $incompleteMapIds.Add($mapId)
    }
    $first = $selected | Select-Object -First 1
    $expected = $catalogById[$mapId]
    $mapReports.Add([pscustomobject]@{
        map_id = $mapId
        revision = [string]$expected.revision
        content_hash = [string]$expected.sha256
        complete = $complete
        client_pids = @($selected | ForEach-Object pid | Sort-Object)
        player_ids = @($selected | ForEach-Object player_id | Sort-Object)
        room_id = if ($first) { $first.room_id } else { $null }
        worker_instance_id = if ($first) { $first.worker_instance_id } else { $null }
        map_epoch = if ($first) { $first.map_epoch } else { $null }
        round_id = if ($first) { $first.round_id } else { $null }
        duplicate_receipt_count = $duplicateCount
        problems = @($problems)
    })
}

$mapsWithNoValidReceipt = @($manifestIds | Where-Object { @($validReceipts | Where-Object map_id -CEQ $_).Count -eq 0 })
$observedPids = @($validReceipts | ForEach-Object pid | Sort-Object -Unique)
$globalProblems = [System.Collections.Generic.List[string]]::new()
if ($observedPids.Count -ne 2) {
    $globalProblems.Add("expected exactly two client pids across the run; observed $($observedPids.Count)")
}
$evidenceComplete = $coveredMapIds.Count -eq $ExpectedCount -and $invalidReceipts.Count -eq 0 -and $globalProblems.Count -eq 0
$report = [ordered]@{
    schema = 1
    kind = 'native_campaign_qualification_report'
    run_id = $RunId
    generated_utc = [DateTimeOffset]::UtcNow.ToString('O')
    evidence_complete = $evidenceComplete
    native_qualification_claimed = $false
    expected_map_count = $ExpectedCount
    covered_map_count = $coveredMapIds.Count
    valid_receipt_count = $validReceipts.Count
    invalid_receipt_count = $invalidReceipts.Count
    observed_pids = $observedPids
    global_problems = @($globalProblems)
    missing_map_ids = @($mapsWithNoValidReceipt)
    incomplete_map_ids = @($incompleteMapIds)
    invalid_receipts = @($invalidReceipts)
    maps = @($mapReports)
    notes = @(
        'This report validates offline receipt consistency only.',
        'evidence_complete does not itself claim native qualification, finish traversal, or playability.'
    )
}

$reportFullPath = [IO.Path]::GetFullPath($ReportPath)
$reportDirectory = [IO.Path]::GetDirectoryName($reportFullPath)
if (-not [string]::IsNullOrEmpty($reportDirectory)) {
    [IO.Directory]::CreateDirectory($reportDirectory) | Out-Null
}
$temporaryReport = "$reportFullPath.$([Guid]::NewGuid().ToString('N')).tmp"
try {
    [IO.File]::WriteAllText($temporaryReport, ($report | ConvertTo-Json -Depth 8), [Text.UTF8Encoding]::new($false))
    Move-Item -LiteralPath $temporaryReport -Destination $reportFullPath -Force
}
finally {
    if (Test-Path -LiteralPath $temporaryReport) {
        Remove-Item -LiteralPath $temporaryReport -Force
    }
}

if (-not $evidenceComplete) {
    throw "Native campaign evidence is incomplete: $($coveredMapIds.Count)/$ExpectedCount maps covered, $($invalidReceipts.Count) invalid receipts. Report: $reportFullPath"
}

Write-Host "Native campaign evidence is complete for $ExpectedCount maps. Qualification remains explicitly unclaimed."
Write-Host "Report: $reportFullPath"

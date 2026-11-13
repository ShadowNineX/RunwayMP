#requires -Version 7.4
[CmdletBinding()]
param(
    [Parameter(Mandatory)]
    [ValidatePattern('^[A-Za-z0-9_-]{1,64}$')]
    [string]$RunId,

    [string[]]$LogPath,

    [string]$CatalogPath = (Join-Path $PSScriptRoot '..\dist\dev\local-campaign-catalog.json'),
    [string]$RunDirectory,
    [string[]]$MapId,

    [ValidateRange(1, 3600)]
    [int]$PerMapTimeoutSeconds = 180,

    [ValidateRange(50, 10000)]
    [int]$PollMilliseconds = 500
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

$workspaceRoot = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..'))
if ([string]::IsNullOrWhiteSpace($RunDirectory)) {
    $RunDirectory = Join-Path $workspaceRoot "build\native-campaign\$RunId"
}
$runRoot = [IO.Path]::GetFullPath($RunDirectory)
if (!$LogPath) { $LogPath = @((Join-Path $runRoot 'host.log'), (Join-Path $runRoot 'guest.log')) }
$workspacePrefix = $workspaceRoot.TrimEnd([IO.Path]::DirectorySeparatorChar) + [IO.Path]::DirectorySeparatorChar
if (-not $runRoot.StartsWith($workspacePrefix, [StringComparison]::OrdinalIgnoreCase)) {
    throw "RunDirectory must be a child of the workspace: $workspaceRoot"
}

[IO.Directory]::CreateDirectory($runRoot) | Out-Null
$cursor = [IO.DirectoryInfo]::new($runRoot)
while ($null -ne $cursor -and $cursor.FullName.StartsWith($workspacePrefix, [StringComparison]::OrdinalIgnoreCase)) {
    if (($cursor.Attributes -band [IO.FileAttributes]::ReparsePoint) -ne 0) {
        throw "RunDirectory may not traverse a reparse point: $($cursor.FullName)"
    }
    $cursor = $cursor.Parent
}

$commandPath = Join-Path $runRoot 'command.json'
$controllerReportPath = Join-Path $runRoot 'controller-report.json'
$qualificationReportPath = Join-Path $runRoot 'qualification-report.json'
$validatorPath = Join-Path $PSScriptRoot 'native-campaign-qualification.ps1'
$spawnMarker = 'Native campaign spawn: '
$stepMarker = 'Native campaign step: '
$shaPattern = '^[0-9a-f]{64}$'
$idPattern = '^[A-Za-z0-9_.:-]{1,128}$'
$maxLogBytes = 16MB
$maxLineCharacters = 65536
$maxEvents = 32768
$requiredSpawnProof = @(
    'content_verified',
    'start_anchor_verified',
    'finish_hook_supported',
    'gameplay_ready',
    'authorized_spawn_applied'
)

function Has-Property {
    param([object]$Value, [string]$Name)
    return $null -ne $Value -and $null -ne $Value.PSObject.Properties[$Name]
}

function Write-AtomicJson {
    param([string]$Path, [object]$Value, [int]$Depth = 8)

    $temporary = "$Path.$([Guid]::NewGuid().ToString('N')).tmp"
    try {
        [IO.File]::WriteAllText($temporary, ($Value | ConvertTo-Json -Depth $Depth -Compress), [Text.UTF8Encoding]::new($false))
        [IO.File]::Move($temporary, $Path, $true)
    }
    finally {
        if (Test-Path -LiteralPath $temporary) {
            Remove-Item -LiteralPath $temporary -Force
        }
    }
}

function Read-Catalog {
    param([string]$Path)

    $item = Get-Item -LiteralPath $Path
    if ($item.PSIsContainer -or $item.Length -gt 16MB) {
        throw "Catalog must be a file no larger than 16 MiB: $Path"
    }
    try {
        $parsed = Get-Content -LiteralPath $item.FullName -Raw | ConvertFrom-Json
    }
    catch {
        throw "Invalid catalog JSON: $($_.Exception.Message)"
    }

    $entries = @($parsed | Where-Object { $_.local_campaign -is [bool] -and $_.local_campaign })
    if ($entries.Count -ne 73) {
        throw "Catalog must contain exactly 73 local_campaign entries; found $($entries.Count)"
    }
    $seen = @{}
    foreach ($entry in $entries) {
        $id = [string]$entry.id
        if ($id -cnotmatch $idPattern -or [string]$entry.revision -cnotmatch $shaPattern -or [string]$entry.sha256 -cnotmatch $shaPattern) {
            throw "Catalog has an invalid local campaign identity: $id"
        }
        if ([string]$entry.revision -cne [string]$entry.sha256) {
            throw "Catalog revision and sha256 differ for $id"
        }
        if ($seen.ContainsKey($id)) {
            throw "Catalog contains duplicate local campaign id: $id"
        }
        $seen[$id] = $entry
    }
    return $entries
}

function New-TailState {
    param([string]$Path)

    $fullPath = [IO.Path]::GetFullPath($Path)
    if (Test-Path -LiteralPath $fullPath) {
        $item = Get-Item -LiteralPath $fullPath
        if ($item.PSIsContainer) {
            throw "LogPath must name a file: $Path"
        }
        if ($item.Length -gt $maxLogBytes) {
            throw "Log file exceeds 16 MiB before the run starts: $Path"
        }
    }
    return [pscustomobject]@{ path = $fullPath; offset = [Int64]0; partial = ''; creation_utc = $null }
}

function Read-AppendedLines {
    param([object]$State)

    if (-not (Test-Path -LiteralPath $State.path -PathType Leaf)) { return @() }
    try {
        $item = Get-Item -LiteralPath $State.path
    }
    catch [Management.Automation.ItemNotFoundException] {
        return @()
    }
    if ($null -eq $State.creation_utc) {
        $State.creation_utc = $item.CreationTimeUtc
    }
    elseif ($State.creation_utc -ne $item.CreationTimeUtc) {
        $State.offset = [Int64]0
        $State.partial = ''
        $State.creation_utc = $item.CreationTimeUtc
    }
    try {
        $stream = [IO.FileStream]::new(
            $State.path,
            [IO.FileMode]::Open,
            [IO.FileAccess]::Read,
            ([IO.FileShare]::ReadWrite -bor [IO.FileShare]::Delete)
        )
    }
    catch [IO.IOException] {
        return @()
    }
    try {
        if ($stream.Length -gt $maxLogBytes) {
            throw "Log file exceeds the 16 MiB qualification limit: $($State.path)"
        }
        if ($stream.Length -lt $State.offset) {
            $State.offset = [Int64]0
            $State.partial = ''
        }
        $stream.Seek($State.offset, [IO.SeekOrigin]::Begin) | Out-Null
        $reader = [IO.StreamReader]::new($stream, [Text.UTF8Encoding]::new($false, $false), $true, 4096, $true)
        try {
            $text = $reader.ReadToEnd()
            $State.offset = $stream.Position
        }
        finally {
            $reader.Dispose()
        }
    }
    finally {
        $stream.Dispose()
    }

    if ($text.Length -eq 0) { return @() }
    $combined = $State.partial + $text
    $parts = [regex]::Split($combined, "\r?\n")
    if ($combined.EndsWith("`n", [StringComparison]::Ordinal)) {
        $State.partial = ''
        return @($parts | Select-Object -SkipLast 1)
    }
    $State.partial = $parts[-1]
    if ($parts.Count -eq 1) { return @() }
    return @($parts | Select-Object -First ($parts.Count - 1))
}

function Add-ParsedEvents {
    param(
        [string[]]$Lines,
        [string]$Source,
        [System.Collections.Generic.List[object]]$SpawnEvents,
        [System.Collections.Generic.List[object]]$StepEvents,
        [System.Collections.Generic.List[object]]$Diagnostics
    )

    foreach ($line in $Lines) {
        if ($line.Length -gt $maxLineCharacters) {
            $Diagnostics.Add([pscustomobject]@{ source = $Source; problem = 'qualification log line exceeds 65536 characters' })
            continue
        }
        $kind = $null
        $marker = $null
        $offset = $line.IndexOf($spawnMarker, [StringComparison]::Ordinal)
        if ($offset -ge 0) {
            $kind = 'spawn'
            $marker = $spawnMarker
        }
        else {
            $offset = $line.IndexOf($stepMarker, [StringComparison]::Ordinal)
            if ($offset -ge 0) {
                $kind = 'step'
                $marker = $stepMarker
            }
        }
        if ($null -eq $kind) { continue }
        try {
            $payload = $line.Substring($offset + $marker.Length).Trim() | ConvertFrom-Json
        }
        catch {
            $Diagnostics.Add([pscustomobject]@{ source = $Source; problem = "invalid $kind JSON: $($_.Exception.Message)" })
            continue
        }
        $event = [pscustomobject]@{ source = $Source; payload = $payload }
        if ($kind -eq 'spawn') { $SpawnEvents.Add($event) } else { $StepEvents.Add($event) }
        if (($SpawnEvents.Count + $StepEvents.Count) -gt $maxEvents) {
            throw "Qualification event count exceeds $maxEvents"
        }
    }
}

function Get-PositiveProcessId {
    param([object]$Payload)

    if (-not (Has-Property $Payload 'pid')) { return [UInt64]0 }
    [UInt64]$value = 0
    if (-not [UInt64]::TryParse([string]$Payload.pid, [ref]$value) -or $value -eq 0 -or $value -gt [UInt32]::MaxValue) {
        return [UInt64]0
    }
    return $value
}

function Test-SpawnReceipt {
    param([object]$Payload, [int]$Sequence, [string]$ExpectedMapId, [string]$ExpectedRevision, [UInt64]$ExpectedProcessId)

    if (-not (Has-Property $Payload 'schema') -or $Payload.schema -ne 1 -or
        -not (Has-Property $Payload 'kind') -or [string]$Payload.kind -cne 'native_campaign_spawn' -or
        -not (Has-Property $Payload 'run_id') -or [string]$Payload.run_id -cne $RunId -or
        -not (Has-Property $Payload 'sequence') -or [string]$Payload.sequence -cne [string]$Sequence -or
        -not (Has-Property $Payload 'map_id') -or [string]$Payload.map_id -cne $ExpectedMapId -or
        -not (Has-Property $Payload 'native_id') -or [string]$Payload.native_id -cne $ExpectedMapId -or
        -not (Has-Property $Payload 'revision') -or [string]$Payload.revision -cne $ExpectedRevision -or
        -not (Has-Property $Payload 'content_hash') -or [string]$Payload.content_hash -cne $ExpectedRevision -or
        (Get-PositiveProcessId $Payload) -ne $ExpectedProcessId) {
        return $false
    }
    foreach ($field in @('room_id', 'worker_instance_id')) {
        if (-not (Has-Property $Payload $field) -or [string]$Payload.$field -cnotmatch $idPattern) {
            return $false
        }
    }
    if (-not (Has-Property $Payload 'server_phase') -or [string]$Payload.server_phase -cne 'racing') {
        return $false
    }
    foreach ($field in @('player_id', 'remote_player_id', 'map_epoch', 'round_id', 'spawn_generation')) {
        [UInt64]$number = 0
        if (-not (Has-Property $Payload $field) -or -not [UInt64]::TryParse([string]$Payload.$field, [ref]$number) -or $number -eq 0) {
            return $false
        }
    }
    foreach ($field in $requiredSpawnProof) {
        if (-not (Has-Property $Payload $field) -or $Payload.$field -isnot [bool] -or -not $Payload.$field) {
            return $false
        }
    }
    return $true
}

function Get-MapState {
    param(
        [int]$Sequence,
        [object]$CatalogEntry,
        [System.Collections.Generic.List[object]]$SpawnEvents,
        [System.Collections.Generic.List[object]]$StepEvents
    )

    $matchingSteps = @($StepEvents | Where-Object {
        $payload = $_.payload
        (Has-Property $payload 'schema') -and $payload.schema -eq 1 -and
        (Has-Property $payload 'run_id') -and [string]$payload.run_id -ceq $RunId -and
        (Has-Property $payload 'sequence') -and [string]$payload.sequence -ceq [string]$Sequence -and
        (Has-Property $payload 'map_id') -and [string]$payload.map_id -ceq [string]$CatalogEntry.id
    })
    $errorStep = $matchingSteps | Where-Object { (Has-Property $_.payload 'state') -and [string]$_.payload.state -ceq 'error' } | Select-Object -First 1
    if ($null -ne $errorStep) {
        $detail = if (Has-Property $errorStep.payload 'error') { [string]$errorStep.payload.error } else { 'client reported an unspecified error' }
        return [pscustomobject]@{ state = 'error'; problem = $detail; pids = @() }
    }

    $ready = @($matchingSteps | Where-Object {
        (Has-Property $_.payload 'state') -and [string]$_.payload.state -ceq 'ready' -and
        (Has-Property $_.payload 'role') -and [string]$_.payload.role -cin @('host', 'guest') -and
        (Get-PositiveProcessId $_.payload) -ne 0
    })
    $rolePids = @{}
    foreach ($role in @('host', 'guest')) {
        $pids = @($ready | Where-Object { [string]$_.payload.role -ceq $role } | ForEach-Object { Get-PositiveProcessId $_.payload } | Sort-Object -Unique)
        if ($pids.Count -gt 1) {
            return [pscustomobject]@{ state = 'error'; problem = "multiple $role pids reported ready"; pids = @() }
        }
        if ($pids.Count -eq 1) { $rolePids[$role] = [UInt64]$pids[0] }
    }
    if ($rolePids.Count -ne 2) {
        return [pscustomobject]@{ state = 'waiting'; problem = 'waiting for host and guest ready steps'; pids = @($rolePids.Values) }
    }
    if ($rolePids['host'] -eq $rolePids['guest']) {
        return [pscustomobject]@{ state = 'error'; problem = 'host and guest ready steps used the same pid'; pids = @($rolePids.Values) }
    }

    $expectedRevision = [string]$CatalogEntry.revision
    $matchedSpawns = [System.Collections.Generic.List[object]]::new()
    foreach ($processId in @($rolePids['host'], $rolePids['guest'])) {
        $found = $SpawnEvents | Where-Object {
            Test-SpawnReceipt $_.payload $Sequence ([string]$CatalogEntry.id) $expectedRevision $processId
        } | Select-Object -First 1
        if ($null -eq $found) {
            return [pscustomobject]@{ state = 'waiting'; problem = "waiting for valid native spawn receipt from pid $processId"; pids = @($rolePids.Values) }
        }
        $matchedSpawns.Add($found.payload)
    }
    if (@($matchedSpawns | ForEach-Object player_id | Sort-Object -Unique).Count -ne 2) {
        return [pscustomobject]@{ state = 'error'; problem = 'host and guest spawn receipts used the same player_id'; pids = @($rolePids.Values) }
    }
    if ([string]$matchedSpawns[0].remote_player_id -cne [string]$matchedSpawns[1].player_id -or
        [string]$matchedSpawns[1].remote_player_id -cne [string]$matchedSpawns[0].player_id) {
        return [pscustomobject]@{ state = 'error'; problem = 'each client must observe the other racer'; pids = @($rolePids.Values) }
    }
    foreach ($field in @('room_id', 'worker_instance_id', 'map_epoch', 'round_id')) {
        if (@($matchedSpawns | ForEach-Object { $_.$field } | Sort-Object -Unique).Count -ne 1) {
            return [pscustomobject]@{ state = 'error'; problem = "host and guest spawn receipts disagree on $field"; pids = @($rolePids.Values) }
        }
    }
    return [pscustomobject]@{ state = 'ready'; problem = $null; pids = @($rolePids['host'], $rolePids['guest']) }
}

$catalog = @(Read-Catalog $CatalogPath)
$catalogById = [Collections.Generic.Dictionary[string, object]]::new([StringComparer]::Ordinal)
foreach ($entry in $catalog) { $catalogById[[string]$entry.id] = $entry }

if ($null -ne $MapId -and $MapId.Count -ne 0) {
    $requested = @($MapId | Sort-Object -Unique)
    foreach ($requestedId in $requested) {
        if (-not $catalogById.ContainsKey($requestedId)) {
            throw "Requested MapId is not in the local campaign catalog: $requestedId"
        }
    }
    $selectedMaps = @($catalog | Where-Object { $requested -ccontains [string]$_.id })
}
else {
    $selectedMaps = $catalog
}
$isSubset = $selectedMaps.Count -ne $catalog.Count

$tailStates = @($LogPath | Sort-Object -Unique | ForEach-Object { New-TailState $_ })
if ($tailStates.Count -eq 0) { throw 'At least one LogPath is required' }
if (Test-Path -LiteralPath $controllerReportPath) {
    throw "RunDirectory already contains a controller report: $controllerReportPath"
}
if (Test-Path -LiteralPath $commandPath) {
    try { $existingCommand = Get-Content -LiteralPath $commandPath -Raw | ConvertFrom-Json }
    catch { throw "RunDirectory contains an unreadable command.json: $($_.Exception.Message)" }
    if (-not (Has-Property $existingCommand 'run_id') -or [string]$existingCommand.run_id -cne $RunId) {
        throw 'RunDirectory command.json belongs to a different run_id'
    }
}

$spawnEvents = [System.Collections.Generic.List[object]]::new()
$stepEvents = [System.Collections.Generic.List[object]]::new()
$diagnostics = [System.Collections.Generic.List[object]]::new()
$results = [System.Collections.Generic.List[object]]::new()
$sequence = 0
$startedUtc = [DateTimeOffset]::UtcNow

try {
    foreach ($entry in $selectedMaps) {
        $sequence++
        Write-AtomicJson $commandPath ([ordered]@{
            schema = 1
            run_id = $RunId
            sequence = $sequence
            map_id = [string]$entry.id
            revision = [string]$entry.revision
        }) 3
        Write-Host "[$sequence/$($selectedMaps.Count)] Waiting for $($entry.id)"

        $mapStarted = [DateTimeOffset]::UtcNow
        $deadline = $mapStarted.AddSeconds($PerMapTimeoutSeconds)
        $outcome = $null
        do {
            foreach ($tail in $tailStates) {
                $lines = @(Read-AppendedLines $tail)
                if ($lines.Count -ne 0) { Add-ParsedEvents $lines $tail.path $spawnEvents $stepEvents $diagnostics }
            }
            $state = Get-MapState $sequence $entry $spawnEvents $stepEvents
            if ($state.state -eq 'ready') {
                $outcome = [pscustomobject]@{ status = 'passed'; problem = $null; pids = @($state.pids) }
                break
            }
            if ($state.state -eq 'error') {
                $outcome = [pscustomobject]@{ status = 'failed'; problem = $state.problem; pids = @($state.pids) }
                break
            }
            if ([DateTimeOffset]::UtcNow -ge $deadline) {
                $outcome = [pscustomobject]@{ status = 'timeout'; problem = $state.problem; pids = @($state.pids) }
                break
            }
            Start-Sleep -Milliseconds $PollMilliseconds
        } while ($true)

        $results.Add([pscustomobject]@{
            sequence = $sequence
            map_id = [string]$entry.id
            revision = [string]$entry.revision
            status = $outcome.status
            problem = $outcome.problem
            pids = @($outcome.pids)
            elapsed_seconds = [Math]::Round(([DateTimeOffset]::UtcNow - $mapStarted).TotalSeconds, 3)
        })
        Write-Host "[$sequence/$($selectedMaps.Count)] $($entry.id): $($outcome.status)"
    }
}
finally {
    # An empty terminal command advances the sequence so both clients leave the final room.
    $sequence++
    Write-AtomicJson $commandPath ([ordered]@{
        schema = 1
        run_id = $RunId
        sequence = $sequence
        map_id = ''
        revision = ''
    }) 3
}

$validatorPassed = $false
$validatorError = $null
try {
    & $validatorPath -CatalogPath $CatalogPath -ReceiptPath @($tailStates.path) -RunId $RunId -ReportPath $qualificationReportPath
    $validatorPassed = $true
}
catch {
    $validatorError = $_.Exception.Message
}

$failedMaps = @($results | Where-Object status -CNE 'passed')
$requestedCoverageComplete = $failedMaps.Count -eq 0 -and $results.Count -eq $selectedMaps.Count
$evidenceComplete = -not $isSubset -and $requestedCoverageComplete -and $validatorPassed
$controllerReport = [ordered]@{
    schema = 1
    kind = 'native_campaign_controller_report'
    run_id = $RunId
    started_utc = $startedUtc.ToString('O')
    completed_utc = [DateTimeOffset]::UtcNow.ToString('O')
    subset_run = $isSubset
    requested_map_count = $selectedMaps.Count
    passed_map_count = @($results | Where-Object status -CEQ 'passed').Count
    requested_coverage_complete = $requestedCoverageComplete
    validator_passed = $validatorPassed
    validator_error = $validatorError
    evidence_complete = $evidenceComplete
    native_qualification_claimed = $false
    command_path = $commandPath
    qualification_report_path = $qualificationReportPath
    log_paths = @($tailStates.path)
    diagnostics = @($diagnostics | Select-Object -Last 100)
    maps = @($results)
    notes = @(
        'The controller never starts, stops, or automates game processes.',
        'Subset coverage is smoke evidence only and cannot complete qualification.',
        'Only the unchanged 73-map validator can set validator_passed.'
    )
}
Write-AtomicJson $controllerReportPath $controllerReport 8

if (-not $requestedCoverageComplete) {
    throw "Native campaign controller failed $($failedMaps.Count) requested maps. Report: $controllerReportPath"
}
if (-not $isSubset -and -not $validatorPassed) {
    throw "All controller steps passed, but qualification validation failed: $validatorError"
}

if ($isSubset) {
    Write-Host "Subset smoke completed for $($selectedMaps.Count) maps; qualification remains incomplete."
}
else {
    Write-Host 'All 73 controller steps and qualification validation passed; qualification remains explicitly unclaimed by this tool.'
}
Write-Host "Controller report: $controllerReportPath"

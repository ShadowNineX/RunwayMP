param([Parameter(Mandatory)][string]$FixtureRoot)
$ErrorActionPreference = 'Stop'
$root = (Resolve-Path -LiteralPath $FixtureRoot).Path
$temporaryBoundary = [IO.Path]::GetFullPath([IO.Path]::GetTempPath()).TrimEnd([IO.Path]::DirectorySeparatorChar) + [IO.Path]::DirectorySeparatorChar
if (!$root.StartsWith($temporaryBoundary, [StringComparison]::OrdinalIgnoreCase) -or
    (Split-Path -Leaf $root) -notlike 'runwaymp-junction-*') {
    throw 'Junction fixture must be inside its explicit temporary test directory.'
}
$target = Join-Path $root 'target'
$link = Join-Path $root 'junction'
if (!(Test-Path -LiteralPath $target -PathType Container) -or (Test-Path -LiteralPath $link)) {
    throw 'Junction fixture paths are not ready.'
}
New-Item -ItemType Junction -Path $link -Target $target | Out-Null

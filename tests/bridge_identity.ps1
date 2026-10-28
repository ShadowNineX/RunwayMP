#requires -Version 7.0
$ErrorActionPreference = 'Stop'

$root = Split-Path $PSScriptRoot -Parent
$vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer\vswhere.exe'
if (-not (Test-Path -LiteralPath $vswhere)) {
    throw "Visual Studio locator was not found: $vswhere"
}

$installationPath = & $vswhere -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
if ([string]::IsNullOrWhiteSpace($installationPath)) {
    throw 'No Visual Studio installation with the C++ build tools was found.'
}

$vsDevCmd = Join-Path $installationPath 'Common7\Tools\VsDevCmd.bat'
if (-not (Test-Path -LiteralPath $vsDevCmd)) {
    throw "Visual Studio developer command prompt was not found: $vsDevCmd"
}

$outputDirectory = Join-Path $root 'build/prototype/bridge-identity-tests'
New-Item -ItemType Directory -Path $outputDirectory -Force | Out-Null
$source = Join-Path $root 'tests/fixtures/bridge_object_identity.cpp'
$output = Join-Path $outputDirectory 'bridge-object-identity-tests.exe'
$object = Join-Path $outputDirectory 'bridge_object_identity.obj'
$command = 'call "{0}" -no_logo && cl.exe /nologo /std:c++20 /EHsc /W4 /WX /I "{1}" "{2}" /Fe:"{3}" /Fo:"{4}" && "{3}"' -f $vsDevCmd, (Join-Path $root 'bridge'), $source, $output, $object

& cmd.exe /d /s /c $command
if ($LASTEXITCODE -ne 0) {
    throw "Bridge identity fixture failed with exit code $LASTEXITCODE."
}

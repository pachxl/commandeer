#requires -Version 5.1
<#
.SYNOPSIS
Runs offline static and synthetic-fixture validation for native/packaging.

.DESCRIPTION
Uses only synthetic placeholder files in a temporary directory. It does not
require an NSIS compiler, an installed application, registry access, a real
user profile, or a signing key. It never executes an installer or uninstaller.
#>
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

. (Join-Path $PSScriptRoot 'build.ps1')

$script:checks = 0

function Assert-True {
  param(
    [Parameter(Mandatory = $true)][bool]$Condition,
    [Parameter(Mandatory = $true)][string]$Message
  )
  if (-not $Condition) {
    throw "Assertion failed: $Message"
  }
  $script:checks++
}

function Assert-Equal {
  param(
    [AllowNull()][object]$Expected,
    [AllowNull()][object]$Actual,
    [Parameter(Mandatory = $true)][string]$Message
  )
  if ($Expected -ne $Actual) {
    throw "Assertion failed: $Message (expected '$Expected', got '$Actual')"
  }
  $script:checks++
}

function New-SyntheticPe {
  param(
    [Parameter(Mandatory = $true)][string]$Path,
    [uint16]$Machine = 0x8664
  )
  $bytes = New-Object byte[] 512
  $bytes[0] = 0x4D
  $bytes[1] = 0x5A
  [BitConverter]::GetBytes([uint32]0x80).CopyTo($bytes, 0x3C)
  $bytes[0x80] = 0x50
  $bytes[0x81] = 0x45
  $bytes[0x82] = 0x00
  $bytes[0x83] = 0x00
  [BitConverter]::GetBytes($Machine).CopyTo($bytes, 0x84)
  [System.IO.File]::WriteAllBytes($Path, $bytes)
}

$packagingRoot = $PSScriptRoot
$installerPath = Join-Path $packagingRoot 'installer.nsi'
$buildPath = Join-Path $packagingRoot 'build.ps1'
$tempRoot = Join-Path ([System.IO.Path]::GetTempPath()) ('commandeer-packaging-validate-' + [Guid]::NewGuid().ToString('N'))

try {
  New-Item -ItemType Directory -Path $tempRoot -Force | Out-Null

  # Definition and identity checks.
  Test-InstallerDefinition -PackagingRoot $packagingRoot
  $script:checks++
  $installerText = [System.IO.File]::ReadAllText($installerPath)
  Assert-True $installerText.Contains('!define PRODUCTNAME "commandeer"') 'product name must remain commandeer'
  Assert-True $installerText.Contains('!define MANUFACTURER "commandeer"') 'manufacturer must remain commandeer'
  Assert-True $installerText.Contains('!define BUNDLEID "dev.commandeer"') 'bundle id must remain dev.commandeer'
  Assert-True $installerText.Contains('!define PROTOCOL "commandeer"') 'protocol must remain commandeer'
  Assert-True $installerText.Contains('InstallDir "$LOCALAPPDATA\${PRODUCTNAME}"') 'install dir must remain per-user LOCALAPPDATA'
  Assert-True (-not [regex]::IsMatch($installerText, '(?i)\b(msiexec\s+/x|ExecWait[^\r\n]*uninstall|UninstallString[^\r\n]*/UPDATE)')) 'installer must not invoke an old uninstaller'
  Assert-True (-not $installerText.Contains('WebView2')) 'native package must not depend on WebView2'
  $buildText = [System.IO.File]::ReadAllText($buildPath)
  Assert-True (-not [regex]::IsMatch($buildText, '(?i)(Registry::|Get-ItemProperty|reg\.exe|\breg\s+query\b|Start-Process)')) 'build script must not access the registry or launch installers'

  # NSIS string escaping and version conversion.
  Assert-Equal 'C:\fixture $$dir\app.exe' (ConvertTo-NsisString 'C:\fixture $dir\app.exe') 'dollar signs must be escaped for NSIS'
  Assert-Equal 'C:\fixture $\"quoted$\".exe' (ConvertTo-NsisString 'C:\fixture "quoted".exe') 'double quotes must be escaped for NSIS'
  Assert-Equal 'C:\fixture $\`tick$\`.exe' (ConvertTo-NsisString 'C:\fixture `tick`.exe') 'backticks must be escaped for NSIS'
  Assert-Equal '1.2.3.0' (Get-VersionWithBuild -PackageVersion '1.2.3') 'plain semver gets zero fourth component'
  Assert-Equal '1.2.3.7' (Get-VersionWithBuild -PackageVersion '1.2.3+7') 'numeric build metadata becomes fourth component'
  Assert-Equal '1.2.3.12' (Get-VersionWithBuild -PackageVersion '1.2.3-beta+12') 'prerelease with numeric build metadata works'
  Assert-Equal '1.2.3.0' (Get-VersionWithBuild -PackageVersion '1.2.3+text') 'non-numeric build metadata becomes zero'
  Assert-Equal '2.3.4-beta+5' (Resolve-PackageVersion -ExplicitVersion 'v2.3.4-beta+5' -RepoRoot $packagingRoot) 'leading v is stripped and semver validated'
  $versionRejected = $false
  try {
    Resolve-PackageVersion -ExplicitVersion 'not-a-version' -RepoRoot $packagingRoot | Out-Null
  }
  catch {
    $versionRejected = $true
  }
  Assert-True $versionRejected 'invalid versions must be rejected'

  # Synthetic PE fixtures (placeholder headers only; never executed).
  $fakeExe = Join-Path $tempRoot 'commandeer.exe'
  $fakeHelper = Join-Path $tempRoot 'preflight-helper.exe'
  $fakeX86 = Join-Path $tempRoot 'fixture-x86.exe'
  $fakeText = Join-Path $tempRoot 'fixture.txt'
  $fakeIcon = Join-Path $tempRoot 'fixture icon.ico'
  New-SyntheticPe -Path $fakeExe
  New-SyntheticPe -Path $fakeHelper
  New-SyntheticPe -Path $fakeX86 -Machine 0x014C
  [System.IO.File]::WriteAllText($fakeText, 'not a PE file')
  [System.IO.File]::WriteAllBytes($fakeIcon, [byte[]](0, 0, 1, 0))
  Assert-True (Test-PeX64 $fakeExe) 'synthetic x64 PE fixture must pass PE check'
  Assert-True (Test-PeX64 $fakeHelper) 'synthetic helper PE fixture must pass PE check'
  Assert-True (-not (Test-PeX64 $fakeX86)) 'x86 PE fixture must fail x64 check'
  Assert-True (-not (Test-PeX64 $fakeText)) 'text fixture must fail PE check'

  # Generated build-config content, including injectable helper and escaping.
  $configWithoutHelper = New-BuildConfigContent -PackageVersion '9.8.7' -VersionWithBuild '9.8.7.0' -MainBinaryPath 'C:\fixture $root\commandeer.exe' -IconFile 'C:\fixture $root\icon.ico' -PreflightHelper $null -EstimatedSizeKb 123
  Assert-True $configWithoutHelper.Contains('!define VERSION "9.8.7"') 'config must carry version'
  Assert-True $configWithoutHelper.Contains('!define VERSIONWITHBUILD "9.8.7.0"') 'config must carry VIProductVersion'
  Assert-True $configWithoutHelper.Contains('!define MAINBINARYSRCPATH "C:\fixture $$root\commandeer.exe"') 'config must escape exe path'
  Assert-True $configWithoutHelper.Contains('!define PREFLIGHT_HELPER_PATH ""') 'missing helper must leave helper define empty'
  Assert-True $configWithoutHelper.Contains('!define ESTIMATEDSIZE 123') 'config must carry estimated size'
  $configWithHelper = New-BuildConfigContent -PackageVersion '9.8.7' -VersionWithBuild '9.8.7.0' -MainBinaryPath 'C:\fixture $root\commandeer.exe' -IconFile 'C:\fixture $root\icon.ico' -PreflightHelper 'C:\fixture $root\preflight helper.exe' -EstimatedSizeKb 123
  Assert-True $configWithHelper.Contains('!define PREFLIGHT_HELPER_PATH "C:\fixture $$root\preflight helper.exe"') 'supplied helper path must be embedded and escaped'

  # Negative fixture: tampering with the legacy gate must fail the static check.
  $negativeRoot = Join-Path $tempRoot 'negative-definition'
  New-Item -ItemType Directory -Path (Join-Path $negativeRoot 'includes') -Force | Out-Null
  $tampered = $installerText.Replace('!if "${PREFLIGHT_HELPER_PATH}" == ""', '!if "disabled" == "disabled"')
  [System.IO.File]::WriteAllText((Join-Path $negativeRoot 'installer.nsi'), $tampered)
  Copy-Item -LiteralPath (Join-Path $packagingRoot 'includes\tauri-utils.nsh') -Destination (Join-Path $negativeRoot 'includes\tauri-utils.nsh') -Force
  $negativeRejected = $false
  try {
    Test-InstallerDefinition -PackagingRoot $negativeRoot
  }
  catch {
    $negativeRejected = $true
  }
  Assert-True $negativeRejected 'tampered legacy preflight gate must fail static validation'

  # End-to-end -ValidateOnly runs using synthetic placeholder paths only.
  $hostExe = (Get-Process -Id $PID).Path
  $fixtureDir = Join-Path $tempRoot 'fixture $root with spaces'
  $fixtureOut = Join-Path $tempRoot 'fixture output'
  New-Item -ItemType Directory -Path $fixtureDir -Force | Out-Null
  $fixtureExe = Join-Path $fixtureDir 'commandeer.exe'
  $fixtureHelper = Join-Path $fixtureDir 'preflight helper.exe'
  $fixtureIcon = Join-Path $fixtureDir 'icon.ico'
  New-SyntheticPe -Path $fixtureExe
  New-SyntheticPe -Path $fixtureHelper
  [System.IO.File]::WriteAllBytes($fixtureIcon, [byte[]](0, 0, 1, 0))

  $commonArgs = @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', $buildPath, '-ExePath', $fixtureExe, '-IconPath', $fixtureIcon, '-OutputDirectory', $fixtureOut, '-Version', '3.2.1', '-ValidateOnly')
  $outputWithHelper = (& $hostExe @commonArgs -PreflightHelperPath $fixtureHelper 2>&1 | Out-String)
  Assert-Equal 0 $LASTEXITCODE 'ValidateOnly with synthetic helper must exit 0'
  Assert-True $outputWithHelper.Contains('No installer was compiled (ValidateOnly)') 'ValidateOnly must not compile'
  Assert-True ($outputWithHelper -match 'Preflight helper: .*preflight helper\.exe') 'ValidateOnly must report injected helper'

  $outputWithoutHelper = (& $hostExe @commonArgs 2>&1 | Out-String)
  Assert-Equal 0 $LASTEXITCODE 'ValidateOnly without helper must exit 0'
  Assert-True $outputWithoutHelper.Contains('not supplied (legacy installs will abort before mutation)') 'missing helper must be reported as fail-closed'

  $noArtifacts = $true
  if (Test-Path -LiteralPath $fixtureOut) {
    $artifacts = @(Get-ChildItem -LiteralPath $fixtureOut -Recurse -File -ErrorAction SilentlyContinue)
    if ($artifacts.Count -gt 0) {
      $noArtifacts = $false
    }
  }
  Assert-True $noArtifacts 'ValidateOnly must not create installer artifacts'

  $invalidArgs = @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', $buildPath, '-ExePath', $fakeText, '-IconPath', $fixtureIcon, '-OutputDirectory', $fixtureOut, '-Version', '3.2.1', '-ValidateOnly')
  $previousErrorAction = $ErrorActionPreference
  try {
    $ErrorActionPreference = 'Continue'
    $outputInvalid = (& $hostExe @invalidArgs 2>&1 | Out-String)
    $invalidExit = $LASTEXITCODE
  }
  finally {
    $ErrorActionPreference = $previousErrorAction
  }
  Assert-True ($invalidExit -ne 0) 'non-PE executable must fail validation'
  Assert-True ($outputInvalid -match 'not an x64 Windows PE') 'invalid exe must produce a clear PE error'

  Write-Output ("OK: {0} static and synthetic-fixture checks passed. No NSIS compiler, installer, uninstaller, registry, or real profile was accessed." -f $script:checks)
}
finally {
  if (Test-Path -LiteralPath $tempRoot) {
    Remove-Item -LiteralPath $tempRoot -Recurse -Force -ErrorAction SilentlyContinue
  }
}

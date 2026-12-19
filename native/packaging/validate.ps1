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
    [uint16]$Machine = 0x8664,
    [string]$VersionText,
    [string]$StorageProfile = 'production'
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
  if (-not [string]::IsNullOrWhiteSpace($VersionText)) {
    $versionBytes = [System.Text.Encoding]::Unicode.GetBytes("ProductVersion`0$VersionText`0StorageProfile`0$StorageProfile`0")
    if ((0xA0 + $versionBytes.Length) -gt $bytes.Length) {
      throw 'Synthetic PE version text is too long'
    }
    [System.Array]::Copy($versionBytes, 0, $bytes, 0xA0, $versionBytes.Length)
  }
  [System.IO.File]::WriteAllBytes($Path, $bytes)
}

function Set-FixtureText {
  param(
    [Parameter(Mandatory = $true)][string]$Path,
    [Parameter(Mandatory = $true)][string]$Text
  )
  $encoding = New-Object System.Text.UTF8Encoding($false)
  [System.IO.File]::WriteAllText($Path, $Text, $encoding)
}

function Get-FixtureIniValue {
  param(
    [Parameter(Mandatory = $true)][string]$Path,
    [Parameter(Mandatory = $true)][string]$Section,
    [Parameter(Mandatory = $true)][string]$Key
  )
  $current = ''
  foreach ($line in [System.IO.File]::ReadAllLines($Path)) {
    $trimmed = $line.Trim()
    if ($trimmed.StartsWith('[') -and $trimmed.EndsWith(']')) {
      $current = $trimmed.Substring(1, $trimmed.Length - 2)
      continue
    }
    if ($current -ne $Section) {
      continue
    }
    $separator = $trimmed.IndexOf('=')
    if (($separator -gt 0) -and ($trimmed.Substring(0, $separator) -eq $Key)) {
      return $trimmed.Substring($separator + 1)
    }
  }
  return ''
}

function New-TransactionFixture {
  param(
    [Parameter(Mandatory = $true)][string]$Root,
    [Parameter(Mandatory = $true)][ValidateSet('after-first-activation', 'fresh-activation', 'committed-cleanup')][string]$Scenario
  )
  New-Item -ItemType Directory -Path $Root -Force | Out-Null
  $oldExe = '0'
  $oldUninstaller = '0'
  $priorNative = '0'
  if ($Scenario -eq 'after-first-activation') {
    $oldExe = '1'
    $oldUninstaller = '1'
    $priorNative = '1'
    Set-FixtureText -Path (Join-Path $Root 'commandeer.exe') -Text 'NEW-EXE'
    Set-FixtureText -Path (Join-Path $Root 'commandeer.exe.old') -Text 'OLD-EXE'
    Set-FixtureText -Path (Join-Path $Root 'uninstall.exe.old') -Text 'OLD-UNINSTALLER'
    Set-FixtureText -Path (Join-Path $Root 'uninstall.exe.new') -Text 'NEW-UNINSTALLER'
  }
  elseif ($Scenario -eq 'fresh-activation') {
    Set-FixtureText -Path (Join-Path $Root 'commandeer.exe') -Text 'NEW-EXE'
    Set-FixtureText -Path (Join-Path $Root 'uninstall.exe.new') -Text 'NEW-UNINSTALLER'
  }
  else {
    $oldExe = '1'
    $oldUninstaller = '1'
    $priorNative = '1'
    Set-FixtureText -Path (Join-Path $Root 'commandeer.exe') -Text 'NEW-EXE'
    Set-FixtureText -Path (Join-Path $Root 'uninstall.exe') -Text 'NEW-UNINSTALLER'
    Set-FixtureText -Path (Join-Path $Root 'commandeer.exe.old') -Text 'OLD-EXE'
    Set-FixtureText -Path (Join-Path $Root 'uninstall.exe.old') -Text 'OLD-UNINSTALLER'
  }
  $journal = "[commandeer-install]`r`nFormat=1`r`nPackagingId=gpui-native-nsis-1`r`nState=prepared`r`nOldExe=$oldExe`r`nOldUninstaller=$oldUninstaller`r`nPriorNative=$priorNative`r`n"
  Set-FixtureText -Path (Join-Path $Root 'commandeer-install-journal.ini') -Text $journal
  if ($Scenario -eq 'committed-cleanup') {
    $commit = "[commandeer-install]`r`nFormat=1`r`nPackagingId=gpui-native-nsis-1`r`nState=committed`r`n"
    Set-FixtureText -Path (Join-Path $Root 'commandeer-install-committed.ini') -Text $commit
  }
}

# Offline model of the installer's documented journal recovery rules. This is a
# fixture expectation check, not an execution of the compiled NSIS installer.
function Invoke-FixtureTransactionRecovery {
  param(
    [Parameter(Mandatory = $true)][string]$Root,
    [switch]$FailExeRestore
  )
  $section = 'commandeer-install'
  $journalPath = Join-Path $Root 'commandeer-install-journal.ini'
  $commitPath = Join-Path $Root 'commandeer-install-committed.ini'
  $exePath = Join-Path $Root 'commandeer.exe'
  $uninstallerPath = Join-Path $Root 'uninstall.exe'
  $exeOld = Join-Path $Root 'commandeer.exe.old'
  $uninstallerOld = Join-Path $Root 'uninstall.exe.old'

  if (Test-Path -LiteralPath $commitPath) {
    if ((Get-FixtureIniValue -Path $commitPath -Section $section -Key 'State') -ne 'committed') {
      return $false
    }
    foreach ($backup in @($exeOld, $uninstallerOld)) {
      if (Test-Path -LiteralPath $backup) {
        Remove-Item -LiteralPath $backup -Force
      }
    }
    foreach ($staged in @((Join-Path $Root 'commandeer.exe.new'), (Join-Path $Root 'uninstall.exe.new'))) {
      if (Test-Path -LiteralPath $staged) {
        Remove-Item -LiteralPath $staged -Force
      }
    }
    if (Test-Path -LiteralPath $journalPath) {
      Remove-Item -LiteralPath $journalPath -Force
    }
    Remove-Item -LiteralPath $commitPath -Force
    return $true
  }

  if (-not (Test-Path -LiteralPath $journalPath)) {
    return ((-not (Test-Path -LiteralPath $exeOld)) -and (-not (Test-Path -LiteralPath $uninstallerOld)))
  }
  if ((Get-FixtureIniValue -Path $journalPath -Section $section -Key 'State') -ne 'prepared') {
    return $false
  }
  $oldExe = Get-FixtureIniValue -Path $journalPath -Section $section -Key 'OldExe'
  $oldUninstaller = Get-FixtureIniValue -Path $journalPath -Section $section -Key 'OldUninstaller'
  $priorNative = Get-FixtureIniValue -Path $journalPath -Section $section -Key 'PriorNative'
  if (($oldExe -notin @('0', '1')) -or ($oldUninstaller -notin @('0', '1')) -or ($priorNative -notin @('0', '1'))) {
    return $false
  }

  $components = @(
    @{ Destination = $exePath; Backup = $exeOld; OriginallyPresent = $oldExe; FailRestore = [bool]$FailExeRestore },
    @{ Destination = $uninstallerPath; Backup = $uninstallerOld; OriginallyPresent = $oldUninstaller; FailRestore = $false }
  )
  foreach ($component in $components) {
    if ($component.OriginallyPresent -eq '1') {
      if (Test-Path -LiteralPath $component.Backup) {
        if (Test-Path -LiteralPath $component.Destination) {
          Remove-Item -LiteralPath $component.Destination -Force
        }
        if ($component.FailRestore) {
          return $false
        }
        Move-Item -LiteralPath $component.Backup -Destination $component.Destination
        if (-not (Test-Path -LiteralPath $component.Destination)) {
          return $false
        }
      }
      elseif (-not (Test-Path -LiteralPath $component.Destination)) {
        return $false
      }
    }
    else {
      if (Test-Path -LiteralPath $component.Backup) {
        return $false
      }
      if (Test-Path -LiteralPath $component.Destination) {
        Remove-Item -LiteralPath $component.Destination -Force
      }
    }
  }

  foreach ($staged in @((Join-Path $Root 'commandeer.exe.new'), (Join-Path $Root 'uninstall.exe.new'))) {
    if (Test-Path -LiteralPath $staged) {
      Remove-Item -LiteralPath $staged -Force
    }
  }
  Remove-Item -LiteralPath $journalPath -Force
  return $true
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
  Assert-True $installerText.Contains('commandeer-preflight.exe" --preflight --install-dir "$INSTDIR"') 'installer must invoke the preflight exporter before replacing files'
  Assert-True ($installerText.Contains('CopyFiles /SILENT "$PLUGINSDIR\commandeer-preflight-report.json" "$TEMP"')) 'failed preflight report must be copied out of the temporary plugin directory'
  Assert-True ($installerText -match '(?s)CopyFiles /SILENT "\$PLUGINSDIR\\commandeer-preflight-report\.json" "\$TEMP".*?StrCpy \$R9 "[^"\r\n]*\$TEMP\\commandeer-preflight-report\.json"') 'preflight failure message must name the preserved report path'
  Assert-True ($installerText -match '(?s)Delete "\$PLUGINSDIR\\commandeer-preflight\.exe".*?Goto preflight_fatal') 'a cancelled process close during preflight must abort directly without the leftover-import prompt'
  $buildText = [System.IO.File]::ReadAllText($buildPath)
  Assert-True (-not [regex]::IsMatch($buildText, '(?i)(Registry::|Get-ItemProperty|reg\.exe|\breg\s+query\b|Start-Process)')) 'build script must not access the registry or launch installers'
  Assert-True $buildText.Contains('--features production-profile') 'native build must enable the production-profile feature'
  Assert-True $buildText.Contains('COMMANDEER_RELEASE_VERSION') 'native build must pass the release version env var'
  Test-ProductionProfileManifest -CargoManifestPath (Join-Path (Join-Path $packagingRoot '..') 'Cargo.toml')
  $script:checks++
  $profileText = [System.IO.File]::ReadAllText((Join-Path (Join-Path (Join-Path $packagingRoot '..') 'src') 'profile.rs'))
  Assert-True $profileText.Contains('pub const APP_VERSION: &str') 'native profile must expose APP_VERSION'
  Assert-True $profileText.Contains('option_env!("COMMANDEER_RELEASE_VERSION")') 'APP_VERSION must use COMMANDEER_RELEASE_VERSION with fallback'
  $missingFeatureManifest = Join-Path $tempRoot 'missing-feature-Cargo.toml'
  Set-FixtureText -Path $missingFeatureManifest -Text "[features]`ndefault = []`n"
  $manifestRejected = $false
  try {
    Test-ProductionProfileManifest -CargoManifestPath $missingFeatureManifest | Out-Null
  }
  catch {
    $manifestRejected = $true
  }
  Assert-True $manifestRejected 'production-profile feature manifest requirement must fail closed'
  $defaultFeatureManifest = Join-Path $tempRoot 'default-feature-Cargo.toml'
  Set-FixtureText -Path $defaultFeatureManifest -Text "[features]`ndefault = [`"production-profile`"]`nproduction-profile = []`n"
  $defaultRejected = $false
  try {
    Test-ProductionProfileManifest -CargoManifestPath $defaultFeatureManifest | Out-Null
  }
  catch {
    $defaultRejected = $true
  }
  Assert-True $defaultRejected 'production-profile must remain off by default'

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
  $previousReleaseVersion = [Environment]::GetEnvironmentVariable('RELEASE_VERSION')
  try {
    [Environment]::SetEnvironmentVariable('RELEASE_VERSION', $null, 'Process')
    $explicitVersionRejected = $false
    try {
      Resolve-PackageVersion -ExplicitVersion '' -RepoRoot $tempRoot -RequireExplicit | Out-Null
    }
    catch {
      $explicitVersionRejected = $true
    }
    Assert-True $explicitVersionRejected 'production packaging must reject a missing explicit release version'
  }
  finally {
    [Environment]::SetEnvironmentVariable('RELEASE_VERSION', $previousReleaseVersion, 'Process')
  }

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

  # Transaction hardening and fail-closed policy literals.
  Assert-True $installerText.Contains('!define TX_JOURNAL "commandeer-install-journal.ini"') 'transaction journal file must remain explicit'
  Assert-True $installerText.Contains('!define TX_COMMIT "commandeer-install-committed.ini"') 'transaction commit marker must remain separate'
  Assert-True ($installerText.Contains('"OldExe" "$TxExeOriginallyPresent"') -and $installerText.Contains('"OldUninstaller" "$TxUninstallerOriginallyPresent"')) 'journal must record both original destination states'
  Assert-True $installerText.Contains('"PriorNative" "$TxPriorNativeMarker"') 'journal must record whether the prior install was already native'
  Assert-True $installerText.Contains('The backup files and existing installation were left unchanged.') 'backups without a journal must be preserved fail-closed'
  Assert-True ($installerText -match '(?s)\$\{If\} \$LegacyMsiInstall = 1.*?Goto init_abort') 'legacy MSI migration must remain blocked'
  Assert-True ($installerText -match '(?s)!if "\$\{PREFLIGHT_HELPER_PATH\}" == ""\s+\$\{If\} \$IsLegacyInstall <> 1[^!]*?\$\{EndIf\}\s+StrCpy \$R9 "A legacy Commandeer installation was found.*?Goto preflight_abort') 'legacy preflight must remain fail-closed without a helper'

  # Negative fixtures: tampering with each critical hardening rule must fail.
  $journalCallLine = "  Call WriteInstallerJournal`n"
  $exeBackupLine = '  Rename "$INSTDIR\${MAINBINARYNAME}.exe" "$INSTDIR\${MAINBINARYNAME}.exe.old"' + "`n"
  $commitCallLine = "  Call WriteInstallerCommit`n"
  $registrationWriteCheck = '  WriteRegStr HKCU "${MANUPRODUCTKEY}" "" $INSTDIR' + "`n  IfErrors registration_failed"
  $negativeCases = @(
    @{ Name = 'legacy preflight gate'; Text = $installerText.Replace('!if "${PREFLIGHT_HELPER_PATH}" == ""', '!if "disabled" == "disabled"') },
    @{ Name = 'journal ordering'; Text = $installerText.Replace($journalCallLine, '').Replace($exeBackupLine, $exeBackupLine + $journalCallLine) },
    @{ Name = 'registration error check'; Text = $installerText.Replace($registrationWriteCheck, '  WriteRegStr HKCU "${MANUPRODUCTKEY}" "" $INSTDIR') },
    @{ Name = 'commit ordering'; Text = $installerText.Replace($commitCallLine, '').Replace("Section `"Install`"`n", "Section `"Install`"`n  Call WriteInstallerCommit`n") },
    @{ Name = 'process stop before preflight helper'; Text = ([regex]'(?m)^      Call EnsureAppStopped\r?\n').Replace($installerText, '', 1) },
    @{ Name = 'previous app restart after failed preflight'; Text = ([regex]'(?m)^    Call ResumePreviousApp\r?\n').Replace($installerText, '', 1) },
    @{ Name = 'provisional marker preflight suppression'; Text = $installerText.Replace('StrCpy $R0 ""', '; removed provisional marker suppression') }
  )
  $negativeIndex = 0
  foreach ($negativeCase in $negativeCases) {
    $negativeRoot = Join-Path $tempRoot ('negative-definition-' + [string]$negativeIndex)
    $negativeIndex++
    New-Item -ItemType Directory -Path (Join-Path $negativeRoot 'includes') -Force | Out-Null
    [System.IO.File]::WriteAllText((Join-Path $negativeRoot 'installer.nsi'), $negativeCase.Text)
    Copy-Item -LiteralPath (Join-Path $packagingRoot 'includes\tauri-utils.nsh') -Destination (Join-Path $negativeRoot 'includes\tauri-utils.nsh') -Force
    $negativeRejected = $false
    try {
      Test-InstallerDefinition -PackagingRoot $negativeRoot
    }
    catch {
      $negativeRejected = $true
    }
    Assert-True $negativeRejected ("tampered {0} must fail static validation" -f $negativeCase.Name)
  }

  # Realistic offline fixtures for the documented transaction journal states.
  # These exercise the fixture recovery model only; no installer is executed.
  $mixedFixture = Join-Path $tempRoot 'fixture-after-first-activation'
  New-TransactionFixture -Root $mixedFixture -Scenario 'after-first-activation'
  Assert-Equal 'NEW-EXE' ([System.IO.File]::ReadAllText((Join-Path $mixedFixture 'commandeer.exe'))) 'mixed fixture must start with the first new-file rename applied'
  Assert-True ([System.IO.File]::ReadAllText((Join-Path $mixedFixture 'commandeer-install-journal.ini')).Contains('OldUninstaller=1')) 'mixed fixture journal must record both previous files'
  Assert-True (Invoke-FixtureTransactionRecovery -Root $mixedFixture) 'prepared journal fixture recovery must succeed'
  Assert-Equal 'OLD-EXE' ([System.IO.File]::ReadAllText((Join-Path $mixedFixture 'commandeer.exe'))) 'recovery must restore the previous executable'
  Assert-Equal 'OLD-UNINSTALLER' ([System.IO.File]::ReadAllText((Join-Path $mixedFixture 'uninstall.exe'))) 'recovery must restore the previous uninstaller as a pair'
  Assert-True (-not (Test-Path -LiteralPath (Join-Path $mixedFixture 'commandeer-install-journal.ini'))) 'successful recovery must clear the pending journal'
  Assert-True (-not (Test-Path -LiteralPath (Join-Path $mixedFixture 'commandeer.exe.old'))) 'successful recovery must consume restored backups'

  $failureFixture = Join-Path $tempRoot 'fixture-rollback-failure'
  New-TransactionFixture -Root $failureFixture -Scenario 'after-first-activation'
  Assert-True (-not (Invoke-FixtureTransactionRecovery -Root $failureFixture -FailExeRestore)) 'failed fixture recovery must report failure'
  Assert-True (Test-Path -LiteralPath (Join-Path $failureFixture 'commandeer.exe.old')) 'failed recovery must preserve the executable backup'
  Assert-True (Test-Path -LiteralPath (Join-Path $failureFixture 'uninstall.exe.old')) 'failed recovery must preserve the uninstaller backup'
  Assert-True (Test-Path -LiteralPath (Join-Path $failureFixture 'commandeer-install-journal.ini')) 'failed recovery must preserve the pending journal'

  $freshFixture = Join-Path $tempRoot 'fixture-fresh-activation'
  New-TransactionFixture -Root $freshFixture -Scenario 'fresh-activation'
  Assert-True (Invoke-FixtureTransactionRecovery -Root $freshFixture) 'fresh interrupted fixture recovery must succeed'
  Assert-True (-not (Test-Path -LiteralPath (Join-Path $freshFixture 'commandeer.exe'))) 'fresh recovery must remove the partial executable'
  Assert-True (-not (Test-Path -LiteralPath (Join-Path $freshFixture 'uninstall.exe'))) 'fresh recovery must remove the partial uninstaller'

  $committedFixture = Join-Path $tempRoot 'fixture-committed-cleanup'
  New-TransactionFixture -Root $committedFixture -Scenario 'committed-cleanup'
  Assert-True (Invoke-FixtureTransactionRecovery -Root $committedFixture) 'committed fixture cleanup must succeed'
  Assert-Equal 'NEW-EXE' ([System.IO.File]::ReadAllText((Join-Path $committedFixture 'commandeer.exe'))) 'committed cleanup must keep the new executable'
  Assert-Equal 'NEW-UNINSTALLER' ([System.IO.File]::ReadAllText((Join-Path $committedFixture 'uninstall.exe'))) 'committed cleanup must keep the new uninstaller'
  Assert-True (-not (Test-Path -LiteralPath (Join-Path $committedFixture 'commandeer.exe.old'))) 'committed cleanup must remove old backups only after commit'
  Assert-True (-not (Test-Path -LiteralPath (Join-Path $committedFixture 'commandeer-install-committed.ini'))) 'committed cleanup must clear the commit marker'

  # End-to-end -ValidateOnly runs using synthetic placeholder paths only.
  $hostExe = (Get-Process -Id $PID).Path
  $fixtureDir = Join-Path $tempRoot 'fixture $root with spaces'
  $fixtureOut = Join-Path $tempRoot 'fixture output'
  New-Item -ItemType Directory -Path $fixtureDir -Force | Out-Null
  $fixtureExe = Join-Path $fixtureDir 'commandeer.exe'
  $fixtureHelper = Join-Path $fixtureDir 'preflight helper.exe'
  $fixtureIcon = Join-Path $fixtureDir 'icon.ico'
  New-SyntheticPe -Path $fixtureExe -VersionText '3.2.1'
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

  $wrongVersionExe = Join-Path $fixtureDir 'wrong-version.exe'
  New-SyntheticPe -Path $wrongVersionExe -VersionText '0.1.0'
  $versionMismatchArgs = @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', $buildPath, '-ExePath', $wrongVersionExe, '-IconPath', $fixtureIcon, '-OutputDirectory', $fixtureOut, '-Version', '3.2.1', '-ValidateOnly')
  try {
    $ErrorActionPreference = 'Continue'
    $outputVersionMismatch = (& $hostExe @versionMismatchArgs 2>&1 | Out-String)
    $versionMismatchExit = $LASTEXITCODE
  }
  finally {
    $ErrorActionPreference = $previousErrorAction
  }
  Assert-True ($versionMismatchExit -ne 0) 'executable with mismatched embedded version must fail packaging validation'
  Assert-True ($outputVersionMismatch -match 'does not embed release version 3\.2\.1') 'version mismatch must produce a clear embedded-version error'

  $previewExe = Join-Path $fixtureDir 'preview-profile.exe'
  New-SyntheticPe -Path $previewExe -VersionText '3.2.1' -StorageProfile 'preview'
  $rejectedBuilds = @(
    @{ Exe = $previewExe; ValidateOnly = $true; Pattern = 'production-profile'; Name = 'executable using the preview profile' },
    @{ Exe = $fixtureExe; ValidateOnly = $false; Pattern = 'needs -PreflightHelperPath'; Name = 'package without a migration helper' }
  )
  foreach ($rejected in $rejectedBuilds) {
    $rejectedArgs = @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', $buildPath, '-ExePath', $rejected.Exe, '-IconPath', $fixtureIcon, '-OutputDirectory', $fixtureOut, '-Version', '3.2.1')
    if ($rejected.ValidateOnly) { $rejectedArgs += '-ValidateOnly' }
    try {
      $ErrorActionPreference = 'Continue'
      $outputRejected = (& $hostExe @rejectedArgs 2>&1 | Out-String)
      $rejectedExit = $LASTEXITCODE
    }
    finally {
      $ErrorActionPreference = $previousErrorAction
    }
    Assert-True ($rejectedExit -ne 0) ("{0} must be rejected" -f $rejected.Name)
    Assert-True ($outputRejected -match $rejected.Pattern) ("{0} must be rejected with a clear error" -f $rejected.Name)
  }

  $missingVersionArgs = @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', $buildPath, '-ExePath', $fixtureExe, '-IconPath', $fixtureIcon, '-OutputDirectory', $fixtureOut, '-ValidateOnly')
  try {
    [Environment]::SetEnvironmentVariable('RELEASE_VERSION', $null, 'Process')
    $ErrorActionPreference = 'Continue'
    $outputMissingVersion = (& $hostExe @missingVersionArgs 2>&1 | Out-String)
    $missingVersionExit = $LASTEXITCODE
  }
  finally {
    [Environment]::SetEnvironmentVariable('RELEASE_VERSION', $previousReleaseVersion, 'Process')
    $ErrorActionPreference = $previousErrorAction
  }
  Assert-True ($missingVersionExit -ne 0) 'packaging without an explicit release version must fail'
  Assert-True ($outputMissingVersion -match 'explicit release version') 'missing release version must produce a clear error'

  Write-Output ("OK: {0} static and synthetic-fixture checks passed. No NSIS compiler, installer, uninstaller, registry, or real profile was accessed." -f $script:checks)
}
finally {
  if (Test-Path -LiteralPath $tempRoot) {
    Remove-Item -LiteralPath $tempRoot -Recurse -Force -ErrorAction SilentlyContinue
  }
}

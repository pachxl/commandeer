#requires -Version 5.1
<#
.SYNOPSIS
Builds or statically validates the Commandeer native Windows NSIS package.

.DESCRIPTION
Accepts an already-built native x64 commandeer executable and an optional
injectable migration preflight helper executable. The script never runs an
installer or uninstaller, reads production registry/profile data, signs
artifacts, or publishes releases.

Use -ValidateOnly to run input, definition and configuration checks without
calling makensis. Without -ValidateOnly, makensis.exe must be supplied through
-MakensisPath, MAKENSIS, PATH, the Tauri CLI tool cache, or a standard NSIS
install directory.
#>
param(
  [string]$ExePath,
  [switch]$BuildNative,
  [string]$PreflightHelperPath,
  [string]$Version,
  [string]$OutputDirectory,
  [string]$MakensisPath,
  [string]$IconPath,
  [switch]$AllowMissingPreflight,
  [switch]$ValidateOnly,
  [switch]$KeepWorkDirectory
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

function Get-RepoRoot {
  return (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path
}

function ConvertTo-NsisString {
  param([AllowNull()][string]$Value)
  if ($null -eq $Value) {
    return ''
  }
  $result = $Value.Replace('$', '$$')
  $result = $result.Replace('"', '$\"')
  $result = $result.Replace([string][char]96, '$\`')
  $result = $result.Replace("`r`n", '$\r$\n')
  $result = $result.Replace("`r", '$\r$\n')
  $result = $result.Replace("`n", '$\n')
  $result = $result.Replace("`t", '$\t')
  return $result
}

function Test-PeX64 {
  param([Parameter(Mandatory = $true)][string]$Path)
  if (-not (Test-Path -LiteralPath $Path -PathType Leaf)) {
    return $false
  }
  $stream = $null
  $reader = $null
  try {
    $stream = [System.IO.File]::Open($Path, [System.IO.FileMode]::Open, [System.IO.FileAccess]::Read, [System.IO.FileShare]::Read)
    if ($stream.Length -lt 64) {
      return $false
    }
    $reader = New-Object System.IO.BinaryReader($stream)
    if ($reader.ReadUInt16() -ne 0x5A4D) {
      return $false
    }
    $stream.Position = 0x3C
    $peOffset = $reader.ReadUInt32()
    if (($peOffset -lt 0) -or ($peOffset + 6 -gt $stream.Length)) {
      return $false
    }
    $stream.Position = [int64]$peOffset
    if ($reader.ReadUInt32() -ne 0x00004550) {
      return $false
    }
    $machine = $reader.ReadUInt16()
    return ($machine -eq 0x8664)
  }
  catch {
    return $false
  }
  finally {
    if ($null -ne $reader) { $reader.Dispose() }
    elseif ($null -ne $stream) { $stream.Dispose() }
  }
}

function Get-StringSha256 {
  param([Parameter(Mandatory = $true)][string]$Path)
  return (Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash.ToLowerInvariant()
}

function Resolve-PackageVersion {
  param(
    [AllowNull()][string]$ExplicitVersion,
    [Parameter(Mandatory = $true)][string]$RepoRoot,
    [switch]$RequireExplicit
  )
  $raw = $ExplicitVersion
  if ([string]::IsNullOrWhiteSpace($raw)) {
    $raw = [Environment]::GetEnvironmentVariable('RELEASE_VERSION')
  }
  if ([string]::IsNullOrWhiteSpace($raw)) {
    $tag = ''
    try {
      $tag = (& git -C $RepoRoot describe --tags --exact-match --match '[0-9]*' 2>$null | Out-String).Trim()
      if ($LASTEXITCODE -ne 0) {
        $tag = ''
      }
    }
    catch {
      $tag = ''
    }
    $raw = $tag
  }
  if ([string]::IsNullOrWhiteSpace($raw)) {
    if ($RequireExplicit) {
      throw 'A production package requires an explicit release version: pass -Version, set RELEASE_VERSION, or check out an exact numeric Git tag. The package.json fallback is not accepted for packaging.'
    }
    $packagePath = Join-Path $RepoRoot 'package.json'
    $raw = (Get-Content -LiteralPath $packagePath -Raw | ConvertFrom-Json).version
  }
  $candidate = ([string]$raw).Trim()
  if ($candidate.StartsWith('v')) {
    $candidate = $candidate.Substring(1)
  }
  $pattern = '^(\d+)\.(\d+)\.(\d+)(?:-([0-9A-Za-z.-]+))?(?:\+([0-9A-Za-z.-]+))?$'
  if ($candidate -notmatch $pattern) {
    throw "Invalid Commandeer package version: '$candidate'"
  }
  return $candidate
}

function Test-ProductionProfileManifest {
  param([Parameter(Mandatory = $true)][string]$CargoManifestPath)
  if (-not (Test-Path -LiteralPath $CargoManifestPath -PathType Leaf)) {
    throw "Native Cargo manifest not found: $CargoManifestPath"
  }
  $manifest = [System.IO.File]::ReadAllText($CargoManifestPath)
  if (-not [regex]::IsMatch($manifest, '(?m)^\s*production-profile\s*=\s*\[\s*\]\s*$')) {
    throw "Native Cargo manifest must define the production-profile feature: $CargoManifestPath"
  }
  if ([regex]::IsMatch($manifest, '(?m)^\s*default\s*=\s*\[[^\]]*production-profile')) {
    throw "The production-profile feature must remain off by default: $CargoManifestPath"
  }
}

function Test-VersionInfoEntry {
  param(
    [Parameter(Mandatory = $true)][string]$Path,
    [Parameter(Mandatory = $true)][string]$Name,
    [Parameter(Mandatory = $true)][string]$Value
  )
  # Match a VERSIONINFO entry written by native/build.rs. Names need an even
  # length, so that the value follows the terminator without padding. A plain search for the version text could
  # match an unrelated dependency version inside the executable.
  $latin1 = [System.Text.Encoding]::GetEncoding(28591)
  $image = $latin1.GetString([System.IO.File]::ReadAllBytes($Path))
  $entry = $latin1.GetString([System.Text.Encoding]::Unicode.GetBytes("$Name`0$Value`0"))
  return ($image.IndexOf($entry, [System.StringComparison]::Ordinal) -ge 0)
}

function Get-VersionWithBuild {
  param([Parameter(Mandatory = $true)][string]$PackageVersion)
  $match = [regex]::Match($PackageVersion, '^(\d+)\.(\d+)\.(\d+)(?:-([0-9A-Za-z.-]+))?(?:\+([0-9A-Za-z.-]+))?$')
  if (-not $match.Success) {
    throw "Invalid Commandeer package version: '$PackageVersion'"
  }
  $fourth = [uint64]0
  $buildMetadata = $match.Groups[5].Value
  if (($buildMetadata.Length -gt 0) -and ($buildMetadata -match '^\d+$')) {
    $parsed = [uint64]0
    if ([uint64]::TryParse($buildMetadata, [ref]$parsed)) {
      $fourth = $parsed
    }
  }
  return ('{0}.{1}.{2}.{3}' -f $match.Groups[1].Value, $match.Groups[2].Value, $match.Groups[3].Value, $fourth)
}

function Find-Makensis {
  param(
    [AllowNull()][string]$RequestedPath,
    [Parameter(Mandatory = $true)][string]$RepoRoot
  )
  $candidates = New-Object System.Collections.Generic.List[string]
  if (-not [string]::IsNullOrWhiteSpace($RequestedPath)) {
    $candidates.Add($RequestedPath)
  }
  if (-not [string]::IsNullOrWhiteSpace($env:MAKENSIS)) {
    $candidates.Add($env:MAKENSIS)
  }
  $command = Get-Command makensis.exe -ErrorAction SilentlyContinue
  if ($null -ne $command) {
    $candidates.Add($command.Source)
  }
  $localAppData = [Environment]::GetEnvironmentVariable('LOCALAPPDATA')
  if (-not [string]::IsNullOrWhiteSpace($localAppData)) {
    $candidates.Add((Join-Path $localAppData 'tauri\NSIS\makensis.exe'))
    $candidates.Add((Join-Path $localAppData 'tauri\NSIS\Bin\makensis.exe'))
  }
  $programFilesX86 = [Environment]::GetEnvironmentVariable('ProgramFiles(x86)')
  if (-not [string]::IsNullOrWhiteSpace($programFilesX86)) {
    $candidates.Add((Join-Path $programFilesX86 'NSIS\makensis.exe'))
  }
  $programFiles = [Environment]::GetEnvironmentVariable('ProgramFiles')
  if (-not [string]::IsNullOrWhiteSpace($programFiles)) {
    $candidates.Add((Join-Path $programFiles 'NSIS\makensis.exe'))
  }
  foreach ($candidate in $candidates) {
    if (-not [string]::IsNullOrWhiteSpace($candidate)) {
      if (Test-Path -LiteralPath $candidate -PathType Leaf) {
        return (Resolve-Path -LiteralPath $candidate).Path
      }
    }
  }
  return $null
}

function New-BuildConfigContent {
  param(
    [Parameter(Mandatory = $true)][string]$PackageVersion,
    [Parameter(Mandatory = $true)][string]$VersionWithBuild,
    [Parameter(Mandatory = $true)][string]$MainBinaryPath,
    [Parameter(Mandatory = $true)][string]$IconFile,
    [AllowNull()][string]$PreflightHelper,
    [Parameter(Mandatory = $true)][int64]$EstimatedSizeKb,
    [string]$OutputFile = 'installer-output.exe'
  )
  $helperValue = ''
  if (-not [string]::IsNullOrWhiteSpace($PreflightHelper)) {
    $helperValue = ConvertTo-NsisString $PreflightHelper
  }
  $lines = @(
    '; Generated by native/packaging/build.ps1. Do not edit.'
    ('!define VERSION "' + (ConvertTo-NsisString $PackageVersion) + '"')
    ('!define VERSIONWITHBUILD "' + (ConvertTo-NsisString $VersionWithBuild) + '"')
    ('!define OUTFILE "' + (ConvertTo-NsisString $OutputFile) + '"')
    ('!define MAINBINARYSRCPATH "' + (ConvertTo-NsisString $MainBinaryPath) + '"')
    ('!define ICONFILE "' + (ConvertTo-NsisString $IconFile) + '"')
    ('!define PREFLIGHT_HELPER_PATH "' + $helperValue + '"')
    ('!define ESTIMATEDSIZE ' + [string]$EstimatedSizeKb)
  )
  return (($lines -join "`n") + "`n")
}

function Test-InstallerDefinition {
  param([Parameter(Mandatory = $true)][string]$PackagingRoot)
  $errors = New-Object System.Collections.Generic.List[string]
  $installerPath = Join-Path $PackagingRoot 'installer.nsi'
  $utilsPath = Join-Path $PackagingRoot 'includes\tauri-utils.nsh'
  if (-not (Test-Path -LiteralPath $installerPath -PathType Leaf)) {
    throw "Missing installer definition: $installerPath"
  }
  if (-not (Test-Path -LiteralPath $utilsPath -PathType Leaf)) {
    throw "Missing shortcut include: $utilsPath"
  }
  $script = [System.IO.File]::ReadAllText($installerPath)
  $utils = [System.IO.File]::ReadAllText($utilsPath)
  $all = $script + "`n" + $utils

  $requiredLiterals = @(
    '!define PRODUCTNAME "commandeer"',
    '!define MANUFACTURER "commandeer"',
    '!define BUNDLEID "dev.commandeer"',
    '!define PROTOCOL "commandeer"',
    '!define MAINBINARYNAME "commandeer"',
    '!define PACKAGING_ID "gpui-native-nsis-1"',
    'RequestExecutionLevel user',
    'InstallDir "$LOCALAPPDATA\${PRODUCTNAME}"',
    '!define UNINSTKEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\${PRODUCTNAME}"',
    '!define MANUKEY "Software\${MANUFACTURER}"',
    '!define MANUPRODUCTKEY "${MANUKEY}\${PRODUCTNAME}"',
    '!define FAILURE_EXIT_CODE 2',
    '!define TX_SECTION "commandeer-install"',
    '!define TX_JOURNAL "commandeer-install-journal.ini"',
    '!define TX_JOURNAL_TMP "commandeer-install-journal.tmp"',
    '!define TX_COMMIT "commandeer-install-committed.ini"',
    '!define TX_COMMIT_TMP "commandeer-install-committed.tmp"',
    'SetRegView 64',
    'SetShellVarContext current',
    'WriteRegStr HKCU "${MANUPRODUCTKEY}" "" $INSTDIR',
    'WriteRegStr HKCU "${UNINSTKEY}" "DisplayName" "${PRODUCTNAME}"',
    'WriteRegStr HKCU "${UNINSTKEY}" "DisplayIcon" "$\"$INSTDIR\${MAINBINARYNAME}.exe$\""',
    'WriteRegStr HKCU "${UNINSTKEY}" "DisplayVersion" "${VERSION}"',
    'WriteRegStr HKCU "${UNINSTKEY}" "Publisher" "${MANUFACTURER}"',
    'WriteRegStr HKCU "${UNINSTKEY}" "InstallLocation" "$\"$INSTDIR$\""',
    'WriteRegStr HKCU "${UNINSTKEY}" "UninstallString" "$\"$INSTDIR\uninstall.exe$\""',
    'WriteRegDWORD HKCU "${UNINSTKEY}" "NoModify" "1"',
    'WriteRegDWORD HKCU "${UNINSTKEY}" "NoRepair" "1"',
    'WriteRegStr HKCU "${UNINSTKEY}" "MainBinaryName" "${MAINBINARYNAME}.exe"',
    'WriteRegStr HKCU "${UNINSTKEY}" "CommandeerPackaging" "${PACKAGING_ID}"',
    'WriteRegStr HKCU "${UNINSTKEY}" "CommandeerPackagingVersion" "${VERSION}"',
    '${If} $R4 != $R3',
    'ReadRegStr $R0 HKCU "${MANUPRODUCTKEY}" "FailedUpdate"',
    'DeleteRegValue HKCU "${MANUPRODUCTKEY}" "FailedUpdate"',
    'WriteRegStr HKCU "Software\Classes\${PROTOCOL}" "URL Protocol" ""',
    'WriteRegStr HKCU "Software\Classes\${PROTOCOL}" "" "URL:${BUNDLEID} protocol"',
    'WriteRegStr HKCU "Software\Classes\${PROTOCOL}\DefaultIcon" "" "$\"$INSTDIR\${MAINBINARYNAME}.exe$\",0"',
    'WriteRegStr HKCU "Software\Classes\${PROTOCOL}\shell\open\command" "" "$\"$INSTDIR\${MAINBINARYNAME}.exe$\" $\"%1$\""',
    '!insertmacro SetLnkAppUserModelId "$SMPROGRAMS\${PRODUCTNAME}.lnk"',
    '!insertmacro SetLnkAppUserModelId "$DESKTOP\${PRODUCTNAME}.lnk"',
    '!macro SetLnkAppUserModelId shortcut',
    '!macro DeleteAppUserModelId',
    '!macro UnpinShortcut shortcut',
    '!macro IsShortcutTarget shortcut target',
    'Section "Preflight"',
    'Section "Install"',
    '${If} $IsLegacyInstall = 1',
    '!if "${PREFLIGHT_HELPER_PATH}" == ""',
    'ExecWait ''"$PLUGINSDIR\commandeer-preflight.exe" --preflight --install-dir "$INSTDIR" --legacy-version "$LegacyVersion" --data-dir "$APPDATA\${BUNDLEID}" --local-data-dir "$LOCALAPPDATA\${BUNDLEID}" --report "$PLUGINSDIR\commandeer-preflight-report.json"'' $0',
    '${If} ${Errors}',
    '${If} $0 != 0',
    'SetErrorLevel ${FAILURE_EXIT_CODE}',
    'install_failure:',
    'install_rollback:',
    'File /nonfatal "/oname=${MAINBINARYNAME}.exe.new" "${MAINBINARYSRCPATH}"',
    'WriteUninstaller "$INSTDIR\uninstall.exe.new"',
    'Rename "$INSTDIR\${MAINBINARYNAME}.exe" "$INSTDIR\${MAINBINARYNAME}.exe.old"',
    'Rename "$INSTDIR\uninstall.exe" "$INSTDIR\uninstall.exe.old"',
    'Rename "$INSTDIR\${MAINBINARYNAME}.exe.new" "$INSTDIR\${MAINBINARYNAME}.exe"',
    'Rename "$INSTDIR\uninstall.exe.new" "$INSTDIR\uninstall.exe"',
    'Rename "$INSTDIR\${MAINBINARYNAME}.exe.old" "$INSTDIR\${MAINBINARYNAME}.exe"',
    'Rename "$INSTDIR\uninstall.exe.old" "$INSTDIR\uninstall.exe"',
    'WriteINIStr "$INSTDIR\${TX_JOURNAL_TMP}" "${TX_SECTION}" "State" "prepared"',
    'WriteINIStr "$INSTDIR\${TX_JOURNAL_TMP}" "${TX_SECTION}" "OldExe" "$TxExeOriginallyPresent"',
    'WriteINIStr "$INSTDIR\${TX_JOURNAL_TMP}" "${TX_SECTION}" "OldUninstaller" "$TxUninstallerOriginallyPresent"',
    'WriteINIStr "$INSTDIR\${TX_JOURNAL_TMP}" "${TX_SECTION}" "PriorNative" "$TxPriorNativeMarker"',
    'Rename "$INSTDIR\${TX_JOURNAL_TMP}" "$INSTDIR\${TX_JOURNAL}"',
    'WriteINIStr "$INSTDIR\${TX_COMMIT_TMP}" "${TX_SECTION}" "State" "committed"',
    'Rename "$INSTDIR\${TX_COMMIT_TMP}" "$INSTDIR\${TX_COMMIT}"',
    'Call RecoverInstallerTransaction',
    'Call WriteInstallerJournal',
    'Call WriteInstallerCommit',
    'IfErrors registration_failed',
    'registration_failed:',
    'registration_verified:',
    'ReadRegStr $0 HKCU "${UNINSTKEY}" "CommandeerPackaging"',
    'StrCmp $0 "${PACKAGING_ID}" 0 registration_failed',
    'ReadRegStr $0 HKCU "${UNINSTKEY}" "UninstallString"',
    'StrCmp $0 "$\"$INSTDIR\uninstall.exe$\"" 0 registration_failed',
    'ReadRegStr $0 HKCU "Software\Classes\${PROTOCOL}\shell\open\command" ""',
    'ReadRegStr $0 HKCU "${UNINSTKEY}" "CommandeerPackaging"',
    'DeleteRegValue HKCU "${UNINSTKEY}" "CommandeerPackaging"',
    'ReadINIStr $7 "$INSTDIR\${TX_JOURNAL}" "${TX_SECTION}" "PriorNative"',
    'tx_recover_bad_journal:',
    'tx_recover_bad_commit:',
    'tx_recover_committed:',
    'tx_recover_failed:',
    '${GetOptions} $CMDLINE "/P"',
    '${GetOptions} $CMDLINE "/UPDATE"',
    '${GetOptions} $CMDLINE "/NS"',
    '${GetOptions} $CMDLINE "/R"',
    '${GetOptions} $CMDLINE "/ARGS"',
    'StrCpy $DeleteAppDataCheckboxState 0',
    'RMDir /r "$APPDATA\${BUNDLEID}"',
    'RMDir /r "$LOCALAPPDATA\${BUNDLEID}"',
    'DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "${PRODUCTNAME}"',
    'DeleteRegKey HKCU "${UNINSTKEY}"',
    'SetAutoClose true'
  )
  foreach ($literal in $requiredLiterals) {
    if (-not $all.Contains($literal)) {
      $errors.Add("Missing required installer literal: $literal")
    }
  }

  $preflightIndex = $script.IndexOf('Section "Preflight"')
  $installIndex = $script.IndexOf('Section "Install"')
  if (($preflightIndex -lt 0) -or ($installIndex -lt 0) -or ($preflightIndex -ge $installIndex)) {
    $errors.Add('The legacy preflight section must precede the install section.')
  }
  else {
    $stopIndex = $script.IndexOf('Call EnsureAppStopped')
    $stageIndex = $script.IndexOf('File /nonfatal "/oname=${MAINBINARYNAME}.exe.new"')
    $registryWriteIndex = $script.IndexOf('WriteRegStr HKCU')
    if (($stopIndex -lt 0) -or ($stageIndex -lt 0) -or ($registryWriteIndex -lt 0)) {
      $errors.Add('Could not locate process-stop, staging, or registry-write instructions.')
    }
    elseif (($preflightIndex -ge $stopIndex) -or ($preflightIndex -ge $stageIndex) -or ($preflightIndex -ge $registryWriteIndex)) {
      $errors.Add('The legacy preflight section must precede process stop, staging, and registry writes.')
    }
    $preflightBody = $script.Substring($preflightIndex, $installIndex - $preflightIndex)
    $helperStopIndex = $preflightBody.IndexOf('Call EnsureAppStopped')
    $helperRunIndex = $preflightBody.IndexOf('ExecWait ')
    if (($helperStopIndex -lt 0) -or ($helperRunIndex -lt 0) -or ($helperStopIndex -ge $helperRunIndex)) {
      $errors.Add('The old app must be stopped before the preflight helper runs; its WebView2 store is locked while it is open.')
    }
    if (-not [regex]::IsMatch($preflightBody, '(?s)preflight_abort:.*?Call ResumePreviousApp.*?Abort')) {
      $errors.Add('A failed preflight must start the previous app again if setup closed it.')
    }
  }

  $installSectionEnd = if ($installIndex -ge 0) { $script.IndexOf('Function .onInstSuccess', $installIndex) } else { -1 }
  if (($installIndex -lt 0) -or ($installSectionEnd -le $installIndex)) {
    $errors.Add('Could not isolate the Install section for transaction checks.')
  }
  else {
    $installBody = $script.Substring($installIndex, $installSectionEnd - $installIndex)
    $stopInInstall = $installBody.IndexOf('Call EnsureAppStopped')
    $recoverInInstall = $installBody.IndexOf('Call RecoverInstallerTransaction')
    $stageInInstall = $installBody.IndexOf('File /nonfatal "/oname=${MAINBINARYNAME}.exe.new"')
    $journalInInstall = $installBody.IndexOf('Call WriteInstallerJournal')
    $exeBackupInInstall = $installBody.IndexOf('Rename "$INSTDIR\${MAINBINARYNAME}.exe" "$INSTDIR\${MAINBINARYNAME}.exe.old"')
    $uninstallerBackupInInstall = $installBody.IndexOf('Rename "$INSTDIR\uninstall.exe" "$INSTDIR\uninstall.exe.old"')
    $exeActivateInInstall = $installBody.IndexOf('Rename "$INSTDIR\${MAINBINARYNAME}.exe.new" "$INSTDIR\${MAINBINARYNAME}.exe"')
    $uninstallerActivateInInstall = $installBody.IndexOf('Rename "$INSTDIR\uninstall.exe.new" "$INSTDIR\uninstall.exe"')
    $commitInInstall = $installBody.IndexOf('Call WriteInstallerCommit')
    if (($stopInInstall -lt 0) -or ($recoverInInstall -lt 0) -or ($stageInInstall -lt 0) -or
        ($journalInInstall -lt 0) -or ($exeBackupInInstall -lt 0) -or ($uninstallerBackupInInstall -lt 0) -or
        ($exeActivateInInstall -lt 0) -or ($uninstallerActivateInInstall -lt 0) -or ($commitInInstall -lt 0)) {
      $errors.Add('Could not locate all transaction instructions in the Install section.')
    }
    else {
      if ($recoverInInstall -le $stopInInstall) {
        $errors.Add('Transaction recovery must run after the process-stop check.')
      }
      if ($recoverInInstall -ge $stageInInstall) {
        $errors.Add('Transaction recovery must run before staging new payload files.')
      }
      if ($journalInInstall -le $stageInInstall) {
        $errors.Add('Transaction intent must be recorded after staging and before touching destinations.')
      }
      if (($journalInInstall -ge $exeBackupInInstall) -or ($journalInInstall -ge $uninstallerBackupInInstall) -or
          ($journalInInstall -ge $exeActivateInInstall) -or ($journalInInstall -ge $uninstallerActivateInInstall)) {
        $errors.Add('Transaction intent must be recorded before any destination rename.')
      }

      $lastRegWriteInInstall = [Math]::Max($installBody.LastIndexOf('WriteRegStr HKCU'), $installBody.LastIndexOf('WriteRegDWORD HKCU'))
      $lastRegReadInInstall = [Math]::Max($installBody.LastIndexOf('ReadRegStr'), $installBody.LastIndexOf('ReadRegDWORD'))
      if (($lastRegWriteInInstall -lt 0) -or ($lastRegReadInInstall -lt 0)) {
        $errors.Add('Could not locate registration writes and verification reads in the Install section.')
      }
      else {
        if ($commitInInstall -le $lastRegWriteInInstall) {
          $errors.Add('The installer commit marker must be written after all registration writes.')
        }
        if ($commitInInstall -le $lastRegReadInInstall) {
          $errors.Add('The installer commit marker must be written after registration verification reads.')
        }
      }

      $regWrites = [regex]::Matches($installBody, '(?m)^[ \t]*WriteReg(?:Str|DWORD) HKCU\b')
      $checkedRegWrites = [regex]::Matches($installBody, '(?m)^[ \t]*ClearErrors\r?\n[ \t]*WriteReg(?:Str|DWORD) HKCU [^\r\n]+\r?\n[ \t]*IfErrors registration_failed[ \t]*\r?$')
      if (($regWrites.Count -lt 16) -or ($checkedRegWrites.Count -ne $regWrites.Count)) {
        $errors.Add("Every registration write must be immediately checked with IfErrors registration_failed ($($checkedRegWrites.Count)/$($regWrites.Count) checked).")
      }

      $oldBackupDeletes = [regex]::Matches($installBody, '(?m)^[ \t]*Delete "\$INSTDIR\\\$\{MAINBINARYNAME\}\.exe\.old"[ \t]*\r?$')
      $oldUninstallerDeletes = [regex]::Matches($installBody, '(?m)^[ \t]*Delete "\$INSTDIR\\uninstall\.exe\.old"[ \t]*\r?$')
      if (($oldBackupDeletes.Count -ne 1) -or ($oldUninstallerDeletes.Count -ne 1)) {
        $errors.Add('The Install section must contain exactly one post-commit cleanup deletion for each .old backup.')
      }
      elseif (($oldBackupDeletes[0].Index -le $commitInInstall) -or ($oldUninstallerDeletes[0].Index -le $commitInInstall)) {
        $errors.Add('Old backups must not be deleted before the transaction is marked committed.')
      }
    }
  }

  $recoverFunctionStart = $script.IndexOf('Function RecoverInstallerTransaction')
  if ($recoverFunctionStart -lt 0) {
    $errors.Add('Missing RecoverInstallerTransaction function.')
  }
  else {
    $recoverFunctionEnd = $script.IndexOf('FunctionEnd', $recoverFunctionStart)
    if ($recoverFunctionEnd -le $recoverFunctionStart) {
      $errors.Add('Could not isolate RecoverInstallerTransaction.')
    }
    else {
      $recoverBody = $script.Substring($recoverFunctionStart, $recoverFunctionEnd - $recoverFunctionStart)
      $committedLabel = $recoverBody.IndexOf('tx_recover_committed:')
      if ($committedLabel -lt 0) {
        $errors.Add('RecoverInstallerTransaction is missing its committed-cleanup branch.')
      }
      else {
        $rollbackBody = $recoverBody.Substring(0, $committedLabel)
        if ([regex]::IsMatch($rollbackBody, 'Delete[^\r\n]*\.old')) {
          $errors.Add('Uncommitted recovery must never delete .old backups.')
        }
        $exeRestore = $rollbackBody.IndexOf('Rename "$INSTDIR\${MAINBINARYNAME}.exe.old" "$INSTDIR\${MAINBINARYNAME}.exe"')
        $uninstallerRestore = $rollbackBody.IndexOf('Rename "$INSTDIR\uninstall.exe.old" "$INSTDIR\uninstall.exe"')
        $markerDelete = $rollbackBody.IndexOf('DeleteRegValue HKCU "${UNINSTKEY}" "CommandeerPackaging"')
        $journalDelete = $rollbackBody.IndexOf('Delete "$INSTDIR\${TX_JOURNAL}"')
        if (($exeRestore -lt 0) -or ($uninstallerRestore -lt 0) -or ($markerDelete -lt 0) -or ($journalDelete -lt 0)) {
          $errors.Add('Uncommitted recovery must restore both .old backups, clear a provisional marker, and remove the pending journal.')
        }
        elseif (($markerDelete -le $uninstallerRestore) -or ($journalDelete -le $markerDelete)) {
          $errors.Add('Recovery must restore both files before clearing the provisional marker and pending journal.')
        }
      }
    }
  }

  $onInitStart = $script.IndexOf('Function .onInit')
  $onInitEnd = if ($onInitStart -ge 0) { $script.IndexOf('Section "Preflight"', $onInitStart) } else { -1 }
  if (($onInitStart -lt 0) -or ($onInitEnd -le $onInitStart)) {
    $errors.Add('Could not isolate .onInit for legacy-preflight journal checks.')
  }
  else {
    $onInitBody = $script.Substring($onInitStart, $onInitEnd - $onInitStart)
    $priorJournalIndex = $onInitBody.IndexOf('ReadINIStr $7 "$INSTDIR\${TX_JOURNAL}" "${TX_SECTION}" "PriorNative"')
    $markerCompareIndex = $onInitBody.IndexOf('${If} $R0 == "${PACKAGING_ID}"')
    if (($priorJournalIndex -lt 0) -or ($markerCompareIndex -lt 0) -or ($priorJournalIndex -ge $markerCompareIndex) -or (-not $onInitBody.Contains('StrCpy $R0 ""'))) {
      $errors.Add('A pending journal must suppress a provisional native marker before legacy classification.')
    }
  }

  $preflightCallIndex = $script.IndexOf('Section "Preflight"')
  $recoverCallIndex = $script.IndexOf('Call RecoverInstallerTransaction')
  if (($preflightCallIndex -lt 0) -or ($recoverCallIndex -lt 0) -or ($preflightCallIndex -ge $recoverCallIndex)) {
    $errors.Add('Transaction recovery must remain after the fail-closed legacy preflight section.')
  }

  $execWaitMatches = [regex]::Matches($script, 'ExecWait')
  if ($execWaitMatches.Count -ne 1) {
    $errors.Add("Expected exactly one ExecWait (the preflight helper); found $($execWaitMatches.Count).")
  }
  if ([regex]::IsMatch($script, '(?i)ExecWait[^\r\n]*uninstall')) {
    $errors.Add('Installer must never execute an old uninstaller.')
  }
  if ($script.Contains('nsis_tauri_utils') -or $script.Contains('WebView2') -or $script.Contains('WEBVIEW2')) {
    $errors.Add('Installer must not depend on Tauri NSIS plugins or WebView2.')
  }

  $regexRequirements = @(
    @{ Name = 'preflight failure aborts before install'; Pattern = '(?s)!if "\$\{PREFLIGHT_HELPER_PATH\}" == "".*?preflight_abort:.*?Call ReportFailure.*?SetErrorLevel \$\{FAILURE_EXIT_CODE\}.*?Abort' },
    @{ Name = 'legacy MSI is blocked'; Pattern = '(?s)\$\{If\} \$LegacyMsiInstall = 1.*?Goto init_abort' },
    @{ Name = 'existing installation location is fixed'; Pattern = '(?s)\$\{If\} \$ExistingInstall = 1\s*\$\{AndIf\} \$LegacyInstallDir != ""\s*\$\{AndIf\} \$INSTDIR != \$LegacyInstallDir.*?Goto init_abort' },
    @{ Name = 'directory page is skipped for fixed installs'; Pattern = '(?s)Function SkipDirectoryIfFixed\s+\$\{If\} \$PassiveMode = 1\s+\$\{OrIf\} \$ExistingInstall = 1\s+Abort\s+\$\{EndIf\}\s+FunctionEnd' },
    @{ Name = '/UPDATE preserves shortcuts and AUMID'; Pattern = '(?s)\$\{If\} \$UpdateMode <> 1\s+!insertmacro DeleteAppUserModelId.*?DeleteRegKey HKCU "\$\{UNINSTKEY\}"' },
    @{ Name = '/UPDATE preserves autostart'; Pattern = '(?s)\$\{If\} \$UpdateMode <> 1\s+DeleteRegValue HKCU "Software\\Microsoft\\Windows\\CurrentVersion\\Run" "\$\{PRODUCTNAME\}"\s+\$\{EndIf\}' },
    @{ Name = 'data deletion is opt-in and never on update'; Pattern = '(?s)\$\{If\} \$DeleteAppDataCheckboxState = 1\s*\$\{AndIf\} \$UpdateMode <> 1.*?RMDir /r "\$APPDATA\\\$\{BUNDLEID\}"\s*RMDir /r "\$LOCALAPPDATA\\\$\{BUNDLEID\}".*?\$\{EndIf\}' },
    @{ Name = 'silent/passive restart supports /R and /ARGS'; Pattern = '(?s)Function \.onInstSuccess.*?\$\{GetOptions\} \$CMDLINE "/R".*?\$\{GetOptions\} \$CMDLINE "/ARGS".*?Exec ''"\$INSTDIR\\\$\{MAINBINARYNAME\}\.exe" \$R1''' },
    @{ Name = 'uninstaller stops app before deleting files'; Pattern = '(?s)Section "Uninstall"\s+Call un\.EnsureAppStopped.*?Delete "\$INSTDIR\\\$\{MAINBINARYNAME\}\.exe"' }
  )
  foreach ($requirement in $regexRequirements) {
    if (-not [regex]::IsMatch($all, $requirement.Pattern)) {
      $errors.Add("Policy check failed: $($requirement.Name)")
    }
  }

  function Get-CodeLines {
    param([string]$Text)
    $result = New-Object System.Collections.Generic.List[string]
    foreach ($line in ($Text -split "`r?`n")) {
      $trimmed = $line.Trim()
      if (($trimmed.Length -gt 0) -and (-not $trimmed.StartsWith(';'))) {
        $result.Add($line)
      }
    }
    return $result
  }

  $codeScript = (Get-CodeLines $script) -join "`n"
  $codeAll = $codeScript + "`n" + ((Get-CodeLines $utils) -join "`n")

  $balanceChecks = @(
    @{ Name = 'preprocessor !if/!endif'; Open = '(?im)^\s*!if(?:def|ndef)?\b'; Close = '(?im)^\s*!endif\b'; Text = $codeAll },
    @{ Name = 'preprocessor !macro/!macroend'; Open = '(?im)^\s*!macro\s+'; Close = '(?im)^\s*!macroend\b'; Text = $codeAll },
    @{ Name = 'LogicLib If/EndIf'; Open = '\$\{If(?:Not)?\}'; Close = '\$\{EndIf\}'; Text = $codeAll },
    @{ Name = 'Function/FunctionEnd'; Open = '(?im)^\s*Function\s+\S'; Close = '(?im)^\s*FunctionEnd\s*$'; Text = $codeScript },
    @{ Name = 'Section/SectionEnd'; Open = '(?im)^\s*Section\s+"'; Close = '(?im)^\s*SectionEnd\s*$'; Text = $codeScript }
  )
  foreach ($check in $balanceChecks) {
    $openCount = [regex]::Matches($check.Text, $check.Open).Count
    $closeCount = [regex]::Matches($check.Text, $check.Close).Count
    if ($openCount -ne $closeCount) {
      $errors.Add("Unbalanced $($check.Name): $openCount open, $closeCount close.")
    }
  }

  if ($errors.Count -gt 0) {
    throw ("Installer definition validation failed:`n - " + ($errors -join "`n - "))
  }
}

function Write-Utf8NoBom {
  param(
    [Parameter(Mandatory = $true)][string]$Path,
    [Parameter(Mandatory = $true)][string]$Content
  )
  $encoding = New-Object System.Text.UTF8Encoding($false)
  [System.IO.File]::WriteAllText($Path, $Content, $encoding)
}

function Invoke-BuildMain {
  param(
    [string]$ExePath,
    [switch]$BuildNative,
    [string]$PreflightHelperPath,
    [string]$Version,
    [string]$OutputDirectory,
    [string]$MakensisPath,
    [string]$IconPath,
    [switch]$AllowMissingPreflight,
    [switch]$ValidateOnly,
    [switch]$KeepWorkDirectory
  )

  $repoRoot = Get-RepoRoot
  $packageVersion = Resolve-PackageVersion -ExplicitVersion $Version -RepoRoot $repoRoot -RequireExplicit
  $versionWithBuild = Get-VersionWithBuild -PackageVersion $packageVersion
  Test-ProductionProfileManifest -CargoManifestPath (Join-Path $repoRoot 'native\Cargo.toml')
  Test-InstallerDefinition -PackagingRoot $PSScriptRoot

  if ($BuildNative -and $ValidateOnly) {
    throw '-BuildNative cannot be combined with -ValidateOnly; validate a built executable with -ExePath or run a real build.'
  }
  if ($BuildNative -and (-not [string]::IsNullOrWhiteSpace($ExePath))) {
    throw 'Pass either -ExePath (prebuilt executable) or -BuildNative, not both.'
  }
  if ($BuildNative) {
    $nativeManifest = Join-Path $repoRoot 'native\Cargo.toml'
    $targetDirectory = [Environment]::GetEnvironmentVariable('CARGO_TARGET_DIR')
    if ([string]::IsNullOrWhiteSpace($targetDirectory)) {
      $targetDirectory = Join-Path $repoRoot 'native\target'
    }
    elseif (-not [System.IO.Path]::IsPathRooted($targetDirectory)) {
      $targetDirectory = Join-Path (Get-Location).Path $targetDirectory
    }
    $previousReleaseVersion = [Environment]::GetEnvironmentVariable('COMMANDEER_RELEASE_VERSION')
    $cargoExit = 1
    try {
      [Environment]::SetEnvironmentVariable('COMMANDEER_RELEASE_VERSION', $packageVersion, 'Process')
      & cargo build --manifest-path $nativeManifest --locked --release --features production-profile
      $cargoExit = $LASTEXITCODE
    }
    finally {
      [Environment]::SetEnvironmentVariable('COMMANDEER_RELEASE_VERSION', $previousReleaseVersion, 'Process')
    }
    if ($cargoExit -ne 0) {
      throw "cargo build with the production-profile feature failed with exit code $cargoExit. No installer was produced."
    }
    $builtExe = Join-Path $targetDirectory 'release\commandeer-gpui.exe'
    if (-not (Test-Path -LiteralPath $builtExe -PathType Leaf)) {
      throw "Native production build did not produce $builtExe"
    }
    $resolvedExe = (Resolve-Path -LiteralPath $builtExe).Path
  }
  else {
    if ([string]::IsNullOrWhiteSpace($ExePath)) {
      throw 'ExePath is required unless -BuildNative is used.'
    }
    if (-not (Test-Path -LiteralPath $ExePath -PathType Leaf)) {
      throw "Native executable not found: $ExePath"
    }
    $resolvedExe = (Resolve-Path -LiteralPath $ExePath).Path
  }
  if (-not (Test-PeX64 $resolvedExe)) {
    throw "Native executable is not an x64 Windows PE file: $resolvedExe"
  }
  if (-not (Test-VersionInfoEntry -Path $resolvedExe -Name 'ProductVersion' -Value $packageVersion)) {
    throw "Native executable does not embed release version $packageVersion. Build with COMMANDEER_RELEASE_VERSION=$packageVersion and --features production-profile."
  }

  if (-not (Test-VersionInfoEntry -Path $resolvedExe -Name 'StorageProfile' -Value 'production')) {
    throw 'Native executable was not built with --release --features production-profile; installed, it would open a temporary profile instead of the user''s data.'
  }

  $resolvedHelper = ''
  if ([string]::IsNullOrWhiteSpace($PreflightHelperPath) -and (-not $ValidateOnly) -and (-not $AllowMissingPreflight)) {
    throw 'A package needs -PreflightHelperPath: without the migration helper every upgrade from the Tauri app aborts. Pass -AllowMissingPreflight only for local test packages.'
  }
  if (-not [string]::IsNullOrWhiteSpace($PreflightHelperPath)) {
    if (-not (Test-Path -LiteralPath $PreflightHelperPath -PathType Leaf)) {
      throw "Preflight helper not found: $PreflightHelperPath"
    }
    $resolvedHelper = (Resolve-Path -LiteralPath $PreflightHelperPath).Path
    if (-not (Test-PeX64 $resolvedHelper)) {
      throw "Preflight helper is not an x64 Windows PE file: $resolvedHelper"
    }
  }

  $resolvedIcon = ''
  if ([string]::IsNullOrWhiteSpace($IconPath)) {
    $resolvedIcon = (Resolve-Path (Join-Path $repoRoot 'src-tauri\icons\icon.ico')).Path
  }
  else {
    if (-not (Test-Path -LiteralPath $IconPath -PathType Leaf)) {
      throw "Installer icon not found: $IconPath"
    }
    $resolvedIcon = (Resolve-Path -LiteralPath $IconPath).Path
  }

  if ([string]::IsNullOrWhiteSpace($OutputDirectory)) {
    $OutputDirectory = Join-Path $PSScriptRoot 'out'
  }
  $resolvedOutput = $OutputDirectory
  if (-not [System.IO.Path]::IsPathRooted($resolvedOutput)) {
    $resolvedOutput = Join-Path (Get-Location).Path $resolvedOutput
  }

  $tempRoot = [System.IO.Path]::GetTempPath()
  $workRoot = Join-Path $tempRoot ('commandeer-nsis-' + [Guid]::NewGuid().ToString('N'))
  $workDirectory = $workRoot
  if ($KeepWorkDirectory) {
    $workDirectory = Join-Path $resolvedOutput 'work'
    if (Test-Path -LiteralPath $workDirectory) {
      Remove-Item -LiteralPath $workDirectory -Recurse -Force
    }
  }
  New-Item -ItemType Directory -Path $workDirectory -Force | Out-Null
  New-Item -ItemType Directory -Path (Join-Path $workDirectory 'includes') -Force | Out-Null

  try {
    Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'installer.nsi') -Destination (Join-Path $workDirectory 'installer.nsi') -Force
    Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'includes\tauri-utils.nsh') -Destination (Join-Path $workDirectory 'includes\tauri-utils.nsh') -Force

    $exeInfo = Get-Item -LiteralPath $resolvedExe
    $estimatedSizeKb = [int64][Math]::Floor($exeInfo.Length / 1024)
    $config = New-BuildConfigContent -PackageVersion $packageVersion -VersionWithBuild $versionWithBuild -MainBinaryPath $resolvedExe -IconFile $resolvedIcon -PreflightHelper $resolvedHelper -EstimatedSizeKb $estimatedSizeKb
    Write-Utf8NoBom -Path (Join-Path $workDirectory 'build-config.nsh') -Content $config

    $exeSha = Get-StringSha256 $resolvedExe
    $helperSha = ''
    if ($resolvedHelper.Length -gt 0) {
      $helperSha = Get-StringSha256 $resolvedHelper
    }
    $scriptSha = Get-StringSha256 (Join-Path $PSScriptRoot 'installer.nsi')
    $utilsSha = Get-StringSha256 (Join-Path $PSScriptRoot 'includes\tauri-utils.nsh')
    $iconSha = Get-StringSha256 $resolvedIcon
    $installerFileName = 'commandeer-{0}-windows-x64-setup.exe' -f $packageVersion
    $outputInstaller = Join-Path $resolvedOutput $installerFileName
    $manifestFileName = 'commandeer-{0}-build-info.json' -f $packageVersion
    $outputManifest = Join-Path $resolvedOutput $manifestFileName

    $buildInfo = [ordered]@{
      schema = 1
      package = 'commandeer'
      packagingId = 'gpui-native-nsis-1'
      identity = [ordered]@{
        productName = 'commandeer'
        manufacturer = 'commandeer'
        bundleId = 'dev.commandeer'
        protocol = 'commandeer'
        installMode = 'currentUser'
        installDir = '%LOCALAPPDATA%\commandeer'
        uninstallKey = 'HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\commandeer'
        manufacturerKey = 'HKCU\Software\commandeer\commandeer'
      }
      version = $packageVersion
      versionWithBuild = $versionWithBuild
      inputs = [ordered]@{
        executable = [ordered]@{ name = $exeInfo.Name; bytes = $exeInfo.Length; sha256 = $exeSha }
        preflightHelperSupplied = ($resolvedHelper.Length -gt 0)
        preflightHelper = $(if ($resolvedHelper.Length -gt 0) { [ordered]@{ name = [System.IO.Path]::GetFileName($resolvedHelper); bytes = (Get-Item -LiteralPath $resolvedHelper).Length; sha256 = $helperSha } } else { $null })
        icon = [ordered]@{ name = [System.IO.Path]::GetFileName($resolvedIcon); bytes = (Get-Item -LiteralPath $resolvedIcon).Length; sha256 = $iconSha }
        installerNsiSha256 = $scriptSha
        tauriUtilsNshSha256 = $utilsSha
      }
      requestedVersion = $Version
      validateOnly = [bool]$ValidateOnly
      nativeBuild = [ordered]@{
        requiredFeatures = @('production-profile')
        releaseVersionEnv = 'COMMANDEER_RELEASE_VERSION'
        explicitReleaseVersionRequired = $true
        embeddedVersionVerified = $true
        builtByScript = [bool]$BuildNative
      }
    }

    if ($ValidateOnly) {
      Write-Output ("[validate] Package version: {0} (VIProductVersion {1})" -f $packageVersion, $versionWithBuild)
      Write-Output ("[validate] Native executable: {0} ({1} bytes, sha256 {2})" -f $exeInfo.Name, $exeInfo.Length, $exeSha)
      Write-Output ("[validate] Native executable embeds release version {0}." -f $packageVersion)
      if ($resolvedHelper.Length -gt 0) {
        Write-Output ("[validate] Preflight helper: {0} (sha256 {1})" -f [System.IO.Path]::GetFileName($resolvedHelper), $helperSha)
      }
      else {
        Write-Output '[validate] Preflight helper: not supplied (legacy installs will abort before mutation)'
      }
      Write-Output '[validate] Installer definition and generated build-config.nsh passed static validation.'
      Write-Output '[validate] No installer was compiled (ValidateOnly).'
      return
    }

    $makensis = Find-Makensis -RequestedPath $MakensisPath -RepoRoot $repoRoot
    if ($null -eq $makensis) {
      throw "makensis.exe was not found. Install NSIS or pass -MakensisPath. No installer was produced; use -ValidateOnly for static validation."
    }

    $nsisVersion = 'unknown'
    try {
      $versionOutput = (& $makensis '/VERSION' 2>$null | Out-String).Trim()
      if ($LASTEXITCODE -eq 0 -and $versionOutput.Length -gt 0) {
        $nsisVersion = $versionOutput
      }
    }
    catch {
      $nsisVersion = 'unknown'
    }

    $previousLocation = Get-Location
    try {
      Set-Location -LiteralPath $workDirectory
      & $makensis '-INPUTCHARSET' 'UTF8' '-OUTPUTCHARSET' 'UTF8' '-V3' (Join-Path $workDirectory 'installer.nsi')
      $compileExit = $LASTEXITCODE
    }
    finally {
      Set-Location -LiteralPath $previousLocation
    }
    if ($compileExit -ne 0) {
      throw "makensis failed with exit code $compileExit. No installer was published."
    }

    $builtInstaller = Join-Path $workDirectory 'installer-output.exe'
    if (-not (Test-Path -LiteralPath $builtInstaller -PathType Leaf)) {
      throw 'makensis reported success but installer-output.exe was not produced.'
    }
    if (-not (Test-Path -LiteralPath $resolvedOutput -PathType Container)) {
      New-Item -ItemType Directory -Path $resolvedOutput -Force | Out-Null
    }
    Copy-Item -LiteralPath $builtInstaller -Destination $outputInstaller -Force

    $installerInfo = Get-Item -LiteralPath $outputInstaller
    $installerSha = Get-StringSha256 $outputInstaller
    $fileVersion = [System.Diagnostics.FileVersionInfo]::GetVersionInfo($outputInstaller)
    if ($fileVersion.ProductName -ne 'commandeer') {
      throw "Compiled installer ProductName mismatch: '$($fileVersion.ProductName)'"
    }

    $buildInfo['compiler'] = [ordered]@{ makensis = $makensis; version = $nsisVersion }
    $buildInfo['outputs'] = [ordered]@{
      installer = [ordered]@{ name = $installerFileName; bytes = $installerInfo.Length; sha256 = $installerSha; productName = $fileVersion.ProductName; fileVersion = $fileVersion.FileVersion; productVersion = $fileVersion.ProductVersion }
    }
    Write-Utf8NoBom -Path $outputManifest -Content (($buildInfo | ConvertTo-Json -Depth 8) + "`n")

    Write-Output ("[build] Compiled {0} ({1} bytes, sha256 {2})" -f $installerFileName, $installerInfo.Length, $installerSha)
    Write-Output ("[build] Build metadata: {0}" -f $outputManifest)
    Write-Output '[build] Installer was not executed. Validate it only in a disposable Windows profile/VM.'
  }
  finally {
    if (-not $KeepWorkDirectory) {
      if (Test-Path -LiteralPath $workRoot) {
        Remove-Item -LiteralPath $workRoot -Recurse -Force -ErrorAction SilentlyContinue
      }
    }
    else {
      Write-Output ("[build] Kept staged work directory: {0}" -f $workDirectory)
    }
  }
}

if ($MyInvocation.InvocationName -ne '.') {
  Invoke-BuildMain -ExePath $ExePath -BuildNative:$BuildNative -PreflightHelperPath $PreflightHelperPath -Version $Version -OutputDirectory $OutputDirectory -MakensisPath $MakensisPath -IconPath $IconPath -AllowMissingPreflight:$AllowMissingPreflight -ValidateOnly:$ValidateOnly -KeepWorkDirectory:$KeepWorkDirectory
}

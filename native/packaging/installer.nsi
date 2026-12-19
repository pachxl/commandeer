; Commandeer native Windows installer (GPUI migration package).
;
; Identity matches the Tauri CLI 2.11.4 NSIS installer rendered from
; src-tauri/tauri.conf.json (productName "commandeer", identifier
; "dev.commandeer", manufacturer fallback "commandeer"):
;   * per-user install in %LOCALAPPDATA%\commandeer
;   * HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\commandeer
;   * HKCU\Software\commandeer\commandeer (install location)
;   * HKCU\Software\Classes\commandeer (commandeer:// protocol)
;   * Start menu / desktop commandeer.lnk with AUMID dev.commandeer
;   * HKCU\Software\Microsoft\Windows\CurrentVersion\Run\commandeer is owned
;     by the app and removed by a normal uninstall.
;
; This package is built by build.ps1. build-config.nsh is generated per build
; and supplies VERSION, VERSIONWITHBUILD, OUTFILE, MAINBINARYSRCPATH,
; ICONFILE, ESTIMATEDSIZE and PREFLIGHT_HELPER_PATH.

Unicode true
ManifestDPIAware true
ManifestDPIAwareness PerMonitorV2

SetCompressor /SOLID lzma
RequestExecutionLevel user

!include "build-config.nsh"
!include "MUI2.nsh"
!include "FileFunc.nsh"
!include "x64.nsh"
!include "LogicLib.nsh"
!include "StrFunc.nsh"
!include "WinMessages.nsh"
!include "Win\COM.nsh"
!include "Win\Propkey.nsh"
!include "includes\tauri-utils.nsh"

${StrCase}

!define PRODUCTNAME "commandeer"
!define MANUFACTURER "commandeer"
!define BUNDLEID "dev.commandeer"
!define PROTOCOL "commandeer"
!define MAINBINARYNAME "commandeer"
!define PACKAGING_ID "gpui-native-nsis-1"
!define UNINSTKEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\${PRODUCTNAME}"
!define MANUKEY "Software\${MANUFACTURER}"
!define MANUPRODUCTKEY "${MANUKEY}\${PRODUCTNAME}"
!define FAILURE_EXIT_CODE 2
!define TX_SECTION "commandeer-install"
!define TX_JOURNAL "commandeer-install-journal.ini"
!define TX_JOURNAL_TMP "commandeer-install-journal.tmp"
!define TX_COMMIT "commandeer-install-committed.ini"
!define TX_COMMIT_TMP "commandeer-install-committed.tmp"

InstallDir "$LOCALAPPDATA\${PRODUCTNAME}"
Name "${PRODUCTNAME}"
BrandingText "${PRODUCTNAME}"
OutFile "${OUTFILE}"

VIProductVersion "${VERSIONWITHBUILD}"
VIAddVersionKey "ProductName" "${PRODUCTNAME}"
VIAddVersionKey "FileDescription" "${PRODUCTNAME}"
VIAddVersionKey "FileVersion" "${VERSION}"
VIAddVersionKey "ProductVersion" "${VERSION}"
VIAddVersionKey "LegalCopyright" "${PRODUCTNAME}"

!define MUI_ICON "${ICONFILE}"
!define MUI_UNICON "${ICONFILE}"

Var PassiveMode
Var UpdateMode
Var NoShortcutMode
Var ExistingInstall
Var IsLegacyInstall
Var LegacyMsiInstall
Var LegacyVersion
Var LegacyInstallDir
Var OldMainBinaryName
Var DeleteAppDataCheckbox
Var DeleteAppDataCheckboxState
Var TxExeOriginallyPresent
Var TxUninstallerOriginallyPresent
Var TxPriorNativeMarker
Var InstallFailureMessage
Var AppWasRunning
Var ImportLeftover

; Installer pages.
!define MUI_PAGE_CUSTOMFUNCTION_PRE SkipIfPassive
!insertmacro MUI_PAGE_WELCOME

!define MUI_PAGE_CUSTOMFUNCTION_PRE SkipDirectoryIfFixed
!insertmacro MUI_PAGE_DIRECTORY

!insertmacro MUI_PAGE_INSTFILES

!define MUI_FINISHPAGE_NOAUTOCLOSE
!define MUI_FINISHPAGE_SHOWREADME
!define MUI_FINISHPAGE_SHOWREADME_TEXT "Create desktop shortcut"
!define MUI_FINISHPAGE_SHOWREADME_FUNCTION CreateOrUpdateDesktopShortcut
!define MUI_FINISHPAGE_RUN
!define MUI_FINISHPAGE_RUN_TEXT "Run ${PRODUCTNAME}"
!define MUI_FINISHPAGE_RUN_FUNCTION RunMainBinary
!define MUI_PAGE_CUSTOMFUNCTION_PRE SkipIfPassive
!insertmacro MUI_PAGE_FINISH

; Uninstaller pages. The data-deletion checkbox is unchecked by default and
; the confirm page is skipped in passive mode, so data is retained unless the
; user explicitly opts in.
!define /ifndef WS_EX_LAYOUTRTL 0x00400000
!define MUI_PAGE_CUSTOMFUNCTION_SHOW un.ConfirmShow
Function un.ConfirmShow
  FindWindow $1 "#32770" "" $HWNDPARENT
  System::Call "user32::GetDpiForWindow(p r1) i .r2"
  ${If} $(^RTL) = 1
    StrCpy $3 "${__NSD_CheckBox_EXSTYLE} | ${WS_EX_LAYOUTRTL}"
    IntOp $4 50 * $2
  ${Else}
    StrCpy $3 "${__NSD_CheckBox_EXSTYLE}"
    IntOp $4 0 * $2
  ${EndIf}
  IntOp $5 100 * $2
  IntOp $6 400 * $2
  IntOp $7 25 * $2
  IntOp $4 $4 / 96
  IntOp $5 $5 / 96
  IntOp $6 $6 / 96
  IntOp $7 $7 / 96
  System::Call 'user32::CreateWindowEx(i r3, w "${__NSD_CheckBox_CLASS}", w "$(deleteAppData)", i ${__NSD_CheckBox_STYLE}, i r4, i r5, i r6, i r7, p r1, i0, i0, i0) i .s'
  Pop $DeleteAppDataCheckbox
  SendMessage $HWNDPARENT ${WM_GETFONT} 0 0 $1
  SendMessage $DeleteAppDataCheckbox ${WM_SETFONT} $1 1
FunctionEnd

!define MUI_PAGE_CUSTOMFUNCTION_LEAVE un.ConfirmLeave
Function un.ConfirmLeave
  SendMessage $DeleteAppDataCheckbox ${BM_GETCHECK} 0 0 $DeleteAppDataCheckboxState
FunctionEnd

!define MUI_PAGE_CUSTOMFUNCTION_PRE un.SkipIfPassive
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES

!insertmacro MUI_LANGUAGE "English"
LangString deleteAppData ${LANG_ENGLISH} "Delete the application data"

Function ReportFailure
  ${If} ${Silent}
    System::Call 'kernel32::AttachConsole(i -1)i.r0'
    ${If} $0 <> 0
      System::Call 'kernel32::GetStdHandle(i -11)i.r0'
      System::Call 'kernel32::SetConsoleTextAttribute(i r0, i 0x0004)'
      FileWrite $0 "$R9$\r$\n"
    ${EndIf}
  ${ElseIf} $PassiveMode = 1
  ${AndIf} $UpdateMode <> 1
    System::Call 'kernel32::AttachConsole(i -1)i.r0'
    ${If} $0 <> 0
      System::Call 'kernel32::GetStdHandle(i -11)i.r0'
      System::Call 'kernel32::SetConsoleTextAttribute(i r0, i 0x0004)'
      FileWrite $0 "$R9$\r$\n"
    ${EndIf}
  ${Else}
    MessageBox MB_ICONSTOP|MB_OK "$R9"
  ${EndIf}
FunctionEnd

Function un.ReportFailure
  ${If} ${Silent}
    System::Call 'kernel32::AttachConsole(i -1)i.r0'
    ${If} $0 <> 0
      System::Call 'kernel32::GetStdHandle(i -11)i.r0'
      System::Call 'kernel32::SetConsoleTextAttribute(i r0, i 0x0004)'
      FileWrite $0 "$R9$\r$\n"
    ${EndIf}
  ${ElseIf} $PassiveMode = 1
  ${AndIf} $UpdateMode <> 1
    System::Call 'kernel32::AttachConsole(i -1)i.r0'
    ${If} $0 <> 0
      System::Call 'kernel32::GetStdHandle(i -11)i.r0'
      System::Call 'kernel32::SetConsoleTextAttribute(i r0, i 0x0004)'
      FileWrite $0 "$R9$\r$\n"
    ${EndIf}
  ${Else}
    MessageBox MB_ICONSTOP|MB_OK "$R9"
  ${EndIf}
FunctionEnd

Function SkipIfPassive
  ${If} $PassiveMode = 1
    Abort
  ${EndIf}
FunctionEnd

Function SkipDirectoryIfFixed
  ${If} $PassiveMode = 1
  ${OrIf} $ExistingInstall = 1
    Abort
  ${EndIf}
FunctionEnd

Function un.SkipIfPassive
  ${If} $PassiveMode = 1
    Abort
  ${EndIf}
FunctionEnd

; Detects a legacy WiX/MSI entry with the same product name and publisher.
; MSI replacement is intentionally not implemented in this migration branch.
Function DetectLegacyMsi
  StrCpy $LegacyMsiInstall 0
  StrCpy $0 0
  msi_hklm_loop:
    EnumRegKey $1 HKLM "SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall" $0
    StrCmp $1 "" msi_hkcu_start
    IntOp $0 $0 + 1
    ReadRegStr $2 HKLM "SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\$1" "DisplayName"
    ReadRegStr $3 HKLM "SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\$1" "Publisher"
    StrCmp "$2$3" "${PRODUCTNAME}${MANUFACTURER}" 0 msi_hklm_loop
    ReadRegStr $4 HKLM "SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\$1" "UninstallString"
    ${StrCase} $8 $4 "L"
    StrCpy $6 0
    StrLen $7 $8
    msi_hklm_scan:
      StrCmp $6 $7 msi_hklm_loop
      StrCpy $5 $8 7 $6
      StrCmp $5 "msiexec" msi_found
      IntOp $6 $6 + 1
      Goto msi_hklm_scan
  msi_hkcu_start:
    StrCpy $0 0
  msi_hkcu_loop:
    EnumRegKey $1 HKCU "SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall" $0
    StrCmp $1 "" msi_done
    IntOp $0 $0 + 1
    ReadRegStr $2 HKCU "SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\$1" "DisplayName"
    ReadRegStr $3 HKCU "SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\$1" "Publisher"
    StrCmp "$2$3" "${PRODUCTNAME}${MANUFACTURER}" 0 msi_hkcu_loop
    ReadRegStr $4 HKCU "SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\$1" "UninstallString"
    ${StrCase} $8 $4 "L"
    StrCpy $6 0
    StrLen $7 $8
    msi_hkcu_scan:
      StrCmp $6 $7 msi_hkcu_loop
      StrCpy $5 $8 7 $6
      StrCmp $5 "msiexec" msi_found
      IntOp $6 $6 + 1
      Goto msi_hkcu_scan
  msi_found:
    StrCpy $LegacyMsiInstall 1
  msi_done:
FunctionEnd

; Stops commandeer.exe for this user. Returns $R8=0 on success; otherwise
; $R8=1 and $R9 contains a message. Legacy upgrades call it before the preflight
; helper, because the running app locks the preference store it reads.
Function EnsureAppStopped
  StrCpy $R8 0
  StrCpy $R9 ""
  ReadEnvStr $7 USERDOMAIN
  ReadEnvStr $8 USERNAME
  nsExec::ExecToStack 'tasklist.exe /FI "IMAGENAME eq commandeer.exe" /FI "USERNAME eq $7\$8" /FO CSV /NH'
  Pop $0
  Pop $1
  StrCpy $6 ""
  ${If} $0 = 0
    StrCpy $6 $1
  ${EndIf}
  StrCpy $2 0
  StrLen $3 $6
  find_initial_loop:
    StrCmp $2 $3 app_not_running
    StrCpy $5 $6 16 $2
    StrCmp $5 '"commandeer.exe"' app_running
    IntOp $2 $2 + 1
    Goto find_initial_loop
  app_running:
    ${If} ${Silent}
      Goto kill_app
    ${EndIf}
    ${If} $PassiveMode = 1
      Goto kill_app
    ${EndIf}
    MessageBox MB_OKCANCEL|MB_ICONEXCLAMATION "Commandeer is running. Click OK to close it and continue, or Cancel to stop without changing the installation." IDOK kill_app IDCANCEL app_cancel
  kill_app:
    nsExec::ExecToStack 'taskkill.exe /FI "USERNAME eq $7\$8" /IM commandeer.exe /F'
    Pop $0
    Pop $1
    ${If} $0 = 0
      Goto verify_kill
    ${EndIf}
    ${If} $0 = 128
      Goto verify_kill
    ${EndIf}
    StrCpy $R8 1
    StrCpy $R9 "Could not close the running Commandeer process (taskkill exit code $0). No installation files were changed."
    Return
  verify_kill:
    Sleep 500
    nsExec::ExecToStack 'tasklist.exe /FI "IMAGENAME eq commandeer.exe" /FI "USERNAME eq $7\$8" /FO CSV /NH'
    Pop $0
    Pop $1
    StrCpy $6 ""
    ${If} $0 = 0
      StrCpy $6 $1
    ${EndIf}
    StrCpy $2 0
    StrLen $3 $6
    find_after_kill_loop:
      StrCmp $2 $3 app_stopped
      StrCpy $5 $6 16 $2
      StrCmp $5 '"commandeer.exe"' still_running
      IntOp $2 $2 + 1
      Goto find_after_kill_loop
  still_running:
    StrCpy $R8 1
    StrCpy $R9 "Commandeer is still running after the close request. Close it manually and retry; no installation files were changed."
    Return
  app_cancel:
    StrCpy $R8 1
    StrCpy $R9 "Setup was cancelled because Commandeer is still running. No installation files were changed."
    Return
  app_not_running:
    Return
  app_stopped:
    StrCpy $AppWasRunning 1
    Return
FunctionEnd

Function un.EnsureAppStopped
  StrCpy $R8 0
  StrCpy $R9 ""
  ReadEnvStr $7 USERDOMAIN
  ReadEnvStr $8 USERNAME
  nsExec::ExecToStack 'tasklist.exe /FI "IMAGENAME eq commandeer.exe" /FI "USERNAME eq $7\$8" /FO CSV /NH'
  Pop $0
  Pop $1
  StrCpy $6 ""
  ${If} $0 = 0
    StrCpy $6 $1
  ${EndIf}
  StrCpy $2 0
  StrLen $3 $6
  un_find_initial_loop:
    StrCmp $2 $3 un_app_not_running
    StrCpy $5 $6 16 $2
    StrCmp $5 '"commandeer.exe"' un_app_running
    IntOp $2 $2 + 1
    Goto un_find_initial_loop
  un_app_running:
    ${If} ${Silent}
      Goto un_kill_app
    ${EndIf}
    ${If} $PassiveMode = 1
      Goto un_kill_app
    ${EndIf}
    MessageBox MB_OKCANCEL|MB_ICONEXCLAMATION "Commandeer is running. Click OK to close it and continue uninstalling, or Cancel to stop without removing anything." IDOK un_kill_app IDCANCEL un_app_cancel
  un_kill_app:
    nsExec::ExecToStack 'taskkill.exe /FI "USERNAME eq $7\$8" /IM commandeer.exe /F'
    Pop $0
    Pop $1
    ${If} $0 = 0
      Goto un_verify_kill
    ${EndIf}
    ${If} $0 = 128
      Goto un_verify_kill
    ${EndIf}
    StrCpy $R8 1
    StrCpy $R9 "Could not close the running Commandeer process (taskkill exit code $0). Nothing was uninstalled."
    Return
  un_verify_kill:
    Sleep 500
    nsExec::ExecToStack 'tasklist.exe /FI "IMAGENAME eq commandeer.exe" /FI "USERNAME eq $7\$8" /FO CSV /NH'
    Pop $0
    Pop $1
    StrCpy $6 ""
    ${If} $0 = 0
      StrCpy $6 $1
    ${EndIf}
    StrCpy $2 0
    StrLen $3 $6
    un_find_after_kill_loop:
      StrCmp $2 $3 un_app_stopped
      StrCpy $5 $6 16 $2
      StrCmp $5 '"commandeer.exe"' un_still_running
      IntOp $2 $2 + 1
      Goto un_find_after_kill_loop
  un_still_running:
    StrCpy $R8 1
    StrCpy $R9 "Commandeer is still running after the close request. Close it manually and retry; nothing was uninstalled."
    Return
  un_app_cancel:
    StrCpy $R8 1
    StrCpy $R9 "Uninstall was cancelled because Commandeer is still running. Nothing was uninstalled."
    Return
  un_app_not_running:
    Return
  un_app_stopped:
    Return
FunctionEnd

; Writes and verifies the durable intent for this install transaction before
; either destination executable is renamed. The journal records whether the
; previous executable and uninstaller existed so a retry can restore the whole
; pair instead of leaving a mixed new/old pair.
Function WriteInstallerJournal
  StrCpy $R8 0
  StrCpy $R9 ""
  Delete "$INSTDIR\${TX_JOURNAL_TMP}"
  ClearErrors
  WriteINIStr "$INSTDIR\${TX_JOURNAL_TMP}" "${TX_SECTION}" "Format" "1"
  IfErrors tx_journal_write_failed
  ClearErrors
  WriteINIStr "$INSTDIR\${TX_JOURNAL_TMP}" "${TX_SECTION}" "PackagingId" "${PACKAGING_ID}"
  IfErrors tx_journal_write_failed
  ClearErrors
  WriteINIStr "$INSTDIR\${TX_JOURNAL_TMP}" "${TX_SECTION}" "State" "prepared"
  IfErrors tx_journal_write_failed
  ClearErrors
  WriteINIStr "$INSTDIR\${TX_JOURNAL_TMP}" "${TX_SECTION}" "OldExe" "$TxExeOriginallyPresent"
  IfErrors tx_journal_write_failed
  ClearErrors
  WriteINIStr "$INSTDIR\${TX_JOURNAL_TMP}" "${TX_SECTION}" "OldUninstaller" "$TxUninstallerOriginallyPresent"
  IfErrors tx_journal_write_failed
  ClearErrors
  WriteINIStr "$INSTDIR\${TX_JOURNAL_TMP}" "${TX_SECTION}" "PriorNative" "$TxPriorNativeMarker"
  IfErrors tx_journal_write_failed

  ReadINIStr $0 "$INSTDIR\${TX_JOURNAL_TMP}" "${TX_SECTION}" "Format"
  StrCmp $0 "1" 0 tx_journal_write_failed
  ReadINIStr $0 "$INSTDIR\${TX_JOURNAL_TMP}" "${TX_SECTION}" "PackagingId"
  StrCmp $0 "${PACKAGING_ID}" 0 tx_journal_write_failed
  ReadINIStr $0 "$INSTDIR\${TX_JOURNAL_TMP}" "${TX_SECTION}" "State"
  StrCmp $0 "prepared" 0 tx_journal_write_failed
  ReadINIStr $0 "$INSTDIR\${TX_JOURNAL_TMP}" "${TX_SECTION}" "OldExe"
  StrCmp $0 "$TxExeOriginallyPresent" 0 tx_journal_write_failed
  ReadINIStr $0 "$INSTDIR\${TX_JOURNAL_TMP}" "${TX_SECTION}" "OldUninstaller"
  StrCmp $0 "$TxUninstallerOriginallyPresent" 0 tx_journal_write_failed
  ReadINIStr $0 "$INSTDIR\${TX_JOURNAL_TMP}" "${TX_SECTION}" "PriorNative"
  StrCmp $0 "$TxPriorNativeMarker" 0 tx_journal_write_failed

  ClearErrors
  Rename "$INSTDIR\${TX_JOURNAL_TMP}" "$INSTDIR\${TX_JOURNAL}"
  IfErrors tx_journal_write_failed
  Return

  tx_journal_write_failed:
    StrCpy $R8 1
    StrCpy $R9 "Could not write the installer transaction journal at $INSTDIR. Existing Commandeer files were not changed."
    Delete "$INSTDIR\${TX_JOURNAL_TMP}"
FunctionEnd

; Marks a transaction committed only after every registration write has been
; checked. The separate commit marker makes the transition one-way and
; crash-safe without overwriting the pending journal in place.
Function WriteInstallerCommit
  StrCpy $R8 0
  StrCpy $R9 ""
  Delete "$INSTDIR\${TX_COMMIT_TMP}"
  ClearErrors
  WriteINIStr "$INSTDIR\${TX_COMMIT_TMP}" "${TX_SECTION}" "Format" "1"
  IfErrors tx_commit_write_failed
  ClearErrors
  WriteINIStr "$INSTDIR\${TX_COMMIT_TMP}" "${TX_SECTION}" "PackagingId" "${PACKAGING_ID}"
  IfErrors tx_commit_write_failed
  ClearErrors
  WriteINIStr "$INSTDIR\${TX_COMMIT_TMP}" "${TX_SECTION}" "State" "committed"
  IfErrors tx_commit_write_failed

  ReadINIStr $0 "$INSTDIR\${TX_COMMIT_TMP}" "${TX_SECTION}" "Format"
  StrCmp $0 "1" 0 tx_commit_write_failed
  ReadINIStr $0 "$INSTDIR\${TX_COMMIT_TMP}" "${TX_SECTION}" "PackagingId"
  StrCmp $0 "${PACKAGING_ID}" 0 tx_commit_write_failed
  ReadINIStr $0 "$INSTDIR\${TX_COMMIT_TMP}" "${TX_SECTION}" "State"
  StrCmp $0 "committed" 0 tx_commit_write_failed

  ClearErrors
  Rename "$INSTDIR\${TX_COMMIT_TMP}" "$INSTDIR\${TX_COMMIT}"
  IfErrors tx_commit_write_failed
  Return

  tx_commit_write_failed:
    StrCpy $R8 1
    StrCpy $R9 "Could not record the committed installer transaction at $INSTDIR. The previous files will be recovered if possible."
    Delete "$INSTDIR\${TX_COMMIT_TMP}"
FunctionEnd

; Recovers an interrupted transaction before staging a new attempt. A valid
; commit marker finishes committed cleanup. Otherwise a prepared journal
; restores both destination files from the recorded original pair, keeping the
; journal and every remaining .old backup intact if any step fails.
Function RecoverInstallerTransaction
  StrCpy $R8 0
  StrCpy $R9 ""
  StrCpy $5 ""

  ${If} ${FileExists} "$INSTDIR\${TX_COMMIT}"
    ReadINIStr $0 "$INSTDIR\${TX_COMMIT}" "${TX_SECTION}" "Format"
    StrCmp $0 "1" 0 tx_recover_bad_commit
    ReadINIStr $0 "$INSTDIR\${TX_COMMIT}" "${TX_SECTION}" "PackagingId"
    StrCmp $0 "${PACKAGING_ID}" 0 tx_recover_bad_commit
    ReadINIStr $0 "$INSTDIR\${TX_COMMIT}" "${TX_SECTION}" "State"
    StrCmp $0 "committed" 0 tx_recover_bad_commit
    ${If} ${FileExists} "$INSTDIR\${TX_JOURNAL}"
      ReadINIStr $0 "$INSTDIR\${TX_JOURNAL}" "${TX_SECTION}" "Format"
      StrCmp $0 "1" 0 tx_recover_bad_journal
      ReadINIStr $0 "$INSTDIR\${TX_JOURNAL}" "${TX_SECTION}" "PackagingId"
      StrCmp $0 "${PACKAGING_ID}" 0 tx_recover_bad_journal
      ReadINIStr $0 "$INSTDIR\${TX_JOURNAL}" "${TX_SECTION}" "State"
      StrCmp $0 "prepared" 0 tx_recover_bad_journal
      ReadINIStr $TxExeOriginallyPresent "$INSTDIR\${TX_JOURNAL}" "${TX_SECTION}" "OldExe"
      StrCmp $TxExeOriginallyPresent "0" tx_recover_commit_exe_ok
      StrCmp $TxExeOriginallyPresent "1" 0 tx_recover_bad_journal
      tx_recover_commit_exe_ok:
      ReadINIStr $TxUninstallerOriginallyPresent "$INSTDIR\${TX_JOURNAL}" "${TX_SECTION}" "OldUninstaller"
      StrCmp $TxUninstallerOriginallyPresent "0" tx_recover_commit_uninstaller_ok
      StrCmp $TxUninstallerOriginallyPresent "1" 0 tx_recover_bad_journal
      tx_recover_commit_uninstaller_ok:
      ReadINIStr $0 "$INSTDIR\${TX_JOURNAL}" "${TX_SECTION}" "PriorNative"
      StrCmp $0 "0" tx_recover_commit_prior_ok
      StrCmp $0 "1" 0 tx_recover_bad_journal
      tx_recover_commit_prior_ok:
    ${EndIf}
    Goto tx_recover_committed
  ${EndIf}

  ${IfNot} ${FileExists} "$INSTDIR\${TX_JOURNAL}"
    ${If} ${FileExists} "$INSTDIR\${MAINBINARYNAME}.exe.old"
    ${OrIf} ${FileExists} "$INSTDIR\uninstall.exe.old"
      StrCpy $R8 1
      StrCpy $R9 "Found previous Commandeer backup files without an installer transaction journal at $INSTDIR. The backup files and existing installation were left unchanged. Restore or remove the backup files manually before retrying."
      Return
    ${EndIf}
    Delete "$INSTDIR\${TX_JOURNAL_TMP}"
    Delete "$INSTDIR\${TX_COMMIT_TMP}"
    Return
  ${EndIf}

  ReadINIStr $0 "$INSTDIR\${TX_JOURNAL}" "${TX_SECTION}" "Format"
  StrCmp $0 "1" 0 tx_recover_bad_journal
  ReadINIStr $0 "$INSTDIR\${TX_JOURNAL}" "${TX_SECTION}" "PackagingId"
  StrCmp $0 "${PACKAGING_ID}" 0 tx_recover_bad_journal
  ReadINIStr $0 "$INSTDIR\${TX_JOURNAL}" "${TX_SECTION}" "State"
  StrCmp $0 "prepared" 0 tx_recover_bad_journal
  ReadINIStr $TxExeOriginallyPresent "$INSTDIR\${TX_JOURNAL}" "${TX_SECTION}" "OldExe"
  StrCmp $TxExeOriginallyPresent "0" tx_recover_exe_flag_ok
  StrCmp $TxExeOriginallyPresent "1" 0 tx_recover_bad_journal
  tx_recover_exe_flag_ok:
  ReadINIStr $TxUninstallerOriginallyPresent "$INSTDIR\${TX_JOURNAL}" "${TX_SECTION}" "OldUninstaller"
  StrCmp $TxUninstallerOriginallyPresent "0" tx_recover_uninstaller_flag_ok
  StrCmp $TxUninstallerOriginallyPresent "1" 0 tx_recover_bad_journal
  tx_recover_uninstaller_flag_ok:
  ReadINIStr $TxPriorNativeMarker "$INSTDIR\${TX_JOURNAL}" "${TX_SECTION}" "PriorNative"
  StrCmp $TxPriorNativeMarker "0" tx_recover_prior_flag_ok
  StrCmp $TxPriorNativeMarker "1" 0 tx_recover_bad_journal
  tx_recover_prior_flag_ok:

  ; Restore the executable to its recorded pre-transaction state.
  ${If} $TxExeOriginallyPresent = 1
    ${If} ${FileExists} "$INSTDIR\${MAINBINARYNAME}.exe.old"
      ${If} ${FileExists} "$INSTDIR\${MAINBINARYNAME}.exe"
        ClearErrors
        Delete "$INSTDIR\${MAINBINARYNAME}.exe"
        ${If} ${FileExists} "$INSTDIR\${MAINBINARYNAME}.exe"
          StrCpy $5 "could not remove an interrupted new Commandeer executable before restoring its backup"
          Goto tx_recover_failed
        ${EndIf}
      ${EndIf}
      ClearErrors
      Rename "$INSTDIR\${MAINBINARYNAME}.exe.old" "$INSTDIR\${MAINBINARYNAME}.exe"
      ${If} ${Errors}
        StrCpy $5 "could not restore the previous Commandeer executable from its .old backup"
        Goto tx_recover_failed
      ${EndIf}
      ${IfNot} ${FileExists} "$INSTDIR\${MAINBINARYNAME}.exe"
        StrCpy $5 "the previous Commandeer executable was missing after restoring its .old backup"
        Goto tx_recover_failed
      ${EndIf}
    ${Else}
      ${IfNot} ${FileExists} "$INSTDIR\${MAINBINARYNAME}.exe"
        StrCpy $5 "the previous Commandeer executable and its .old backup are missing"
        Goto tx_recover_failed
      ${EndIf}
    ${EndIf}
  ${Else}
    ${If} ${FileExists} "$INSTDIR\${MAINBINARYNAME}.exe.old"
      StrCpy $5 "found an unexpected Commandeer executable .old backup for a fresh install"
      Goto tx_recover_failed
    ${EndIf}
    ${If} ${FileExists} "$INSTDIR\${MAINBINARYNAME}.exe"
      ClearErrors
      Delete "$INSTDIR\${MAINBINARYNAME}.exe"
      ${If} ${FileExists} "$INSTDIR\${MAINBINARYNAME}.exe"
        StrCpy $5 "could not remove a partially installed Commandeer executable"
        Goto tx_recover_failed
      ${EndIf}
    ${EndIf}
  ${EndIf}

  ; Restore the uninstaller as part of the same pair.
  ${If} $TxUninstallerOriginallyPresent = 1
    ${If} ${FileExists} "$INSTDIR\uninstall.exe.old"
      ${If} ${FileExists} "$INSTDIR\uninstall.exe"
        ClearErrors
        Delete "$INSTDIR\uninstall.exe"
        ${If} ${FileExists} "$INSTDIR\uninstall.exe"
          StrCpy $5 "could not remove an interrupted new uninstaller before restoring its backup"
          Goto tx_recover_failed
        ${EndIf}
      ${EndIf}
      ClearErrors
      Rename "$INSTDIR\uninstall.exe.old" "$INSTDIR\uninstall.exe"
      ${If} ${Errors}
        StrCpy $5 "could not restore the previous uninstaller from its .old backup"
        Goto tx_recover_failed
      ${EndIf}
      ${IfNot} ${FileExists} "$INSTDIR\uninstall.exe"
        StrCpy $5 "the previous uninstaller was missing after restoring its .old backup"
        Goto tx_recover_failed
      ${EndIf}
    ${Else}
      ${IfNot} ${FileExists} "$INSTDIR\uninstall.exe"
        StrCpy $5 "the previous uninstaller and its .old backup are missing"
        Goto tx_recover_failed
      ${EndIf}
    ${EndIf}
  ${Else}
    ${If} ${FileExists} "$INSTDIR\uninstall.exe.old"
      StrCpy $5 "found an unexpected uninstaller .old backup for a fresh install"
      Goto tx_recover_failed
    ${EndIf}
    ${If} ${FileExists} "$INSTDIR\uninstall.exe"
      ClearErrors
      Delete "$INSTDIR\uninstall.exe"
      ${If} ${FileExists} "$INSTDIR\uninstall.exe"
        StrCpy $5 "could not remove a partially installed uninstaller"
        Goto tx_recover_failed
      ${EndIf}
    ${EndIf}
  ${EndIf}

  ; Both destinations now match their recorded pre-transaction state. If this
  ; was a legacy installation, remove the provisional native marker so a retry
  ; still passes the fail-closed legacy preflight gate.
  ${If} $TxPriorNativeMarker = 0
    DeleteRegValue HKCU "${UNINSTKEY}" "CommandeerPackaging"
    ReadRegStr $0 HKCU "${UNINSTKEY}" "CommandeerPackaging"
    ${If} $0 != ""
      StrCpy $R8 1
      StrCpy $R9 "The previous Commandeer files were restored, but the provisional packaging registration marker could not be removed. The transaction journal was preserved; retry setup."
      Return
    ${EndIf}
  ${EndIf}

  Delete "$INSTDIR\${MAINBINARYNAME}.exe.new"
  Delete "$INSTDIR\uninstall.exe.new"
  Delete "$INSTDIR\${TX_JOURNAL_TMP}"
  Delete "$INSTDIR\${TX_COMMIT_TMP}"
  ClearErrors
  Delete "$INSTDIR\${TX_JOURNAL}"
  ${If} ${FileExists} "$INSTDIR\${TX_JOURNAL}"
    StrCpy $R8 1
    StrCpy $R9 "The previous Commandeer files were restored, but the installer transaction journal could not be removed. No new files were installed; retry setup."
  ${EndIf}
  Return

  tx_recover_committed:
    Delete "$INSTDIR\${MAINBINARYNAME}.exe.old"
    ${If} ${FileExists} "$INSTDIR\${MAINBINARYNAME}.exe.old"
      StrCpy $R8 1
      StrCpy $R9 "A previously committed installer transaction still has a Commandeer executable backup that could not be removed. Existing files and transaction markers were left unchanged."
      Return
    ${EndIf}
    Delete "$INSTDIR\uninstall.exe.old"
    ${If} ${FileExists} "$INSTDIR\uninstall.exe.old"
      StrCpy $R8 1
      StrCpy $R9 "A previously committed installer transaction still has an uninstaller backup that could not be removed. Existing files and transaction markers were left unchanged."
      Return
    ${EndIf}
    Delete "$INSTDIR\${MAINBINARYNAME}.exe.new"
    Delete "$INSTDIR\uninstall.exe.new"
    ${If} ${FileExists} "$INSTDIR\${TX_JOURNAL}"
      ClearErrors
      Delete "$INSTDIR\${TX_JOURNAL}"
      ${If} ${FileExists} "$INSTDIR\${TX_JOURNAL}"
        StrCpy $R8 1
        StrCpy $R9 "A previously committed installer transaction journal could not be removed. The commit marker was preserved for safe cleanup on the next run."
        Return
      ${EndIf}
    ${EndIf}
    Delete "$INSTDIR\${TX_JOURNAL_TMP}"
    Delete "$INSTDIR\${TX_COMMIT_TMP}"
    ClearErrors
    Delete "$INSTDIR\${TX_COMMIT}"
    ${If} ${FileExists} "$INSTDIR\${TX_COMMIT}"
      StrCpy $R8 1
      StrCpy $R9 "A previously committed installer transaction marker could not be removed. No new installation files were changed; retry setup."
      Return
    ${EndIf}
    Return

  tx_recover_bad_commit:
    StrCpy $R8 1
    StrCpy $R9 "The installer transaction commit marker at $INSTDIR is incomplete or invalid. Existing files and backups were left untouched."
    Return

  tx_recover_bad_journal:
    StrCpy $R8 1
    StrCpy $R9 "The installer transaction journal at $INSTDIR is incomplete or invalid. Existing files and backups were left untouched."
    Return

  tx_recover_failed:
    StrCpy $R8 1
    StrCpy $R9 "Could not recover the interrupted Commandeer installation: $5. Existing files, .old backups, and the transaction journal were left in place for retry."
    Return
FunctionEnd

Function CreateOrUpdateStartMenuShortcut
  ; Retarget a shortcut created by an older binary name before deciding
  ; whether the current invocation should create shortcuts.
  StrCpy $0 0
  !insertmacro IsShortcutTarget "$SMPROGRAMS\${PRODUCTNAME}.lnk" "$INSTDIR\$OldMainBinaryName"
  Pop $1
  ${If} $1 = 1
    !insertmacro SetShortcutTarget "$SMPROGRAMS\${PRODUCTNAME}.lnk" "$INSTDIR\${MAINBINARYNAME}.exe"
    StrCpy $0 1
  ${EndIf}
  ${If} $0 = 1
    Return
  ${EndIf}

  ${If} $UpdateMode = 1
  ${OrIf} $NoShortcutMode = 1
    Return
  ${EndIf}

  CreateShortcut "$SMPROGRAMS\${PRODUCTNAME}.lnk" "$INSTDIR\${MAINBINARYNAME}.exe"
  !insertmacro SetLnkAppUserModelId "$SMPROGRAMS\${PRODUCTNAME}.lnk"
FunctionEnd

Function CreateOrUpdateDesktopShortcut
  !insertmacro IsShortcutTarget "$DESKTOP\${PRODUCTNAME}.lnk" "$INSTDIR\$OldMainBinaryName"
  Pop $0
  ${If} $0 = 1
    !insertmacro SetShortcutTarget "$DESKTOP\${PRODUCTNAME}.lnk" "$INSTDIR\${MAINBINARYNAME}.exe"
    Return
  ${EndIf}

  ${If} $UpdateMode = 1
  ${OrIf} $NoShortcutMode = 1
    Return
  ${EndIf}

  CreateShortcut "$DESKTOP\${PRODUCTNAME}.lnk" "$INSTDIR\${MAINBINARYNAME}.exe"
  !insertmacro SetLnkAppUserModelId "$DESKTOP\${PRODUCTNAME}.lnk"
FunctionEnd

Function RunMainBinary
  Exec '"$INSTDIR\${MAINBINARYNAME}.exe"'
FunctionEnd

Function .onInit
  SetShellVarContext current
  StrCpy $PassiveMode 0
  StrCpy $UpdateMode 0
  StrCpy $NoShortcutMode 0
  StrCpy $ExistingInstall 0
  StrCpy $IsLegacyInstall 0
  StrCpy $AppWasRunning 0
  StrCpy $ImportLeftover 0
  StrCpy $LegacyMsiInstall 0
  StrCpy $LegacyVersion "unknown"
  StrCpy $LegacyInstallDir ""

  ${IfNot} ${RunningX64}
    StrCpy $R9 "Commandeer requires 64-bit Windows."
    Call ReportFailure
    SetErrorLevel ${FAILURE_EXIT_CODE}
    Abort
  ${EndIf}
  SetRegView 64

  ClearErrors
  ${GetOptions} $CMDLINE "/P" $R0
  ${IfNot} ${Errors}
    StrCpy $PassiveMode 1
  ${EndIf}

  ClearErrors
  ${GetOptions} $CMDLINE "/NS" $R0
  ${IfNot} ${Errors}
    StrCpy $NoShortcutMode 1
  ${EndIf}

  ClearErrors
  ${GetOptions} $CMDLINE "/UPDATE" $R0
  ${IfNot} ${Errors}
    StrCpy $UpdateMode 1
  ${EndIf}

  ReadRegStr $LegacyInstallDir HKCU "${MANUPRODUCTKEY}" ""
  ${If} $INSTDIR == "$LOCALAPPDATA\${PRODUCTNAME}"
    ${If} $LegacyInstallDir != ""
      StrCpy $INSTDIR $LegacyInstallDir
    ${EndIf}
  ${EndIf}

  Call DetectLegacyMsi
  ${If} $LegacyMsiInstall = 1
    StrCpy $R9 "A legacy MSI installation of Commandeer was detected. This migration package does not replace MSI installations; no changes were made."
    Goto init_abort
  ${EndIf}

  ReadRegStr $R0 HKCU "${UNINSTKEY}" "CommandeerPackaging"
  ReadRegStr $R1 HKCU "${UNINSTKEY}" "UninstallString"
  ReadRegStr $R2 HKCU "${UNINSTKEY}" "DisplayName"
  ReadRegStr $R3 HKCU "${UNINSTKEY}" "DisplayVersion"
  ${If} $R3 != ""
    StrCpy $LegacyVersion $R3
  ${EndIf}

  ; A Tauri setup run over a native one updates DisplayVersion but leaves the
  ; native marker behind, so the marker only counts for its own version.
  ReadRegStr $R4 HKCU "${UNINSTKEY}" "CommandeerPackagingVersion"
  ${If} $R4 != $R3
    StrCpy $R0 ""
  ${EndIf}

  ; A provisional marker written by an uncommitted transaction must not bypass
  ; legacy preflight on a retry. The pending journal records whether this was
  ; already a native install before the interrupted transition.
  ${If} ${FileExists} "$INSTDIR\${TX_JOURNAL}"
    ${IfNot} ${FileExists} "$INSTDIR\${TX_COMMIT}"
      ReadINIStr $4 "$INSTDIR\${TX_JOURNAL}" "${TX_SECTION}" "Format"
      ReadINIStr $5 "$INSTDIR\${TX_JOURNAL}" "${TX_SECTION}" "PackagingId"
      ReadINIStr $6 "$INSTDIR\${TX_JOURNAL}" "${TX_SECTION}" "State"
      ReadINIStr $7 "$INSTDIR\${TX_JOURNAL}" "${TX_SECTION}" "PriorNative"
      ${If} $4 == "1"
      ${AndIf} $5 == "${PACKAGING_ID}"
      ${AndIf} $6 == "prepared"
      ${AndIf} $7 == "0"
        StrCpy $R0 ""
      ${EndIf}
    ${EndIf}
  ${EndIf}

  ${If} $R0 == "${PACKAGING_ID}"
    StrCpy $ExistingInstall 1
  ${Else}
    ${If} $R1 != ""
    ${OrIf} $R2 != ""
    ${OrIf} ${FileExists} "$INSTDIR\${MAINBINARYNAME}.exe"
    ${OrIf} ${FileExists} "$INSTDIR\uninstall.exe"
    ${OrIf} ${FileExists} "$INSTDIR\${MAINBINARYNAME}.exe.old"
      StrCpy $ExistingInstall 1
      StrCpy $IsLegacyInstall 1
    ${EndIf}
  ${EndIf}

  ${If} $ExistingInstall = 1
  ${AndIf} $LegacyInstallDir != ""
  ${AndIf} $INSTDIR != $LegacyInstallDir
    StrCpy $R9 "An existing Commandeer installation is registered at $LegacyInstallDir. Setup will not relocate it; no changes were made."
    Goto init_abort
  ${EndIf}

  ; The old app may have been uninstalled with its data kept.
  ${If} $IsLegacyInstall <> 1
  ${AndIf} ${FileExists} "$LOCALAPPDATA\${BUNDLEID}\EBWebView\Default\Local Storage\leveldb\CURRENT"
  ${AndIfNot} ${FileExists} "$APPDATA\${BUNDLEID}\ui-state-v1.json"
    StrCpy $ImportLeftover 1
  ${EndIf}

  Goto init_done
  init_abort:
    Call ReportFailure
    SetErrorLevel ${FAILURE_EXIT_CODE}
    Abort
  init_done:
FunctionEnd

; Preflight section runs before the install section and before any file staging,
; registry write, or old-app teardown. Only the process stop precedes the helper.
Section "Preflight"
  ${If} $IsLegacyInstall = 1
  ${OrIf} $ImportLeftover = 1
    !if "${PREFLIGHT_HELPER_PATH}" == ""
      ${If} $IsLegacyInstall <> 1
        DetailPrint "Preferences from an earlier Commandeer version were not imported: this package has no migration helper."
        Goto preflight_done
      ${EndIf}
      StrCpy $R9 "A legacy Commandeer installation was found at $INSTDIR. This package was built without a migration preflight helper, so setup stopped before changing or uninstalling it."
      Goto preflight_abort
    !else
      InitPluginsDir
      ClearErrors
      File /nonfatal "/oname=$PLUGINSDIR\commandeer-preflight.exe" "${PREFLIGHT_HELPER_PATH}"
      ${If} ${Errors}
        StrCpy $R9 "Could not stage the migration preflight helper. The existing Commandeer installation was not changed."
        Goto preflight_abort
      ${EndIf}
      ${IfNot} ${FileExists} "$PLUGINSDIR\commandeer-preflight.exe"
        StrCpy $R9 "Could not stage the migration preflight helper. The existing Commandeer installation was not changed."
        Goto preflight_abort
      ${EndIf}

      ; The running old app holds exclusive locks on its preference store,
      ; so the helper can only read it once the old app has closed.
      Call EnsureAppStopped
      ${If} $R8 != 0
        Delete "$PLUGINSDIR\commandeer-preflight.exe"
        ; A cancelled/blocked process close is not an optional leftover import:
        ; abort directly without the "install without preferences" prompt.
        Goto preflight_fatal
      ${EndIf}

      DetailPrint "Running migration preflight for existing Commandeer $LegacyVersion at $INSTDIR..."
      ClearErrors
      ExecWait '"$PLUGINSDIR\commandeer-preflight.exe" --preflight --install-dir "$INSTDIR" --legacy-version "$LegacyVersion" --data-dir "$APPDATA\${BUNDLEID}" --local-data-dir "$LOCALAPPDATA\${BUNDLEID}" --report "$PLUGINSDIR\commandeer-preflight-report.json"' $0
      ${If} ${Errors}
        Delete "$PLUGINSDIR\commandeer-preflight.exe"
        StrCpy $R9 "The migration preflight helper could not be started. The existing Commandeer installation was not changed."
        Goto preflight_abort
      ${EndIf}
      Delete "$PLUGINSDIR\commandeer-preflight.exe"
      ${If} $0 != 0
        ; $PLUGINSDIR is removed when setup exits; keep the diagnostic report
        ; in $TEMP and point the failure message at it.
        Delete "$TEMP\commandeer-preflight-report.json"
        CopyFiles /SILENT "$PLUGINSDIR\commandeer-preflight-report.json" "$TEMP"
        ${If} ${FileExists} "$TEMP\commandeer-preflight-report.json"
          StrCpy $R9 "Migration preflight failed with exit code $0. The existing Commandeer installation was not changed. Diagnostic report: $TEMP\commandeer-preflight-report.json"
        ${Else}
          StrCpy $R9 "Migration preflight failed with exit code $0. The existing Commandeer installation was not changed."
        ${EndIf}
        Goto preflight_abort
      ${EndIf}
      DetailPrint "Migration preflight succeeded."
    !endif
  ${EndIf}
  Goto preflight_done
  preflight_abort:
    ; No installation depends on leftover data, so it must not block setup.
    ${If} $ImportLeftover = 1
      DetailPrint "$R9"
      ${If} $PassiveMode = 1
        Goto preflight_done
      ${EndIf}
      MessageBox MB_YESNO|MB_ICONEXCLAMATION "$R9$\r$\n$\r$\nInstall Commandeer without the preferences of the earlier version?" /SD IDYES IDYES preflight_done
    ${EndIf}
  preflight_fatal:
    Call ReportFailure
    Call ResumePreviousApp
    SetErrorLevel ${FAILURE_EXIT_CODE}
    Abort
  preflight_done:
SectionEnd

Section "Install"
  ReadRegStr $OldMainBinaryName HKCU "${UNINSTKEY}" "MainBinaryName"

  ; Legacy upgrades already stopped the old app for the preflight; this covers
  ; native updates and an app that was started again in the meantime.
  Call EnsureAppStopped
  ${If} $R8 != 0
    Call ReportFailure
    SetErrorLevel ${FAILURE_EXIT_CODE}
    Abort
  ${EndIf}

  StrCpy $InstallFailureMessage ""
  StrCpy $TxExeOriginallyPresent 0
  StrCpy $TxUninstallerOriginallyPresent 0

  ; Finish cleanup from a committed transaction, or restore the previous
  ; executable/uninstaller pair from an uncommitted one before staging again.
  Call RecoverInstallerTransaction
  ${If} $R8 != 0
    Call ReportFailure
    SetErrorLevel ${FAILURE_EXIT_CODE}
    Abort
  ${EndIf}

  CreateDirectory "$INSTDIR"
  SetOutPath "$INSTDIR"

  ; Stage both payload files before recording transaction intent or touching
  ; the existing executable or uninstaller.
  ClearErrors
  File /nonfatal "/oname=${MAINBINARYNAME}.exe.new" "${MAINBINARYSRCPATH}"
  ${If} ${Errors}
    StrCpy $InstallFailureMessage "Could not stage the new Commandeer executable. Existing files were not changed."
    Goto install_failure
  ${EndIf}
  ${IfNot} ${FileExists} "$INSTDIR\${MAINBINARYNAME}.exe.new"
    StrCpy $InstallFailureMessage "Could not stage the new Commandeer executable. Existing files were not changed."
    Goto install_failure
  ${EndIf}

  ClearErrors
  WriteUninstaller "$INSTDIR\uninstall.exe.new"
  ${If} ${Errors}
    StrCpy $InstallFailureMessage "Could not stage the new uninstaller. Existing files were not changed."
    Goto install_failure
  ${EndIf}
  ${IfNot} ${FileExists} "$INSTDIR\uninstall.exe.new"
    StrCpy $InstallFailureMessage "Could not stage the new uninstaller. Existing files were not changed."
    Goto install_failure
  ${EndIf}

  ; Record the original pair and prior marker state in a durable journal
  ; before touching destinations.
  StrCpy $TxExeOriginallyPresent 0
  ${If} ${FileExists} "$INSTDIR\${MAINBINARYNAME}.exe"
    StrCpy $TxExeOriginallyPresent 1
  ${EndIf}
  StrCpy $TxUninstallerOriginallyPresent 0
  ${If} ${FileExists} "$INSTDIR\uninstall.exe"
    StrCpy $TxUninstallerOriginallyPresent 1
  ${EndIf}
  StrCpy $TxPriorNativeMarker 0
  ReadRegStr $0 HKCU "${UNINSTKEY}" "CommandeerPackaging"
  ${If} $0 == "${PACKAGING_ID}"
    StrCpy $TxPriorNativeMarker 1
  ${EndIf}

  Call WriteInstallerJournal
  ${If} $R8 != 0
    StrCpy $InstallFailureMessage $R9
    Goto install_failure
  ${EndIf}

  ; Move the previous files aside so a failed activation can restore the pair.
  ${If} $TxExeOriginallyPresent = 1
    ClearErrors
    Rename "$INSTDIR\${MAINBINARYNAME}.exe" "$INSTDIR\${MAINBINARYNAME}.exe.old"
    ${If} ${Errors}
      StrCpy $InstallFailureMessage "Could not back up the previous Commandeer executable. Existing files are being restored."
      Goto install_rollback
    ${EndIf}
  ${EndIf}

  ${If} $TxUninstallerOriginallyPresent = 1
    ClearErrors
    Rename "$INSTDIR\uninstall.exe" "$INSTDIR\uninstall.exe.old"
    ${If} ${Errors}
      StrCpy $InstallFailureMessage "Could not back up the previous uninstaller. Previous files are being restored."
      Goto install_rollback
    ${EndIf}
  ${EndIf}

  ClearErrors
  Rename "$INSTDIR\${MAINBINARYNAME}.exe.new" "$INSTDIR\${MAINBINARYNAME}.exe"
  ${If} ${Errors}
    StrCpy $InstallFailureMessage "Could not activate the new Commandeer executable. Previous files are being restored."
    Goto install_rollback
  ${EndIf}

  ClearErrors
  Rename "$INSTDIR\uninstall.exe.new" "$INSTDIR\uninstall.exe"
  ${If} ${Errors}
    StrCpy $InstallFailureMessage "Could not activate the new uninstaller. Previous files are being restored."
    Goto install_rollback
  ${EndIf}

  ; From here the new files are in place. Registry/protocol/shortcut writes
  ; use the same identity and paths as the legacy Tauri install. Every
  ; registration write must succeed before the transaction is committed.
  ClearErrors
  WriteRegStr HKCU "${MANUPRODUCTKEY}" "" $INSTDIR
  IfErrors registration_failed

  ClearErrors
  WriteRegStr HKCU "${UNINSTKEY}" "DisplayName" "${PRODUCTNAME}"
  IfErrors registration_failed

  ClearErrors
  WriteRegStr HKCU "${UNINSTKEY}" "DisplayIcon" "$\"$INSTDIR\${MAINBINARYNAME}.exe$\""
  IfErrors registration_failed

  ClearErrors
  WriteRegStr HKCU "${UNINSTKEY}" "DisplayVersion" "${VERSION}"
  IfErrors registration_failed

  ClearErrors
  WriteRegStr HKCU "${UNINSTKEY}" "Publisher" "${MANUFACTURER}"
  IfErrors registration_failed

  ClearErrors
  WriteRegStr HKCU "${UNINSTKEY}" "InstallLocation" "$\"$INSTDIR$\""
  IfErrors registration_failed

  ClearErrors
  WriteRegStr HKCU "${UNINSTKEY}" "UninstallString" "$\"$INSTDIR\uninstall.exe$\""
  IfErrors registration_failed

  ClearErrors
  WriteRegDWORD HKCU "${UNINSTKEY}" "NoModify" "1"
  IfErrors registration_failed

  ClearErrors
  WriteRegDWORD HKCU "${UNINSTKEY}" "NoRepair" "1"
  IfErrors registration_failed

  ClearErrors
  WriteRegStr HKCU "${UNINSTKEY}" "MainBinaryName" "${MAINBINARYNAME}.exe"
  IfErrors registration_failed

  ClearErrors
  WriteRegStr HKCU "${UNINSTKEY}" "CommandeerPackagingVersion" "${VERSION}"
  IfErrors registration_failed

  ClearErrors
  WriteRegStr HKCU "${UNINSTKEY}" "CommandeerPackaging" "${PACKAGING_ID}"
  IfErrors registration_failed

  ${GetSize} "$INSTDIR" "/M=uninstall.exe /S=0K /G=0" $0 $1 $2
  IntOp $0 $0 + ${ESTIMATEDSIZE}
  IntFmt $0 "0x%08X" $0
  ClearErrors
  WriteRegDWORD HKCU "${UNINSTKEY}" "EstimatedSize" "$0"
  IfErrors registration_failed

  ClearErrors
  WriteRegStr HKCU "Software\Classes\${PROTOCOL}" "URL Protocol" ""
  IfErrors registration_failed

  ClearErrors
  WriteRegStr HKCU "Software\Classes\${PROTOCOL}" "" "URL:${BUNDLEID} protocol"
  IfErrors registration_failed

  ClearErrors
  WriteRegStr HKCU "Software\Classes\${PROTOCOL}\DefaultIcon" "" "$\"$INSTDIR\${MAINBINARYNAME}.exe$\",0"
  IfErrors registration_failed

  ClearErrors
  WriteRegStr HKCU "Software\Classes\${PROTOCOL}\shell\open\command" "" "$\"$INSTDIR\${MAINBINARYNAME}.exe$\" $\"%1$\""
  IfErrors registration_failed

  ; Read back the identity-bearing registration values before committing.
  ReadRegStr $0 HKCU "${MANUPRODUCTKEY}" ""
  StrCmp $0 "$INSTDIR" 0 registration_failed
  ReadRegStr $0 HKCU "${UNINSTKEY}" "DisplayName"
  StrCmp $0 "${PRODUCTNAME}" 0 registration_failed
  ReadRegStr $0 HKCU "${UNINSTKEY}" "DisplayIcon"
  StrCmp $0 "$\"$INSTDIR\${MAINBINARYNAME}.exe$\"" 0 registration_failed
  ReadRegStr $0 HKCU "${UNINSTKEY}" "DisplayVersion"
  StrCmp $0 "${VERSION}" 0 registration_failed
  ReadRegStr $0 HKCU "${UNINSTKEY}" "Publisher"
  StrCmp $0 "${MANUFACTURER}" 0 registration_failed
  ReadRegStr $0 HKCU "${UNINSTKEY}" "InstallLocation"
  StrCmp $0 "$\"$INSTDIR$\"" 0 registration_failed
  ReadRegStr $0 HKCU "${UNINSTKEY}" "UninstallString"
  StrCmp $0 "$\"$INSTDIR\uninstall.exe$\"" 0 registration_failed
  ReadRegDWORD $1 HKCU "${UNINSTKEY}" "NoModify"
  StrCmp $1 "1" 0 registration_failed
  ReadRegDWORD $1 HKCU "${UNINSTKEY}" "NoRepair"
  StrCmp $1 "1" 0 registration_failed
  ReadRegStr $0 HKCU "${UNINSTKEY}" "MainBinaryName"
  StrCmp $0 "${MAINBINARYNAME}.exe" 0 registration_failed
  ReadRegStr $0 HKCU "${UNINSTKEY}" "CommandeerPackaging"
  StrCmp $0 "${PACKAGING_ID}" 0 registration_failed
  ReadRegDWORD $1 HKCU "${UNINSTKEY}" "EstimatedSize"
  StrCmp $1 "" registration_failed
  ReadRegStr $0 HKCU "Software\Classes\${PROTOCOL}" ""
  StrCmp $0 "URL:${BUNDLEID} protocol" 0 registration_failed
  ReadRegStr $0 HKCU "Software\Classes\${PROTOCOL}\DefaultIcon" ""
  StrCmp $0 "$\"$INSTDIR\${MAINBINARYNAME}.exe$\",0" 0 registration_failed
  ReadRegStr $0 HKCU "Software\Classes\${PROTOCOL}\shell\open\command" ""
  StrCmp $0 "$\"$INSTDIR\${MAINBINARYNAME}.exe$\" $\"%1$\"" 0 registration_failed

  Goto registration_verified

  registration_failed:
    StrCpy $InstallFailureMessage "Could not write or verify Commandeer registration data. Previous files are being restored."
    Goto install_rollback

  registration_verified:
  Call CreateOrUpdateStartMenuShortcut
  ${If} $UpdateMode <> 1
  ${AndIf} $NoShortcutMode <> 1
    ${IfNot} ${FileExists} "$SMPROGRAMS\${PRODUCTNAME}.lnk"
      StrCpy $InstallFailureMessage "Could not create or verify the Start menu shortcut. Previous files are being restored."
      Goto install_rollback
    ${EndIf}
  ${EndIf}
  ${If} ${FileExists} "$SMPROGRAMS\${PRODUCTNAME}.lnk"
    !insertmacro IsShortcutTarget "$SMPROGRAMS\${PRODUCTNAME}.lnk" "$INSTDIR\${MAINBINARYNAME}.exe"
    Pop $0
    ${If} $0 != 1
      StrCpy $InstallFailureMessage "The Start menu shortcut does not target the installed Commandeer executable. Previous files are being restored."
      Goto install_rollback
    ${EndIf}
  ${EndIf}

  ${If} $PassiveMode = 1
  ${OrIf} ${Silent}
    Call CreateOrUpdateDesktopShortcut
    ${If} $UpdateMode <> 1
    ${AndIf} $NoShortcutMode <> 1
      ${IfNot} ${FileExists} "$DESKTOP\${PRODUCTNAME}.lnk"
        StrCpy $InstallFailureMessage "Could not create or verify the desktop shortcut. Previous files are being restored."
        Goto install_rollback
      ${EndIf}
    ${EndIf}
    ${If} ${FileExists} "$DESKTOP\${PRODUCTNAME}.lnk"
      !insertmacro IsShortcutTarget "$DESKTOP\${PRODUCTNAME}.lnk" "$INSTDIR\${MAINBINARYNAME}.exe"
      Pop $0
      ${If} $0 != 1
        StrCpy $InstallFailureMessage "The desktop shortcut does not target the installed Commandeer executable. Previous files are being restored."
        Goto install_rollback
      ${EndIf}
    ${EndIf}
  ${EndIf}

  Call WriteInstallerCommit
  ${If} $R8 != 0
    StrCpy $InstallFailureMessage $R9
    Goto install_rollback
  ${EndIf}

  ; The transaction is committed. Remove backups, then remove the pending
  ; journal before the commit marker so an interruption remains in committed
  ; cleanup state instead of being mistaken for an uncommitted swap.
  Delete "$INSTDIR\${MAINBINARYNAME}.exe.old"
  Delete "$INSTDIR\uninstall.exe.old"
  ${If} $OldMainBinaryName != ""
  ${AndIf} $OldMainBinaryName != "${MAINBINARYNAME}.exe"
    Delete "$INSTDIR\$OldMainBinaryName"
  ${EndIf}
  ${If} ${FileExists} "$INSTDIR\${MAINBINARYNAME}.exe.old"
  ${OrIf} ${FileExists} "$INSTDIR\uninstall.exe.old"
    DetailPrint "Committed installation, but a previous backup could not be removed. The transaction markers were kept so the next run can finish cleanup safely."
    Goto install_done
  ${EndIf}

  Delete "$INSTDIR\${TX_JOURNAL}"
  ${If} ${FileExists} "$INSTDIR\${TX_JOURNAL}"
    DetailPrint "Committed installation, but the pending transaction journal could not be removed. The commit marker was kept for safe cleanup on the next run."
    Goto install_done
  ${EndIf}
  Delete "$INSTDIR\${TX_COMMIT}"
  Delete "$INSTDIR\${TX_JOURNAL_TMP}"
  Delete "$INSTDIR\${TX_COMMIT_TMP}"

  Goto install_done

  install_failure:
    ; Reached before transaction intent exists or when intent creation failed.
    ; Never remove .old backups or registry state from here.
    Delete "$INSTDIR\${MAINBINARYNAME}.exe.new"
    Delete "$INSTDIR\uninstall.exe.new"
    StrCpy $R9 $InstallFailureMessage
    Call ReportFailure
    Call ResumePreviousApp
    SetErrorLevel ${FAILURE_EXIT_CODE}
    Abort

  install_rollback:
    ; Restore the whole pair from the persisted intent. Recovery keeps the
    ; journal and every remaining .old backup if any restore step fails.
    Call RecoverInstallerTransaction
    ${If} $R8 != 0
      StrCpy $R9 "Installation failed and rollback could not restore the previous files. $R9"
      Call ReportFailure
      SetErrorLevel ${FAILURE_EXIT_CODE}
      Abort
    ${EndIf}
    StrCpy $R9 $InstallFailureMessage
    Call ReportFailure
    Call ResumePreviousApp
    SetErrorLevel ${FAILURE_EXIT_CODE}
    Abort

  install_done:
  ${If} $PassiveMode = 1
    SetAutoClose true
  ${EndIf}
SectionEnd

Function .onInstSuccess
  DeleteRegValue HKCU "${MANUPRODUCTKEY}" "FailedUpdate"

  ; `/R` and `/ARGS` are only honoured for silent and passive installs,
  ; matching the Tauri NSIS template. The GUI finish page uses its own run
  ; checkbox instead.
  ${If} $PassiveMode = 1
  ${OrIf} ${Silent}
    ClearErrors
    ${GetOptions} $CMDLINE "/R" $R0
    ${IfNot} ${Errors}
      ClearErrors
      ${GetOptions} $CMDLINE "/ARGS" $R1
      ${If} ${Errors}
        StrCpy $R1 ""
      ${EndIf}
      Exec '"$INSTDIR\${MAINBINARYNAME}.exe" $R1'
    ${EndIf}
  ${EndIf}
FunctionEnd

; After a failed setup, starts the untouched or restored previous app again if
; setup closed it, or if an in-app update exited it and asked for a restart. The
; old app installs updates by itself, so the second failure of the same version
; leaves it closed instead of looping between updating and restarting.
Function ResumePreviousApp
  ${If} $UpdateMode = 1
    ReadRegStr $R0 HKCU "${MANUPRODUCTKEY}" "FailedUpdate"
    WriteRegStr HKCU "${MANUPRODUCTKEY}" "FailedUpdate" "${VERSION}"
    ${If} $R0 == "${VERSION}"
      MessageBox MB_OK|MB_ICONINFORMATION "This Commandeer update has failed before, so Commandeer was not started again. Your installed version still works: start it from the Start menu and turn off automatic updates in its settings to keep using it." /SD IDOK
      Return
    ${EndIf}
  ${EndIf}
  ${If} $AppWasRunning <> 1
    ${If} $PassiveMode <> 1
    ${AndIfNot} ${Silent}
      Return
    ${EndIf}
    ClearErrors
    ${GetOptions} $CMDLINE "/R" $R0
    ${If} ${Errors}
      Return
    ${EndIf}
  ${EndIf}
  ${If} ${FileExists} "$INSTDIR\${MAINBINARYNAME}.exe"
    Exec '"$INSTDIR\${MAINBINARYNAME}.exe"'
  ${EndIf}
FunctionEnd

Function un.onInit
  SetShellVarContext current
  StrCpy $PassiveMode 0
  StrCpy $UpdateMode 0
  StrCpy $DeleteAppDataCheckboxState 0
  ${If} ${RunningX64}
    SetRegView 64
  ${EndIf}

  ClearErrors
  ${GetOptions} $CMDLINE "/P" $R0
  ${IfNot} ${Errors}
    StrCpy $PassiveMode 1
  ${EndIf}

  ClearErrors
  ${GetOptions} $CMDLINE "/UPDATE" $R0
  ${IfNot} ${Errors}
    StrCpy $UpdateMode 1
  ${EndIf}
FunctionEnd

Section "Uninstall"
  Call un.EnsureAppStopped
  ${If} $R8 != 0
    Call un.ReportFailure
    SetErrorLevel ${FAILURE_EXIT_CODE}
    Abort
  ${EndIf}

  ReadRegStr $OldMainBinaryName HKCU "${UNINSTKEY}" "MainBinaryName"

  Delete "$INSTDIR\${MAINBINARYNAME}.exe"
  Delete "$INSTDIR\${MAINBINARYNAME}.exe.old"
  Delete "$INSTDIR\${MAINBINARYNAME}.exe.new"
  Delete "$INSTDIR\uninstall.exe.old"
  Delete "$INSTDIR\uninstall.exe.new"
  Delete "$INSTDIR\${TX_JOURNAL}"
  Delete "$INSTDIR\${TX_JOURNAL_TMP}"
  Delete "$INSTDIR\${TX_COMMIT}"
  Delete "$INSTDIR\${TX_COMMIT_TMP}"
  ${If} $OldMainBinaryName != ""
  ${AndIf} $OldMainBinaryName != "${MAINBINARYNAME}.exe"
    Delete "$INSTDIR\$OldMainBinaryName"
  ${EndIf}

  ; Remove the protocol only when it still targets this installation's exe.
  ReadRegStr $R7 HKCU "Software\Classes\${PROTOCOL}\shell\open\command" ""
  ${If} $R7 == "$\"$INSTDIR\${MAINBINARYNAME}.exe$\" $\"%1$\""
    DeleteRegKey HKCU "Software\Classes\${PROTOCOL}"
  ${EndIf}

  Delete "$INSTDIR\uninstall.exe"
  RMDir "$INSTDIR"

  ; Shortcuts, AUMID and autostart are preserved for /UPDATE.
  ${If} $UpdateMode <> 1
    !insertmacro DeleteAppUserModelId
    !insertmacro IsShortcutTarget "$SMPROGRAMS\${PRODUCTNAME}.lnk" "$INSTDIR\${MAINBINARYNAME}.exe"
    Pop $0
    ${If} $0 = 1
      !insertmacro UnpinShortcut "$SMPROGRAMS\${PRODUCTNAME}.lnk"
      Delete "$SMPROGRAMS\${PRODUCTNAME}.lnk"
    ${EndIf}
    !insertmacro IsShortcutTarget "$DESKTOP\${PRODUCTNAME}.lnk" "$INSTDIR\${MAINBINARYNAME}.exe"
    Pop $0
    ${If} $0 = 1
      !insertmacro UnpinShortcut "$DESKTOP\${PRODUCTNAME}.lnk"
      Delete "$DESKTOP\${PRODUCTNAME}.lnk"
    ${EndIf}
  ${EndIf}

  DeleteRegKey HKCU "${UNINSTKEY}"

  ${If} $UpdateMode <> 1
    DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "${PRODUCTNAME}"
  ${EndIf}

  ; Application data is retained on a normal uninstall unless the user
  ; explicitly checked the optional delete-data box. /UPDATE never deletes it.
  ${If} $DeleteAppDataCheckboxState = 1
  ${AndIf} $UpdateMode <> 1
    DeleteRegKey HKCU "${MANUPRODUCTKEY}"
    DeleteRegKey /ifempty HKCU "${MANUKEY}"
    SetShellVarContext current
    RMDir /r "$APPDATA\${BUNDLEID}"
    RMDir /r "$LOCALAPPDATA\${BUNDLEID}"
    DeleteRegValue HKCU "${MANUPRODUCTKEY}" "Installer Language"
    DeleteRegKey /ifempty HKCU "${MANUPRODUCTKEY}"
    DeleteRegKey /ifempty HKCU "${MANUKEY}"
  ${EndIf}

  ${If} $PassiveMode = 1
  ${OrIf} $UpdateMode = 1
    SetAutoClose true
  ${EndIf}
SectionEnd

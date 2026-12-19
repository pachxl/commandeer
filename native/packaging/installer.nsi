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
Var RollbackOldExe
Var RollbackOldUninstaller
Var NewExeInstalled
Var NewUninstallerInstalled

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
; $R8=1 and $R9 contains a message. Never called before legacy preflight.
Function EnsureAppStopped
  StrCpy $R8 0
  StrCpy $R9 ""
  nsExec::ExecToStack 'tasklist.exe /FI "IMAGENAME eq commandeer.exe" /FO CSV /NH'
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
    nsExec::ExecToStack 'taskkill.exe /IM commandeer.exe /F'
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
    nsExec::ExecToStack 'tasklist.exe /FI "IMAGENAME eq commandeer.exe" /FO CSV /NH'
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
    Return
FunctionEnd

Function un.EnsureAppStopped
  StrCpy $R8 0
  StrCpy $R9 ""
  nsExec::ExecToStack 'tasklist.exe /FI "IMAGENAME eq commandeer.exe" /FO CSV /NH'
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
    nsExec::ExecToStack 'taskkill.exe /IM commandeer.exe /F'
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
    nsExec::ExecToStack 'tasklist.exe /FI "IMAGENAME eq commandeer.exe" /FO CSV /NH'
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

  Goto init_done
  init_abort:
    Call ReportFailure
    SetErrorLevel ${FAILURE_EXIT_CODE}
    Abort
  init_done:
FunctionEnd

; Preflight section runs before the install section and before any process
; stop, file staging, registry write, or old-app teardown.
Section "Preflight"
  ${If} $IsLegacyInstall = 1
    !if "${PREFLIGHT_HELPER_PATH}" == ""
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

      DetailPrint "Running migration preflight for existing Commandeer $LegacyVersion at $INSTDIR..."
      ClearErrors
      ExecWait '"$PLUGINSDIR\commandeer-preflight.exe" --install-dir "$INSTDIR" --legacy-version "$LegacyVersion" --data-dir "$APPDATA\${BUNDLEID}" --local-data-dir "$LOCALAPPDATA\${BUNDLEID}" --report "$PLUGINSDIR\commandeer-preflight-report.json"' $0
      ${If} ${Errors}
        Delete "$PLUGINSDIR\commandeer-preflight.exe"
        StrCpy $R9 "The migration preflight helper could not be started. The existing Commandeer installation was not changed."
        Goto preflight_abort
      ${EndIf}
      Delete "$PLUGINSDIR\commandeer-preflight.exe"
      ${If} $0 != 0
        StrCpy $R9 "Migration preflight failed with exit code $0. The existing Commandeer installation was not changed."
        Goto preflight_abort
      ${EndIf}
      DetailPrint "Migration preflight succeeded."
    !endif
  ${EndIf}
  Goto preflight_done
  preflight_abort:
    Call ReportFailure
    SetErrorLevel ${FAILURE_EXIT_CODE}
    Abort
  preflight_done:
SectionEnd

Section "Install"
  ReadRegStr $OldMainBinaryName HKCU "${UNINSTKEY}" "MainBinaryName"

  ; Preflight has already completed. The old app is only stopped now, after
  ; all migration checks passed; stopping it does not alter the old files.
  Call EnsureAppStopped
  ${If} $R8 != 0
    Call ReportFailure
    SetErrorLevel ${FAILURE_EXIT_CODE}
    Abort
  ${EndIf}

  StrCpy $RollbackOldExe 0
  StrCpy $RollbackOldUninstaller 0
  StrCpy $NewExeInstalled 0
  StrCpy $NewUninstallerInstalled 0

  CreateDirectory "$INSTDIR"
  SetOutPath "$INSTDIR"

  ; Stage both payload files before touching the existing executable or
  ; uninstaller. A staging failure leaves the previous app completely intact.
  ClearErrors
  File /nonfatal "/oname=${MAINBINARYNAME}.exe.new" "${MAINBINARYSRCPATH}"
  ${If} ${Errors}
    StrCpy $R9 "Could not stage the new Commandeer executable. Existing files were not changed."
    Goto install_failure
  ${EndIf}
  ${IfNot} ${FileExists} "$INSTDIR\${MAINBINARYNAME}.exe.new"
    StrCpy $R9 "Could not stage the new Commandeer executable. Existing files were not changed."
    Goto install_failure
  ${EndIf}

  ClearErrors
  WriteUninstaller "$INSTDIR\uninstall.exe.new"
  ${If} ${Errors}
    StrCpy $R9 "Could not stage the new uninstaller. Existing files were not changed."
    Goto install_failure
  ${EndIf}
  ${IfNot} ${FileExists} "$INSTDIR\uninstall.exe.new"
    StrCpy $R9 "Could not stage the new uninstaller. Existing files were not changed."
    Goto install_failure
  ${EndIf}

  ; Recover an interrupted swap if only a .old backup remains, and clear any
  ; stale backup before creating fresh backups.
  ${IfNot} ${FileExists} "$INSTDIR\${MAINBINARYNAME}.exe"
  ${AndIf} ${FileExists} "$INSTDIR\${MAINBINARYNAME}.exe.old"
    ClearErrors
    Rename "$INSTDIR\${MAINBINARYNAME}.exe.old" "$INSTDIR\${MAINBINARYNAME}.exe"
    ${If} ${Errors}
      StrCpy $R9 "Could not recover the previous Commandeer executable before upgrading. Existing files were not changed."
      Goto install_failure
    ${EndIf}
  ${EndIf}
  ${IfNot} ${FileExists} "$INSTDIR\uninstall.exe"
  ${AndIf} ${FileExists} "$INSTDIR\uninstall.exe.old"
    ClearErrors
    Rename "$INSTDIR\uninstall.exe.old" "$INSTDIR\uninstall.exe"
    ${If} ${Errors}
      StrCpy $R9 "Could not recover the previous uninstaller before upgrading. Existing files were not changed."
      Goto install_failure
    ${EndIf}
  ${EndIf}

  Delete "$INSTDIR\${MAINBINARYNAME}.exe.old"
  Delete "$INSTDIR\uninstall.exe.old"
  ${If} ${FileExists} "$INSTDIR\${MAINBINARYNAME}.exe.old"
    StrCpy $R9 "Could not clear a stale backup of the previous Commandeer executable. Existing files were not changed."
    Goto install_failure
  ${EndIf}
  ${If} ${FileExists} "$INSTDIR\uninstall.exe.old"
    StrCpy $R9 "Could not clear a stale backup of the previous uninstaller. Existing files were not changed."
    Goto install_failure
  ${EndIf}

  ; Move the previous files aside so a failed activation can restore them.
  ${If} ${FileExists} "$INSTDIR\${MAINBINARYNAME}.exe"
    ClearErrors
    Rename "$INSTDIR\${MAINBINARYNAME}.exe" "$INSTDIR\${MAINBINARYNAME}.exe.old"
    ${If} ${Errors}
      StrCpy $R9 "Could not back up the previous Commandeer executable. Existing files were not changed."
      Goto install_failure
    ${EndIf}
    StrCpy $RollbackOldExe 1
  ${EndIf}

  ${If} ${FileExists} "$INSTDIR\uninstall.exe"
    ClearErrors
    Rename "$INSTDIR\uninstall.exe" "$INSTDIR\uninstall.exe.old"
    ${If} ${Errors}
      StrCpy $R9 "Could not back up the previous uninstaller. The previous Commandeer executable is being restored."
      Goto install_rollback
    ${EndIf}
    StrCpy $RollbackOldUninstaller 1
  ${EndIf}

  ClearErrors
  Rename "$INSTDIR\${MAINBINARYNAME}.exe.new" "$INSTDIR\${MAINBINARYNAME}.exe"
  ${If} ${Errors}
    StrCpy $R9 "Could not activate the new Commandeer executable. Previous files are being restored."
    Goto install_rollback
  ${EndIf}
  StrCpy $NewExeInstalled 1

  ClearErrors
  Rename "$INSTDIR\uninstall.exe.new" "$INSTDIR\uninstall.exe"
  ${If} ${Errors}
    StrCpy $R9 "Could not activate the new uninstaller. Previous files are being restored."
    Goto install_rollback
  ${EndIf}
  StrCpy $NewUninstallerInstalled 1

  ; From here the new files are in place. Registry/protocol/shortcut writes
  ; use the same identity and paths as the legacy Tauri install.
  WriteRegStr HKCU "${MANUPRODUCTKEY}" "" $INSTDIR

  WriteRegStr HKCU "${UNINSTKEY}" "DisplayName" "${PRODUCTNAME}"
  WriteRegStr HKCU "${UNINSTKEY}" "DisplayIcon" "$\"$INSTDIR\${MAINBINARYNAME}.exe$\""
  WriteRegStr HKCU "${UNINSTKEY}" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "${UNINSTKEY}" "Publisher" "${MANUFACTURER}"
  WriteRegStr HKCU "${UNINSTKEY}" "InstallLocation" "$\"$INSTDIR$\""
  WriteRegStr HKCU "${UNINSTKEY}" "UninstallString" "$\"$INSTDIR\uninstall.exe$\""
  WriteRegDWORD HKCU "${UNINSTKEY}" "NoModify" "1"
  WriteRegDWORD HKCU "${UNINSTKEY}" "NoRepair" "1"
  WriteRegStr HKCU "${UNINSTKEY}" "MainBinaryName" "${MAINBINARYNAME}.exe"
  WriteRegStr HKCU "${UNINSTKEY}" "CommandeerPackaging" "${PACKAGING_ID}"

  ${GetSize} "$INSTDIR" "/M=uninstall.exe /S=0K /G=0" $0 $1 $2
  IntOp $0 $0 + ${ESTIMATEDSIZE}
  IntFmt $0 "0x%08X" $0
  WriteRegDWORD HKCU "${UNINSTKEY}" "EstimatedSize" "$0"

  WriteRegStr HKCU "Software\Classes\${PROTOCOL}" "URL Protocol" ""
  WriteRegStr HKCU "Software\Classes\${PROTOCOL}" "" "URL:${BUNDLEID} protocol"
  WriteRegStr HKCU "Software\Classes\${PROTOCOL}\DefaultIcon" "" "$\"$INSTDIR\${MAINBINARYNAME}.exe$\",0"
  WriteRegStr HKCU "Software\Classes\${PROTOCOL}\shell\open\command" "" "$\"$INSTDIR\${MAINBINARYNAME}.exe$\" $\"%1$\""

  Call CreateOrUpdateStartMenuShortcut
  ${If} $PassiveMode = 1
  ${OrIf} ${Silent}
    Call CreateOrUpdateDesktopShortcut
  ${EndIf}

  ; Commit succeeded; remove backups and finish optional old-binary cleanup.
  Delete "$INSTDIR\${MAINBINARYNAME}.exe.old"
  Delete "$INSTDIR\uninstall.exe.old"
  ${If} $OldMainBinaryName != ""
  ${AndIf} $OldMainBinaryName != "${MAINBINARYNAME}.exe"
    Delete "$INSTDIR\$OldMainBinaryName"
  ${EndIf}

  StrCpy $RollbackOldExe 0
  StrCpy $RollbackOldUninstaller 0
  StrCpy $NewExeInstalled 0
  StrCpy $NewUninstallerInstalled 0

  Goto install_done

  install_failure:
    Delete "$INSTDIR\${MAINBINARYNAME}.exe.new"
    Delete "$INSTDIR\uninstall.exe.new"
    Call ReportFailure
    SetErrorLevel ${FAILURE_EXIT_CODE}
    Abort

  install_rollback:
    StrCpy $5 0
    ${If} $NewUninstallerInstalled = 1
      ClearErrors
      Delete "$INSTDIR\uninstall.exe"
      ${If} ${FileExists} "$INSTDIR\uninstall.exe"
        StrCpy $5 1
      ${EndIf}
    ${EndIf}
    ${If} $NewExeInstalled = 1
      ClearErrors
      Delete "$INSTDIR\${MAINBINARYNAME}.exe"
      ${If} ${FileExists} "$INSTDIR\${MAINBINARYNAME}.exe"
        StrCpy $5 1
      ${EndIf}
    ${EndIf}
    ${If} $RollbackOldUninstaller = 1
      ClearErrors
      Rename "$INSTDIR\uninstall.exe.old" "$INSTDIR\uninstall.exe"
      ${If} ${Errors}
        StrCpy $5 1
      ${EndIf}
    ${EndIf}
    ${If} $RollbackOldExe = 1
      ClearErrors
      Rename "$INSTDIR\${MAINBINARYNAME}.exe.old" "$INSTDIR\${MAINBINARYNAME}.exe"
      ${If} ${Errors}
        StrCpy $5 1
      ${EndIf}
    ${EndIf}
    Delete "$INSTDIR\${MAINBINARYNAME}.exe.new"
    Delete "$INSTDIR\uninstall.exe.new"
    StrCpy $RollbackOldExe 0
    StrCpy $RollbackOldUninstaller 0
    StrCpy $NewExeInstalled 0
    StrCpy $NewUninstallerInstalled 0
    ${If} $5 = 1
      StrCpy $R9 "Installation failed and rollback could not restore every previous file. Check $INSTDIR for .old backups before launching Commandeer."
    ${EndIf}
    Call ReportFailure
    SetErrorLevel ${FAILURE_EXIT_CODE}
    Abort

  install_done:
  ${If} $PassiveMode = 1
    SetAutoClose true
  ${EndIf}
SectionEnd

Function .onInstSuccess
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

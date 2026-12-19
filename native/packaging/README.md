# Native Windows packaging (GPUI migration branch)

This directory defines and compiles the native NSIS package for the GPUI
executable. A local unsigned build compiled with portable NSIS 3.13. Disposable
installation, upgrade and uninstall tests are still required. See
[Validation status and remaining work](#validation-status-and-remaining-work).

Scope of this directory:

- `installer.nsi` — NSIS package definition for an already-built native
  `commandeer.exe`.
- `includes/tauri-utils.nsh` — shortcut/AUMID helpers adapted from the pinned
  official Tauri NSIS template.
- `build.ps1` — reproducible local builder/static validator. It accepts the
  native executable and an optional injectable migration preflight helper.
- `validate.ps1` — offline static and synthetic-fixture checks. It never needs
  a compiler, real executable, registry, user profile or signing key.

Nothing here edits the Tauri application, root manifests, workflows, `main`, or
release automation. No commits, pushes, releases or production key material are
involved.

## Existing installer identity to preserve

The identity below is taken from the project files (`src-tauri/tauri.conf.json`,
`src-tauri/Cargo.toml`) and the official Tauri CLI `2.11.4` NSIS template at tag
[`tauri-cli-v2.11.4`](https://github.com/tauri-apps/tauri/tree/tauri-cli-v2.11.4/crates/tauri-bundler/src/bundle/windows/nsis)
(the version pinned by `bun.lock` / `@tauri-apps/cli@2.11.4`). In that template
`manufacturer` falls back to the second dot-separated segment of the bundle
identifier, so `dev.commandeer` becomes publisher/manufacturer `commandeer`.

| Item                             | Existing Tauri NSIS value preserved here                                                                                                                                                                                                                                      |
| -------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Product / display name           | `commandeer`                                                                                                                                                                                                                                                                  |
| Manufacturer / publisher         | `commandeer`                                                                                                                                                                                                                                                                  |
| Bundle / application identifier  | `dev.commandeer`                                                                                                                                                                                                                                                              |
| Install mode                     | current user (`RequestExecutionLevel user`, no elevation)                                                                                                                                                                                                                     |
| Install directory                | `%LOCALAPPDATA%\commandeer` (restored from `HKCU\Software\commandeer\commandeer` when already set)                                                                                                                                                                            |
| Installed files                  | `commandeer.exe`, `uninstall.exe`                                                                                                                                                                                                                                             |
| Add/Remove Programs key          | `HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\commandeer`                                                                                                                                                                                                         |
| ARP values                       | `DisplayName=commandeer`, `Publisher=commandeer`, `DisplayIcon="$INSTDIR\commandeer.exe"`, `DisplayVersion=<version>`, `InstallLocation="$INSTDIR"`, `UninstallString="$INSTDIR\uninstall.exe"`, `NoModify=1`, `NoRepair=1`, `MainBinaryName=commandeer.exe`, `EstimatedSize` |
| Install-location key             | `HKCU\Software\commandeer\commandeer` default value = `$INSTDIR`                                                                                                                                                                                                              |
| Migration marker (new, additive) | `HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\commandeer\CommandeerPackaging=gpui-native-nsis-1`                                                                                                                                                                  |
| URI protocol                     | `commandeer://` under `HKCU\Software\Classes\commandeer`: `URL Protocol=""`, default `URL:dev.commandeer protocol`, `DefaultIcon="$INSTDIR\commandeer.exe",0`, `shell\open\command="$INSTDIR\commandeer.exe" "%1"`                                                            |
| Shortcuts                        | `%APPDATA%\Microsoft\Windows\Start Menu\Programs\commandeer.lnk`; desktop `%USERPROFILE%\Desktop\commandeer.lnk` via the finish-page checkbox (or silent/passive installs unless `/UPDATE` or `/NS`)                                                                          |
| AppUserModelID                   | `dev.commandeer` set on both shortcuts; normal uninstall also clears jump-list/recent destinations and unpins matching shortcuts                                                                                                                                              |
| Autostart                        | Owned by the app at `HKCU\Software\Microsoft\Windows\CurrentVersion\Run\commandeer`; the installer does not create it, and a normal non-update uninstall removes the value like Tauri                                                                                         |
| Data / cache directories         | `%APPDATA%\dev.commandeer` and `%LOCALAPPDATA%\dev.commandeer`; **retained by default**, deleted only when the uninstaller's opt-in "Delete the application data" checkbox is checked and `/UPDATE` is not set                                                                |
| Output base name                 | `commandeer-<version>-windows-x64-setup.exe`, matching the Windows release asset                                                                                                                                                                                              |
| NSIS template lineage            | `tauri-cli-v2.11.4` `installer.nsi` / `utils.nsh`; WebView2 bootstrap and `nsis_tauri_utils` plugin dependencies are intentionally removed                                                                                                                                    |

Two behaviors from the Tauri template are deliberately unchanged:

- Normal uninstall deletes the ARP key, protocol registration, shortcuts,
  autostart value and application files, but leaves
  `HKCU\Software\commandeer\commandeer` and application data unless the user
  checks "Delete the application data". This matches the Tauri template's
  normal uninstall semantics.
- `/UPDATE` preserves shortcuts, AUMID, autostart and data. It is used by the
  updater's passive restart flow.

Intentional omissions from the Tauri template for this migration branch:

- No WebView2 bootstrap/installer section and no `nsis_tauri_utils` plugin.
- No maintenance page offering "uninstall before installing", and no
  `SemverCompare`/downgrade guard. Legacy installs are either gated by the
  preflight helper or aborted, and files are swapped in place; release ordering
  and downgrade policy remain cutover work.
- Process stop uses the standard NSIS `nsExec` plugin with `tasklist`/
  `taskkill` for `commandeer.exe` only after preflight succeeds, instead of the
  Tauri process plugin.

## Migration branch safety rules

### Legacy detection and the fail-closed preflight gate

A legacy (Tauri or pre-marker) installation is detected when
`CommandeerPackaging` is not `gpui-native-nsis-1` and any of these exist:

- `HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\commandeer` has
  `UninstallString` or `DisplayName`, or
- `$INSTDIR\commandeer.exe`, `$INSTDIR\uninstall.exe` or
  `$INSTDIR\commandeer.exe.old` exists.

An existing installation with the marker present is treated as a native GPUI
update (and still uses the staged/rollback file swap below). Existing
installations cannot be relocated during setup: the directory page is skipped,
and a conflicting `/D=` target aborts before mutation.

The preflight gate is enforced in `installer.nsi` in a `Preflight` section that
runs before process stop, file staging, registry writes or any file replacement:

1. If a legacy install is detected and `build.ps1` was **not** given
   `-PreflightHelperPath`, the installer shows a clear message, sets NSIS error
   level `2` and aborts before touching the old app.
2. If a helper was injected, it is extracted to
   `$PLUGINSDIR\commandeer-preflight.exe` and run with:

   ```text
   commandeer-preflight.exe
     --install-dir <INSTDIR>
     --legacy-version <DisplayVersion or "unknown">
     --data-dir <APPDATA>\dev.commandeer
     --local-data-dir <LOCALAPPDATA>\dev.commandeer
     --report <PLUGINSDIR>\commandeer-preflight-report.json
   ```

3. Any failure to extract/start the helper or any non-zero exit code sets NSIS
   error level `2` and aborts. Only helper exit code `0` counts as success.
4. The old app is **not uninstalled** by this package at any point. Preflight
   runs before `EnsureAppStopped`; the helper must therefore treat the old app
   as read-only (except for writing its report/handoff artifacts) and either
   tolerate a running old process or return non-zero so the user can close it
   and retry. It must not delete, replace or uninstall the old app.
5. Once preflight succeeds, the installer stops `commandeer.exe` if needed,
   stages `commandeer.exe.new` and `uninstall.exe.new`, backs up existing files
   as `.old`, activates the new files, and restores the `.old` files if a backup
   or activation rename fails. A failure before or during the swap leaves the
   old executable and uninstaller in place and relaunchable.

Legacy MSI/WiX entries with `DisplayName=commandeer`,
`Publisher=commandeer` and an `UninstallString` containing `msiexec` (HKLM or
HKCU uninstall keys) are detected and **always** aborted, even if a preflight
helper was injected. MSI replacement/direct-skip handling is deliberately not
implemented here; see remaining work.

### Update flags and uninstall behavior

- `/P` — passive mode; skips wizard pages and auto-closes.
- `/UPDATE` — update mode; preserves shortcuts/AUMID/autostart and never
  deletes app data. Uninstaller honors it as in Tauri.
- `/NS` — do not create shortcuts.
- `/R` with optional `/ARGS <arguments>` — after a silent or passive install,
  launches `$INSTDIR\commandeer.exe` with the supplied arguments. GUI installs
  use the finish-page run checkbox instead, matching Tauri.
- `/S` — standard NSIS silent mode (handled by NSIS itself).
- Normal uninstall keeps `%APPDATA%\dev.commandeer` and
  `%LOCALAPPDATA%\dev.commandeer` unless the user explicitly checks the
  uninstaller's "Delete the application data" checkbox. The checkbox is
  unchecked by default and the confirm page is skipped for silent/passive
  uninstalls, so automation retains data. `/UPDATE` never deletes data.
- Protocol, shortcut, AUMID and Run-value removals are conditional on pointing
  at this installation (or on non-update mode where noted), so stale or
  user-modified associations are not blindly deleted.

## Build and validation

All commands are safe with respect to the installed application: they never
execute an installer/uninstaller, read the registry or profile, replace the
running app, sign artifacts or publish.

### Offline static/synthetic validation (no compiler required)

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File native\packaging\validate.ps1
```

The validation script uses only placeholder PE headers and synthetic paths in
a temporary directory. It checks the exact identity strings, policy gates,
balanced NSIS/LogicLib/preprocessor blocks, helper injection and generated
configuration escaping, and runs `build.ps1 -ValidateOnly` end to end with and
without a synthetic helper.

### Reproducible local build

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File native\packaging\build.ps1 `
  -ExePath path\to\already-built\native-commandeer.exe `
  -PreflightHelperPath path\to\commandeer-preflight.exe `
  -Version 1.0.45 `
  -MakensisPath path\to\makensis.exe
```

- `-ExePath` (required) is an already-built x64 Windows PE executable. The
  script validates the PE header and packages it as `commandeer.exe`; it does
  not build the Rust app.
- `-PreflightHelperPath` (optional) is an x64 Windows PE helper embedded into
  the installer. Omit it to build a fail-closed package that aborts all legacy
  upgrades while still allowing fresh installs and native GPUI updates.
- `-Version` defaults in the same precedence order as `tauri.cjs`:
  `RELEASE_VERSION`, exact numeric Git tag, then `package.json` version. It
  must be SemVer; the fourth `VIProductVersion` component comes from numeric
  build metadata or `0`.
- `-IconPath` defaults to `src-tauri/icons/icon.ico`.
- `-OutputDirectory` defaults to `native/packaging/out` (ignored by Git).
  Output is `commandeer-<version>-windows-x64-setup.exe` plus
  `commandeer-<version>-build-info.json` recording input/script hashes.
- `makensis.exe` is discovered from `-MakensisPath`, `MAKENSIS`, `PATH`, the
  Tauri CLI tool cache, or standard NSIS install directories. It is invoked
  with `-INPUTCHARSET UTF8 -OUTPUTCHARSET UTF8 -V3`.
- `-ValidateOnly` runs all input/definition/config checks and explicitly does
  not compile; no installer is produced.
- The script does not sign the installer or helper.

## Validation status and remaining work

### Current status

- `validate.ps1` passes its static and synthetic-fixture checks (37 checks at
  the time of writing) using placeholder paths only.
- The real GPUI executable built into a local unsigned package using the
  checksum-verified portable NSIS 3.13 archive. Installer behavior and
  compatibility with the release toolchain remain separate verification tasks.
  [NSIS release package](https://sourceforge.net/projects/nsis/files/NSIS%203/3.13/nsis-3.13.zip/download)
- No installer or uninstaller was invoked, no production registry/profile data
  was read, no app was replaced, no signing key was required, and no release
  was published.

### Tested rollback still required

The code has a fail-closed preflight gate and a best-effort staged swap with
`.old` restore, but it has not been exercised in a disposable Windows VM/user
profile. Before cutover, test at minimum:

- legacy Tauri install + package built without a helper → abort, with old
  executable, uninstaller, shortcuts, protocol, ARP key and data unchanged and
  reusable;
- legacy Tauri install + helper returning non-zero / failing to start → same
  no-mutation result;
- legacy Tauri install + helper returning zero → migration succeeds, old app
  data is preserved, marker is written, and the old app is never uninstalled;
- injected failures at staging, backup and both activation renames, plus a
  simulated interrupted swap with only `.old` files → old app is reloadable;
  cover disk full, locked files, running app, `/P /UPDATE /R /ARGS`, and
  GPUI → GPUI updates;
- normal uninstall data retention, opt-in data deletion, `/UPDATE` uninstall
  preservation, protocol/shortcut/AUMID/autostart cleanup, and `EstimatedSize`;
- a real rollback/recovery build and journal strategy, including preserving
  edits made after upgrade and a reverse UI-state handoff (never restore an old
  snapshot over newer user data by default), plus signed installer/updater
  artifacts using test keys.

### Direct skip from MSI / skipped releases

Direct installers or MSI (WiX) users who skipped the exporter release are not
migrated by this package. Legacy MSI entries are detected and blocked rather
than replaced. The skipped-release/direct-install path still needs either a
separately signed intermediate migration release with a proven exporter, or a
tested read-only importer/preflight + MSI-aware handoff that preserves state;
it must never treat an unreadable existing profile as a fresh install.

### Full product cutover still required

This directory is a standalone migration-branch package definition, not a
release pipeline. Before GPUI becomes the sole product:

- wire the native build into release automation without Tauri/Wry/WebView2
  build steps, preserving versioning, artifact naming and finalizer checks;
- implement the native update service/signature verification compatible with
  the existing Tauri updater format (public key unchanged; test keys only for
  rehearsals), produce signed installer artifacts and updater metadata, and
  rehearse signed old → new and new → old compatibility;
- update root documentation, release docs, `AGENTS.md`, agent skill mirrors
  and workflows as one cutover change, remove legacy packaging and retire the
  Tauri product path.

Do not publish or install this package until those items are completed and the
compiled installer has passed the disposable-profile tests above.

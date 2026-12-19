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
- `validate.ps1` — offline static checks, tamper-negative checks and realistic
  transaction-fixture model checks. It never needs a compiler, real executable,
  registry, user profile or signing key, and it never executes an installer.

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
| Installed files                  | `commandeer.exe`, `uninstall.exe` (plus transient `.new`/`.old` transaction files and journal/commit markers that are cleaned after commit or uninstall; see [Installer transaction and recovery](#installer-transaction-and-recovery))                                       |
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
runs before file staging, registry writes or any file replacement:

1. If a legacy install is detected and `build.ps1` was **not** given
   `-PreflightHelperPath`, the installer shows a clear message, sets NSIS error
   level `2` and aborts before touching the old app.
2. If a helper was injected, it is extracted to
   `$PLUGINSDIR\commandeer-preflight.exe`. The old app is then closed, because its
   running WebView2 host holds exclusive locks on the store the helper reads, and
   the helper is run with:

   ```text
   commandeer-preflight.exe
     --preflight
     --install-dir <INSTDIR>
     --legacy-version <DisplayVersion or "unknown">
     --data-dir <APPDATA>\dev.commandeer
     --local-data-dir <LOCALAPPDATA>\dev.commandeer
     --report <PLUGINSDIR>\commandeer-preflight-report.json
   ```

3. Any failure to extract/start the helper or any non-zero exit code sets NSIS
   error level `2` and aborts. Only helper exit code `0` counts as success. When
   the helper exits non-zero, its report is copied from `$PLUGINSDIR` to
   `$TEMP\commandeer-preflight-report.json` and the failure message names that
   path. A cancelled "close the running app" prompt aborts directly, without
   offering to skip the preference import.
4. The old app is **not uninstalled** by this package at any point. The
   helper must treat the old app as read-only (except for writing its
   report/handoff artifacts) and must not delete, replace or uninstall it. If
   the preflight or a later step fails, `ResumePreviousApp` starts the previous
   app again when setup closed it or when a passive/silent update passed `/R`.
   An in-app update shows the reason. After a second failure of the same version
   the old app stays closed, since it would download the same update again.
   An import that the native app never used is replaced on the next attempt, so a
   failed or reverted upgrade does not freeze the old preferences.
   Preferences left by an uninstalled Tauri app are imported too; a failure there
   does not block setup.
5. Once preflight succeeds, the installer stops `commandeer.exe` if it was
   started again,
   stages `commandeer.exe.new` and `uninstall.exe.new`, records a durable
   transaction journal, backs up existing files as `.old`, activates the new
   files, verifies registration writes, and records a commit marker before
   removing backups. Retry recovery runs before staging and restores the
   executable and uninstaller as one recorded pair. See
   [Installer transaction and recovery](#installer-transaction-and-recovery).
   A failure before or during the swap leaves the old executable and
   uninstaller in place and relaunchable; any restore failure preserves the
   journal and remaining `.old` backups for the next retry.

### Production profile and release version

The packaged executable must select the real Windows profile, carry the same
release version as the installer, and never fall back to the preview profile:

- The native executable is built with `--features production-profile` **and**
  with `COMMANDEER_RELEASE_VERSION=<resolved package version>` in its
  environment. `native/src/profile.rs` exposes that value as
  `pub const APP_VERSION: &str` (falling back to `CARGO_PKG_VERSION` only for
  unpackaged/dev builds). The `production-profile` feature is off by default,
  and debug/test builds ignore it, so dev and test binaries always stay on the
  preview or isolated profile.
- Packaging requires an explicit release version: `-Version`, the
  `RELEASE_VERSION` environment variable, or an exact numeric Git tag. The
  `package.json` fallback is rejected for packaging. A missing explicit version
  fails packaging.
- The supplied or freshly built executable must contain the resolved release
  version string; `build.ps1` verifies this before writing any installer and
  fails if the embedded version is missing or differs from the installer
  version.
- `build.ps1 -BuildNative` runs
  `cargo build --manifest-path native\Cargo.toml --locked --release --features production-profile`
  with `COMMANDEER_RELEASE_VERSION` set to the resolved version and packages the
  resulting `commandeer.exe`. Without `-BuildNative`, `-ExePath` must point to a
  prebuilt production executable with the matching embedded version.

The installer is the only owner of the legacy WebView2 preference export: it
closes the old app and runs the fail-closed preflight helper before replacing
files. The installed GPUI executable never reads WebView2; on first launch and
later starts it mirrors the reference startup order (legacy identifier
migration, legacy script cleanup, config/store load) and imports any existing
preflight export/native state through `PreferenceBridge`, preserving source
bytes, keeping newer native state over stale exports, and retrying failed
imports on a later start with category-only diagnostics.

### Installer transaction and recovery

The swap is a small two-file transaction in `$INSTDIR` so an interrupted
upgrade cannot leave a mixed new/old executable and uninstaller on retry.

- **Pending journal:** after both `.new` files are staged and before either
  destination is renamed, `commandeer-install-journal.ini` is written through
  `commandeer-install-journal.tmp` + rename and read back. It records
  `Format=1`, `PackagingId=gpui-native-nsis-1`, `State=prepared`, `OldExe=0|1`,
  `OldUninstaller=0|1` and `PriorNative=0|1`. The transaction never touches a
  destination before this intent is durable.
- **Whole-pair recovery on retry:** at the start of `Install` (after preflight
  and the existing process-stop check), any pending transaction is resolved
  before staging. If a valid commit marker exists, committed cleanup is
  finished. Otherwise the journal restores both recorded originals together:
  each destination is removed if the new pair was partially activated, each
  `.old` backup is renamed back, and a recorded-absent fresh-install file is
  removed. The journal is removed only after both files match the recorded
  pre-transaction state. Any failure preserves the journal and all remaining
  `.old` backups instead of discarding the last recoverable copy.
- **Registration checks before commit:** all ARP, install-location and protocol
  `WriteRegStr`/`WriteRegDWORD` calls are immediately checked with `IfErrors`,
  then identity-bearing values are read back, shortcuts are created/checked,
  and only then is `commandeer-install-committed.ini` written through its
  temporary file + rename. A failed registration or shortcut check rolls back
  to the previous pair through the pending journal.
- **Post-commit cleanup:** `.old` backups are deleted only after the commit
  marker is durable. The pending journal is removed before the commit marker
  so an interruption during cleanup remains a committed-cleanup retry and
  cannot be mistaken for an uncommitted swap. Successful cleanup removes both
  markers; the uninstaller also clears stale transaction files.
- **Fail-closed edges:** a `.old` backup without a transaction journal is never
  deleted automatically; setup stops and reports it so the last recoverable
  backup is preserved. A pending journal whose `PriorNative=0` suppresses any
  provisional `CommandeerPackaging` marker written by the interrupted attempt
  during `.onInit`, so a legacy retry still runs the fail-closed legacy
  preflight instead of skipping it. Recovery never runs before the preflight
  section, and MSI migration remains blocked.
- **Remaining boundary:** other registration values (for example
  `DisplayVersion`) are not snapshotted/restored by the file rollback; a retry
  rewrites them. A fresh install without a helper whose first activation
  already created `commandeer.exe` can still be classified as a pre-marker
  installation on retry and stop fail-closed at preflight rather than bypassing
  preflight.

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
configuration escaping, transaction ordering (recovery before staging, journal
before any destination rename, commit marker after checked registration writes,
backups deleted only after commit), and tamper-negative copies of the installer
definition. It also runs realistic offline file-tree fixtures for a mixed swap
after the first activation, failed restore with backup preservation, fresh
interruption and committed cleanup through a documented recovery model; those
fixtures do not execute the compiled installer. Finally it runs
`build.ps1 -ValidateOnly` end to end with and without a synthetic helper.

### Reproducible local build

```powershell
# Option A: build the production executable and package it in one step.
powershell -NoProfile -ExecutionPolicy Bypass -File native\packaging\build.ps1 `
  -BuildNative `
  -PreflightHelperPath path\to\commandeer-preflight.exe `
  -Version 1.0.45 `
  -MakensisPath path\to\makensis.exe

# Option B: package an already-built production executable whose embedded
# APP_VERSION matches the installer version.
powershell -NoProfile -ExecutionPolicy Bypass -File native\packaging\build.ps1 `
  -ExePath path\to\already-built\native-commandeer.exe `
  -PreflightHelperPath path\to\commandeer-preflight.exe `
  -Version 1.0.45 `
  -MakensisPath path\to\makensis.exe
```

- `-BuildNative` builds `commandeer-gpui.exe` (packaged as `commandeer.exe`) with `--locked --release --features
production-profile` and `COMMANDEER_RELEASE_VERSION` set to the resolved
  package version. It cannot be combined with `-ExePath` or `-ValidateOnly`.
- `-ExePath` is an already-built x64 Windows PE executable; it must have been
  built with the production feature and embed the same release version. The
  script validates the PE header and the `ProductVersion` resource, and packages it as
  `commandeer.exe`.
- `-PreflightHelperPath` is the x64 migration helper embedded into the installer.
  It is required for a real build. `-AllowMissingPreflight` builds a local test
  package that aborts all legacy upgrades.
- `-Version` is required unless `RELEASE_VERSION` or an exact numeric Git tag
  supplies the explicit release version; `package.json` is not a packaging
  fallback. It must be SemVer; the fourth `VIProductVersion` component comes
  from numeric build metadata or `0`.
- The script fails before producing an installer if a production build has no
  explicit release version or if the executable does not embed the resolved
  version.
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

- `validate.ps1` passes its static, negative and offline-fixture checks using
  placeholder paths only; it also validates the `production-profile` feature,
  explicit-version requirement, embedded-version mismatch failure, and the
  preflight-exporter invocation contract.
- The real GPUI executable built into a local unsigned package using the
  checksum-verified portable NSIS 3.13 archive. After the transaction hardening,
  the installer definition was compiled with the same portable NSIS 3.13 into a
  new private temporary output directory using the existing checkpoint binary;
  the compiled installer was **not executed**.
  [NSIS release package](https://sourceforge.net/projects/nsis/files/NSIS%203/3.13/nsis-3.13.zip/download)
- Verified off-device: static ordering assertions, tamper-negative installer
  definitions, offline transaction file-tree fixtures (including the mixed
  new-exe/old-uninstaller interruption and failed-restore backup preservation),
  `build.ps1 -ValidateOnly`, and NSIS 3.13 compilation.
- No installer or uninstaller was invoked, no production registry/profile data
  was read, no real installed files or processes were touched, no app was
  replaced, no signing key was required, and no release was published.

### Tested rollback still required

The code now records durable transaction intent before touching destinations and
recovers the executable/uninstaller pair together, but the NSIS runtime behavior
has not been exercised in a disposable Windows VM/user profile. Before cutover,
test at minimum:

- legacy Tauri install + package built without a helper → abort, with old
  executable, uninstaller, shortcuts, protocol, ARP key and data unchanged and
  reusable;
- legacy Tauri install + helper returning non-zero / failing to start → same
  no-mutation result;
- legacy Tauri install + helper returning zero → migration succeeds, old app
  data is preserved, marker is written, and the old app is never uninstalled;
- real process-termination tests after each transaction boundary: journal
  written, each `.old` backup rename, first and second `.new` activation, each
  partial registration write, commit-marker write, and each cleanup deletion.
  On retry verify the whole old executable/uninstaller pair is restored, the
  journal/`.old` backups survive injected restore failures, a committed retry
  finishes cleanup instead of rolling back, and a pre-marker/legacy retry still
  runs fail-closed preflight even if a provisional marker was already written;
- state/registry fault injection: disk full, locked files, registry write and
  readback failures, shortcut creation/target verification failures, running
  app, no-journal `.old` backup preservation, and `/P /UPDATE /R /ARGS`;
  confirm whether any partially written non-marker registration values need
  snapshot/rollback beyond the retry rewrite;
- normal uninstall data retention, opt-in data deletion, `/UPDATE` uninstall
  preservation, protocol/shortcut/AUMID/autostart cleanup, `EstimatedSize`, and
  cleanup of interrupted transaction markers;
- a real rollback/recovery rehearsal, including preserving edits made after
  upgrade and a reverse UI-state handoff (never restore an old snapshot over
  newer user data by default), plus signed installer/updater artifacts using
  test keys.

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

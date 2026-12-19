# Commandeer installer migration preflight

`commandeer-preflight` is the installer-only, fail-closed preflight helper for
old Tauri WebView2 preferences on `codex/gpui-migration`. It is a standalone,
excluded crate and is **never linked into the GPUI application runtime**.

The helper runs inside the NSIS `Preflight` section after the installer has
closed the old app (its WebView2 host locks the store) and before it stages files, writes registry keys or uninstalls anything. It only
reads the legacy app-owned WebView2 Local Storage store through a bounded,
private, disposable snapshot and drives `native/crates/preferences`
(`RawTauriExport`, `PreferenceBridge`) to produce/verify native preference state.

The installer is the **only** caller of this extractor. The GPUI production
executable never links the preflight crate or opens WebView2; on first launch
(and later starts) it only consumes the existing export/native state through
`PreferenceBridge::import`. A legacy upgrade without an injected helper aborts
fail-closed before mutation, leaving the old app/data usable.

## Failure behavior

| Situation                                   | Preflight / installer behavior                                                                                                                                                                                       |
| ------------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| WebView2 runtime missing                    | Environment creation maps missing-runtime HRESULTs to `extractor-unavailable` (nonzero exit 1); installer aborts before files/registry and starts the old app again; legacy profile untouched.                       |
| Old app still running                       | The installer closes it first. If the store is still locked, the helper retries for 10 seconds, then fails with `profile-locked` (exit 1); installer aborts before the file swap and old app and data remain usable. |
| Export stale (older/equal/already imported) | Native state is verified and preserved; both state and export bytes are untouched; helper exits 0 with `stale-export-preserved`.                                                                                     |
| Export damaged/invalid                      | `export-rejected` (exit 1); nothing is modified; installer aborts before mutation.                                                                                                                                   |
| Native state corrupt                        | `native-state-rejected` (exit 1); corrupt state is never overwritten; installer aborts.                                                                                                                              |
| Import interrupted                          | Journal is recovered through the bridge during preflight (`interrupted-recovered`); if recovery resolves to a clean profile the legacy snapshot path continues. Unrecoverable interruption fails closed nonzero.     |

If the app itself starts with a damaged/unrecoverable preference file, it keeps
the source untouched, starts with preserved native state or defaults, reports
only the category (never values), and retries on a later start; a newer native
state is never replaced by an older export.

## NSIS CLI contract

The existing `native/packaging/installer.nsi` contract is implemented directly:

```text
commandeer-preflight.exe \
  --preflight \
  --install-dir "$INSTDIR" \
  --legacy-version "$LegacyVersion" \
  --data-dir "$APPDATA\dev.commandeer" \
  --local-data-dir "$LOCALAPPDATA\dev.commandeer" \
  --report "$PLUGINSDIR\commandeer-preflight-report.json"
```

Supported options:

- `--preflight` — accepted compatibility flag; preflight is the only mode.
- `--install-dir DIR` — installer metadata only; never inspected or modified.
- `--legacy-version VER` — installer metadata only (recorded in the report).
- `--data-dir DIR` — app-owned roaming data directory. Native state defaults to
  `<data-dir>/ui-state-v1.json`. Raw export defaults to
  `<data-dir>/webview-prefs-export-v1.json`. The helper and palette use the same
  defaults from `commandeer-preferences`.
- `--local-data-dir DIR` — app-owned local data directory.
- `--local-dir DIR` — alias for `--local-data-dir` (not combinable with it).
- `--udf DIR` — explicit legacy WebView2 user data folder override. The default
  is `<local-data-dir>/EBWebView`. An override is accepted only when it is:
  - the `EBWebView` directory directly under the validated `dev.commandeer` (or
    legacy app-owned `dev.commandeer.app`) root at the same parent as
    `--local-data-dir`; or
  - the validated `--local-data-dir` itself, which maps to its `EBWebView`
    child.
- `--state FILE` / `--export FILE` — explicit state/export path overrides
  (must be outside the read-only legacy UDF).
- `--report FILE` — optional JSON report output. If supplied, write failures
  are nonzero failures. Reports contain only paths, classifications, counts,
  digests, warnings and error codes — never raw preference values, error text,
  localStorage payloads or clipboard data.
- `--now-ms MS` — deterministic clock for synthetic tests/diagnostics.
- `-h`/`--help`, `--version`.

Unknown/duplicate options, relative paths and `..` components are rejected.
Exit code `0` means preflight completed successfully; `1` is an operational
fail-closed failure; `2` is invalid CLI usage. On any failure the installer must
abort before mutating the old install. The helper is a Windows GUI-subsystem
executable so setup never flashes a console window; exit codes and the report
file are its contract.

## Accepted app-owned paths

`--data-dir` and `--local-data-dir` must be absolute and end in the app-owned
identifier `dev.commandeer` (or the legacy app-owned `dev.commandeer.app`).
No general browser profile path (Chrome, Edge, Firefox, WebView2 defaults, an
unrelated app directory, etc.) is accepted.

`--state`, `--export` and `--report` must be outside the legacy `EBWebView` UDF,
and `--report` must not overwrite state/export. Reports are never written when
CLI/path validation fails, so an invalid report override cannot create files in
the old profile or overwrite state/export.

The legacy WebView2 profile inspected is only:

```text
<local-data-dir>\EBWebView\Default\Local Storage\leveldb
```

An explicit `--udf` may select the legacy sibling
`<local-parent>\dev.commandeer.app\EBWebView` (still app-owned), but nothing
else.

## Migration flow (preserve valid data first)

1. Build `PreferenceBridge` with explicit state/export paths and the fixed
   official Windows Tauri origin `http://tauri.localhost`.
2. Run `preflight_at(now_ms)`:
   - `NativeStateOnly` — verify the native state with `load_native`, preserve
     all bytes, take no snapshot and invoke no extractor.
   - `StaleExport` — verify native state, preserve both export and state bytes,
     take no snapshot and invoke no extractor.
   - `ImportReady` — import the existing valid export via `bridge.import`,
     verify the resulting native state and journal removal; existing export
     bytes are never rewritten.
   - `Interrupted` — recover through `bridge.import`, verify state, report the
     recovery; if recovery resolves to a clean profile with no state/export,
     continue with the legacy profile path.
   - `BadExport` / `NativeStateError` — fail nonzero without modifying anything.
   - `CleanInstall` — inspect the legacy profile.
3. For `CleanInstall`, inspect only the app-owned `EBWebView` layout:
   - Missing UDF / missing Local Storage LevelDB means no legacy preferences
     (`clean-install`, success; no state/export created).
   - An existing LevelDB directory must be a real directory with regular files,
     `CURRENT`, at least one `MANIFEST-*`, and `CURRENT` must reference an
     existing `MANIFEST-*`. Missing/malformed pieces fail closed instead of
     being treated as a fresh install.
   - Reject symbolic links/reparse points in the app-local parent and profile
     path components.
4. Snapshot the LevelDB files into a fresh private `tempfile::TempDir`:
   - Windows opens every source file read-only with **no sharing allowed**;
     sharing/lock violations fail with `profile-locked` before copying.
   - Bounds: 512 files, 32 MiB per file, 64 MiB total; size is checked from
     metadata and again while streaming. Exceeding bounds fails closed.
   - Original profile files are only read and are byte-preserved.
   - The snapshot is laid out as
     `<temp>/udf/EBWebView/Default/Local Storage/leveldb/...` so the disposable
     WebView2 user data folder is `<temp>/udf`.
   - Cleanup is RAII (`TempDir` plus a bounded `Drop` retry for a closing
     WebView2 child). The original profile is never the snapshot target.
5. Extract only the fixed nine-key allowlist through the production
   `WebView2Extractor` (or an injected fake in tests). The extraction result is
   validated/filtered again in Rust; non-allowlisted keys are dropped and
   counted.
6. Build `RawTauriExport::new("http://tauri.localhost", now_ms, entries)`,
   serialize it, and validate it with `verify_export_bytes` before any write.
7. Publish the export atomically with a same-directory temp file + flush +
   `sync_all` + no-clobber persist (never overwriting an export that appeared
   concurrently), then run `bridge.import`, verify `load_native` and the
   absence of a journal, and verify the export bytes are unchanged.
8. Return nonzero on any lock/copy/extraction/export/schema/import/verification
   failure. Re-running after partial success is safe: a valid export/state is
   detected and preserved rather than overwritten.

## Production WebView2 extractor security boundary

`src/webview2.rs` is Windows-only and installer-only:

- The WebView2 environment is created with the disposable snapshot's
  `<temp>/udf` folder, `exclusive_user_data_folder_access`, extensions
  disabled, custom crash reporting disabled, conservative offline browser
  arguments, and no caller-supplied browser/profile path.
- A fixed embedded HTML file is written to a separate fresh temp directory and
  mapped as the official own host with
  `SetVirtualHostNameToFolderMapping("tauri.localhost", web_dir,
DENY_CORS)`. The only navigation URL is
  `http://tauri.localhost/commandeer-preflight.html`.
- The fixed page has a `default-src 'none'; script-src 'unsafe-inline'` CSP and
  only calls `localStorage.getItem` for the fixed nine allowlisted keys. No
  caller-supplied URL, page, script, origin or arbitrary key is accepted.
- `NavigationStarting` cancels any navigation outside the own origin;
  `WebResourceRequested` blocks non-own-origin HTTP(S)/WebSocket/FTP requests
  with 403 and fails the extraction; new windows are handled/cancelled;
  permissions are denied; devtools/context menus/dialogs/host objects are
  disabled.
- The only accepted result is one web message with the fixed protocol kind,
  exact origin `http://tauri.localhost`, only allowlisted string keys, and
  per-entry size limits. Protocol mismatch, page error, navigation failure,
  process failure, runtime failure or timeout fails closed.
- All phases share one deadline (default 20 seconds). The fixed page temp
  directory uses RAII cleanup.

## Verified boundaries (important)

- **Verified by tests in this change:** CLI parsing, NSIS argument contract and
  aliases, app-owned path enforcement/rejections, explicit state/export/UDF/
  report overrides, clean profile behavior, bounded snapshot copying and RAII
  cleanup, original-byte preservation, synthetic lock detection on Windows,
  incomplete/invalid LevelDB rejection, allowlist filtering, exact origin raw
  export validation, native-state import and verification, existing valid
  export/state/stale-export preservation, corrupt export/state fail-closed
  behavior, interrupted-journal recovery, report content/no-secret checks,
  and pure unit tests for the fixed HTML/message validator.
- All tests use synthetic fixture-only `tempfile` directories under the OS temp
  directory. Tests never read or write the real user profile, real browser/
  WebView2 profile, clipboard or registry, and never launch the WebView2
  runtime or the helper against real data. The CLI tests only exercise the
  missing-profile and bad-export paths, which do not reach WebView2 runtime
  extraction. Missing-runtime, extractor-failure and locked-profile scenarios
  are covered with injected fakes and synthetic locks, including cleanup of
  the disposable snapshot and preservation of original bytes.
- **Not validated on-device:** the native WebView2 automation path compiles
  against `webview2-com 0.38.2` / `windows 0.61` and is deliberately fail-closed
  on any runtime/timeout/protocol error, but it has not been proven against an
  actual legacy Commandeer WebView2 profile/runtime in this environment. The
  crate does not claim migration is validated until a disposable real-upgrade
  rehearsal (old profile copy, locks, missing/corrupt records, WebView2 runtime
  versions and offline installer) passes. If WebView2 cannot open the snapshot
  or return a validated own-origin message, the helper exits nonzero rather
  than reporting a false clean success.
- Other components own GPUI runtime preference loading and packaging/NSIS
  integration; this crate does not modify root manifests or packaging.

## Build and tests

```sh
cargo test --manifest-path native/crates/preflight/Cargo.toml
cargo clippy --manifest-path native/crates/preflight/Cargo.toml --all-targets -- -D warnings
cargo fmt --manifest-path native/crates/preflight/Cargo.toml -- --check
```

The crate is standalone with its own `Cargo.lock` and `[workspace]`; it depends
on `commandeer-preferences` by path only.

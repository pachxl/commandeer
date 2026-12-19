# Commandeer native preference bridge

`commandeer-preferences` owns the durable UI preference handoff from the legacy
Tauri WebView to native Commandeer on `codex/gpui-migration`.

It is deliberately file- and format-only:

- **No real profile discovery.** Every path is injected by the caller
  (`PreferenceBridge::new(state_path, export_path, expected_origin)`). The crate
  never reads environment variables, AppData/home directories, WebView2/
  WebKitGTK/WKWebView databases, browser storage, or credentials.
- **No WebView exporter or installer.** The exporter WebView runtime helper that
  reads the Tauri own-origin `localStorage` and writes the raw export, and the
  installer that invokes preflight/import, are separate components. This crate
  provides the versioned formats and the installer-side preflight/import API.
- **No native UI implementation.** It stores the migrated preference payload;
  native settings files and GPUI views remain owned by their crates.

Tests use synthetic temporary profiles and never touch a real user profile.

## Formats

Both envelopes are pretty-printed JSON with `format` and `version` markers.
Version `1` is supported; any other version is rejected without overwriting
existing state.

### Raw Tauri own-origin export

Produced from the exact Tauri own origin's `localStorage` for **only** these
nine allowlisted keys:

| localStorage key                       | Native field                  | Default |
| -------------------------------------- | ----------------------------- | ------- |
| `commandeer:gamemode`                  | `gameMode`                    | `false` |
| `commandeer:claude-usage-visible`      | `visibility.claudeUsage`      | `false` |
| `commandeer:codex-usage-visible`       | `visibility.codexUsage`       | `false` |
| `commandeer:antigravity-usage-visible` | `visibility.antigravityUsage` | `false` |
| `commandeer:web-search-visible`        | `visibility.webSearch`        | `true`  |
| `commandeer:system-stats-visible`      | `visibility.systemStats`      | `true`  |
| `commandeer:frecency`                  | `frecency`                    | `{}`    |
| `commandeer:last`                      | `lastCommand`                 | absent  |
| `commandeer:confirm-suppressed`        | `suppressedConfirmations`     | `[]`    |

### Complete reference localStorage key dispositions

The reference webview uses the following keys. Every key is either imported
through the bridge or explicitly excluded because it is regenerable or
transient; unknown keys in an export are ignored (and counted in
`ignored_entries`), never copied into native state.

| localStorage key                        | Disposition                                                                                                                                                                    |
| --------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| `commandeer:gamemode`                   | **Imported** -> `gameMode` (`"true"` enables; anything else disables).                                                                                                        |
| `commandeer:claude-usage-visible`       | **Imported** -> `visibility.claudeUsage` (`"true"` enables).                                                                                                                   |
| `commandeer:codex-usage-visible`        | **Imported** -> `visibility.codexUsage` (`"true"` enables).                                                                                                                    |
| `commandeer:antigravity-usage-visible`  | **Imported** -> `visibility.antigravityUsage` (`"true"` enables).                                                                                                              |
| `commandeer:web-search-visible`         | **Imported** -> `visibility.webSearch` (visible unless `"false"`).                                                                                                             |
| `commandeer:system-stats-visible`       | **Imported** -> `visibility.systemStats` (visible unless `"false"`).                                                                                                           |
| `commandeer:frecency`                   | **Imported** -> `frecency` (current and legacy entry shapes sanitized, 200-entry bound).                                                                                      |
| `commandeer:last`                       | **Imported** -> `lastCommand` (empty/overlong dropped).                                                                                                                        |
| `commandeer:confirm-suppressed`         | **Imported** -> `suppressedConfirmations` (known keys only: `clear-clipboard-history`, `delete-note`, `delete-quicklink`).                                                     |
| `commandeer:scripts`                    | **Excluded**: regenerable cold-start script catalog cache; native rescans the scripts directory and has no matching cache field.                                              |
| `commandeer:apps`                       | **Excluded**: regenerable app-launcher catalog cache; native enumerates `shell:AppsFolder` live and has no matching cache field.                                              |
| `commandeer:claude-usage`               | **Excluded**: transient usage fetch cache; refetched from the assistant source, and could carry session/usage data.                                                            |
| `commandeer:claude-poll-state-v2`       | **Excluded**: adaptive poll cooldown/backoff state; resets on the native side.                                                                                                 |
| `commandeer:claude-usage-error`         | **Excluded**: transient error text/cooldown hint; never durable preference or diagnostics content.                                                                             |
| `commandeer:codex-usage`                | **Excluded**: transient usage fetch cache; refetched from the assistant source.                                                                                               |
| `commandeer:codex-poll-state`           | **Excluded**: adaptive poll cooldown/backoff state; resets on the native side.                                                                                                 |
| `commandeer:antigravity-usage`          | **Excluded**: transient usage fetch cache; refetched from the assistant CLI.                                                                                                  |
| `commandeer:antigravity-poll-state`     | **Excluded**: adaptive poll cooldown/backoff state; resets on the native side.                                                                                                 |
| `commandeer:antigravity-usage-error`    | **Excluded**: transient error text/cooldown hint; never durable preference or diagnostics content.                                                                             |

```json
{
  "format": "commandeer.tauri-preference-export",
  "version": 1,
  "origin": "http://tauri.localhost",
  "exportedAtMs": 1766145600000,
  "entries": {
    "commandeer:gamemode": "true",
    "commandeer:frecency": "{\"cmd\":{\"visitCount\":2,\"lastVisitedAt\":123}}"
  }
}
```

`origin` must equal the `expected_origin` passed to `PreferenceBridge::new`.
`WINDOWS_TAURI_ORIGIN` is exposed as `http://tauri.localhost` for convenience,
but the installer should inject the exact origin it expects. `RawTauriExport`
in the public API is the producer-side serde representation.

Parsing rules (mirroring the live TypeScript owners):

- Unknown entries and unknown envelope fields are ignored and counted in
  `ignored_entries`; non-string values on unknown entries are ignored too.
- Non-string values on allowlisted keys are treated as absent with an
  `ImportWarning`. Flag parsing matches `src/App.tsx`: Game Mode and usage
  panels are true only for the raw string `"true"`; web search and system stats
  are true unless the raw string is `"false"`.
- `commandeer:last` is preserved as a string (empty or over 1024 bytes is
  dropped with a warning).
- `commandeer:frecency` accepts current `{visitCount, lastVisitedAt}` entries
  and legacy `{weight, last}` entries. Legacy visits migrate with
  `max(1, round(weight))` and preserve `last`; current entries win when both
  shapes exist; partial/non-numeric/unsafe entries are discarded. Insertion
  order is preserved and the book is bounded to 200 entries using the reference
  frecency score for eviction.
- `commandeer:confirm-suppressed` must be a JSON array of strings. Only the
  three keys known to the reference are accepted:
  `clear-clipboard-history`, `delete-note`, `delete-quicklink`. Unknown keys,
  duplicates, non-strings and malformed JSON are ignored with warnings; corrupt
  input never enables suppression.

### Native UI state

```json
{
  "format": "commandeer.native-preference-state",
  "version": 1,
  "updatedAtMs": 1766145600000,
  "preferences": {
    "gameMode": false,
    "visibility": {
      "claudeUsage": false,
      "codexUsage": false,
      "antigravityUsage": false,
      "webSearch": true,
      "systemStats": true
    },
    "frecency": {},
    "suppressedConfirmations": []
  },
  "import": {
    "exportFingerprint": "0123456789abcdef",
    "exportedAtMs": 1766145600000,
    "importedAtMs": 1766145601000,
    "origin": "http://tauri.localhost"
  }
}
```

`import` is present after a successful export import. Unknown fields are
ignored for additive compatibility, but wrong format/version or malformed
preference shapes are errors; an unreadable or corrupt state is never treated
as a fresh profile.

## Limits

| Limit                          | Value      |
| ------------------------------ | ---------- |
| Raw export file                | 1 MiB      |
| Native state file              | 1 MiB      |
| One raw localStorage value     | 512 KiB    |
| Frecency entries persisted     | 200        |
| Raw frecency entries inspected | 10,000     |
| Command id / last command      | 1024 bytes |
| Confirmation array items       | 1024       |
| Warnings retained per outcome  | 64         |
| Journal file                   | 64 KiB     |

Saving or importing re-normalizes preferences: invalid/overlong ids, overlong
`lastCommand`, unknown confirmation keys and excess frecency entries are
dropped before serialization.

## API

Public API (re-exported from `src/lib.rs`):

- `PreferenceBridge::new(state_path, export_path, expected_origin)`
  - `preflight()` / `preflight_at(now_ms)` -> `PreflightReport`.
  - `import(now_ms)` / `import_now()` -> `Result<ImportOutcome, BridgeError>`.
  - `load_native(now_ms)` / `load_native_now()` -> `Result<Option<NativeUiState>, BridgeError>`.
  - `save_native(&state, now_ms)` -> normalized persisted `NativeUiState`.
  - `update_native(now_ms, |preferences| ...)` -> atomic read-modify-write.
  - `state_path()`, `export_path()`, `journal_path()`, `backup_path()`,
    `expected_origin()`.
- `verify_export_bytes(bytes, expected_origin, now_ms)` ->
  `Result<VerifiedExport, BadExportReason>` for staged-bytes validation.
- `parse_native_state_bytes` / `encode_native_state_bytes`.
- `RawTauriExport::new(...).to_json_bytes()`.
- Model types: `NativeUiPreferences`, `VisibilityPreferences`, `FrecencyBook`,
  `FrecencyEntry`, `NativeUiState`, `ImportProvenance`, `ImportWarning`.

### Preflight statuses

`preflight_at` is read-only and returns one of:

| Status                               | Meaning                                                                                    |
| ------------------------------------ | ------------------------------------------------------------------------------------------ |
| `CleanInstall`                       | Neither state nor export exists; safe fresh defaults.                                      |
| `ImportReady { .. }`                 | Valid export is new enough to apply.                                                       |
| `NativeStateOnly { .. }`             | Valid native state exists; no export path.                                                 |
| `StaleExport { reason, .. }`         | Valid export is `AlreadyImported`, older (`NativeStateNewer`) or equal (`EqualTimestamp`). |
| `BadExport(BadExportReason)`         | Export exists but is invalid/unreadable/too large/foreign origin/etc.                      |
| `NativeStateError(NativeStateError)` | Native state exists but is corrupt/unsupported/unreadable.                                 |
| `Interrupted(InterruptionInfo)`      | An unfinished journal is present; recovery is needed.                                      |

`ImportWarning` values are attached to `ImportReady` and successful imports for
dropped/corrupt allowlisted values.

### Import statuses and outcomes

`import(now_ms)`/`import_now()` returns `ImportOutcome { status, preferences,
updated_at_ms, import, interruption, warnings, ignored_entries }`:

- `CleanInstall`: no state, no export; defaults returned, no state file written.
- `Imported { report }`: export applied atomically and verified.
- `NativeStateOnly { .. }`: valid native state preserved (e.g. export absent).
- `StaleExport { reason, .. }`: valid native state preserved; **strictly newer**
  export timestamps are required to replace native state unless the exact export
  fingerprint was already imported.
- `BadExport(reason)`: nothing modified; existing native preferences returned
  (or defaults if fresh, while still reporting BadExport rather than CleanInstall).

`BridgeError` is reserved for failures that prevent the operation: corrupt /
unsupported native state (`NativeState(NativeStateError)`), I/O/verification
failures, unrecoverable interruption, or invalid configuration.

### Atomic writes and interruption recovery

All writes are same-directory temp file + flush + `sync_all` + atomic replace
(+ directory sync on Unix) and read-back verification.

For imports and native saves, a sibling `<state>.journal.json` is written
before replacing state, and the previous valid state is rotated to
`<state>.bak.json`. The journal is removed last. On interruption:

1. Preflight reports `Interrupted(InterruptionInfo)` (never CleanInstall).
2. The next import/save resolves it before continuing and reports the resolution
   in `ImportOutcome::interruption` (or transparently for save/update):
   - current state matches journal target -> `CompletedCommittedWrite`;
   - old state still valid -> `RolledBackUncommittedWrite`;
   - state missing/corrupt with valid backup -> `RestoredBackup`;
   - unreadable journal with valid state -> `DiscardedInvalidJournal`;
   - missing previous state and missing/invalid backup when the journal says a
     previous state existed -> `InterruptionUnrecoverable` (never fresh).

Repeated imports are idempotent: the same export bytes report
`StaleExport { reason: AlreadyImported }` and leave state bytes untouched.

### Installer-side caller sequence

The installer-only `commandeer-preflight` helper is the only component that
reads the legacy WebView2 profile. The installer runs it **before stopping the
old app, staging/replacing files or writing registry keys**, only when a legacy
installation is detected:

1. Pass explicit synthetic or real profile paths and the exact own origin.
2. Call `preflight_at` before touching native hotkeys/state.
3. Treat `BadExport`, `NativeStateError` and `Interrupted` explicitly; route
   `Interrupted` to import/recovery (or retry once writers are stopped), and
   block cutover rather than silently defaulting on bad/corrupt data.
4. Call `import(now_ms)` when `ImportReady`, or when recovering an interruption.
5. Verify the resulting native state via `load_native` and only then mark the
   import complete in installer state.

Native runtime code can use `load_native`, `update_native` and `save_native`
for subsequent durable changes. It should finish any interrupted import before
serving UI state.

### Production startup ownership and failure behavior

The GPUI executable never links or runs the preflight/WebView2 extractor. Its
production profile is selected only for an optimized release build compiled
with the `production-profile` feature (or an explicit
`COMMANDEER_PROFILE_ROOT` isolated profile); debug/test builds stay on the
preview profile. On every production start it mirrors the reference startup
order: copy-only legacy identifier migration, legacy seeded-script cleanup,
config/store load, then `PreferenceBridge::import` against the existing
`webview-prefs-export-v1.json` and `ui-state-v1.json` in
`%APPDATA%\dev.commandeer`.

Exactly who does what:

- **Installer before replacing files:** extracts the quiescent legacy WebView2
  Local Storage via the preflight helper, atomically publishes the raw export,
  imports it into native state, and verifies the result. Any failure (missing
  WebView2 runtime, old app still running/locked profile, damaged export,
  corrupt native state, unrecoverable interrupted journal) exits nonzero so
  the installer aborts with the old app, files, registry and legacy data
  untouched and usable. A stale export is preserved while newer native state
  wins.
- **App first launch / later starts:** imports the existing export or native
  state without ever reading WebView2 or modifying the export/legacy source. If
  the export is damaged, stale, or the native state/interruption cannot be
  recovered, the app still starts with the preserved native state or usable
  defaults, logs only the category/reason (never preference contents), and
  retries the import on a later start. A strictly newer native state is never
  overwritten by an older export; an interrupted journal is recovered before
  serving UI state.

## Tests

```sh
cargo test --manifest-path native/crates/preferences/Cargo.toml
cargo clippy --manifest-path native/crates/preferences/Cargo.toml --all-targets -- -D warnings
```

The suite covers clean install, full allowlisted import, untrusted/secret data
ignoring, known-only confirmation suppression, legacy/current frecency and the
200-entry bound, stale/newer export decisions, all bad-export categories,
corrupt/unsupported native state preservation, limits, native round-trips,
untrusted/oversized value rejection, and
journal/backup/commit/rollback/failed atomic replace interruptions. All profiles
are temporary synthetic directories.

## Remaining bridge risks and boundaries

- **Exporter is installer-only.** `commandeer-preflight` snapshots the
  app-owned legacy WebView2 profile and writes this format before installer
  cutover; the app runtime only consumes an existing export/native state.
  Users who bypass the installer (or install without the helper) keep their
  untouched legacy profile but are not migrated automatically and start with
  native defaults.
- **Origin must be exact.** Tauri origin spelling differs with protocol scheme
  and platform; the caller must inject the exact installed origin. A mismatch
  is rejected as `ForeignOrigin`.
- **Freshness is timestamp-based.** Staleness compares `exportedAtMs` with
  native `updatedAtMs`; clock rollback/skew can classify an export stale. The
  content fingerprint is FNV-1a for idempotence/journal verification, not a
  security signature — the export file is local trusted input from the
  own-origin helper, and all untrusted fields are allowlisted/sanitized
  regardless.
- **Single-writer expectation.** Serialization locks are in-process per state
  path, matching the plan's "stop all writers first". Cross-process locking and
  installer rollback orchestration are the installer's responsibility.
- **Known confirmation keys are fixed to the live reference.** Only
  `clear-clipboard-history`, `delete-note` and `delete-quicklink` are accepted;
  adding a key in a future reference requires updating this list. Unknown keys
  are intentionally ignored, never enabled.
- **Excluded data.** Script/app caches, usage quota/poll state, query text,
  search paths, chat/assistant credentials and clipboard contents are not part
  of this bridge; allowlisted unsafe/corrupt values are dropped instead of
  copied into native state.
- **Backup is last-good state, not an archive.** Only one `.bak.json` is kept;
  recovery only restores it when an interrupted journal proves a write was in
  flight. Corrupt state without a journal is reported, not overwritten.

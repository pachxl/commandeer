# Commandeer native Windows GPUI build

This directory is the Windows-only native port of Commandeer: a resident GPUI
palette backed by GPUI-free crates for parsing, providers, orchestration,
Windows services, storage, usage panels, updates, and preferences. The Tauri
reference remains under `src/` and `src-tauri/`; Linux, macOS and Onix are out of
scope. The migration status and per-command evidence live in
[`docs/windows-gpui-ledger.md`](../docs/windows-gpui-ledger.md).

## Layout

- `src/` — binaries and GPUI composition root: palette views/controllers,
  screenshot capture overlay, mixer, usage panels, hotkeys, tray, shell and
  Windows autostart adapters.
- `crates/core` — pure palette state reducer, @-mode parsing, ranking/frecency,
  and JavaScript-compatible string helpers.
- `crates/providers` — command/step providers, action panel entries and typed
  host requests.
- `crates/engine` — orchestration, catalog loading, provider searches, inline
  script polling, async operation lanes and view-model projection.
- `crates/services`, `crates/files`, `crates/windows`, `crates/runtime`,
  `crates/preferences`, `crates/tools`, `crates/usage`, `crates/update` —
  extracted Windows-facing services and pure tool logic.
- `crates/preflight` — standalone installer-only migration helper with its own
  lockfile and workspace; never linked into the app.
- `assets/`, `fixtures/`, `examples/` — shared theme/icon assets, synthetic
  golden fixtures and examples.
- `bench/` — synthetic parity harness scenarios/comparer (requires an interactive
  desktop; see `bench/README.md`).
- `packaging/` — NSIS package definition, build and offline validation scripts;
  see `packaging/README.md`.

## Development and checks

Build or test from `native/`, using the default `native/target` directory. Do
not point worktrees at a shared `CARGO_TARGET_DIR` for recorded evidence.

```powershell
bun install                         # repository root, installs JS deps
cd native
$env:CARGO_INCREMENTAL = "0"
$env:CARGO_PROFILE_DEV_DEBUG = "0"
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

Debug/test builds always use the disposable preview profile under
`%TEMP%\commandeer-gpui-preview` unless `COMMANDEER_PROFILE_ROOT` selects an
isolated profile. The real profile requires an optimized build with
`--features production-profile`, which packaging supplies.

The visual/behavioural parity harness and its dry-run checks are documented in
`bench/README.md`. The release view-model benchmark is:

```powershell
cargo test --manifest-path native/Cargo.toml -p commandeer-engine --release -- --ignored --nocapture bench_view_model_5000_commands_p95
```

The synthetic keystroke-to-provider-result and keystroke-to-indexed-file-result
before/after benchmark (no profile, browser data, clipboard, Everything or
process enumeration) is:

```powershell
cargo test --manifest-path native/Cargo.toml -p commandeer-engine --release -- --ignored --nocapture bench_search_latency_before_after
```

The search-quality report (synthetic corpus, tuning and holdout sets, no profile)
and the 100,000-path file index benchmark are:

```powershell
cargo test --manifest-path native/Cargo.toml --locked -p commandeer-engine --release --test search_quality -- --include-ignored --nocapture
cargo test --manifest-path native/Cargo.toml --locked -p commandeer-files --release --lib -- --ignored --nocapture --test-threads=1
```

Tune ranking on `tuning.json` only. Keep `holdout.json` for the final check.

## Packaging

`packaging/build.ps1 -BuildNative` builds the `production-profile` executable
with `COMMANDEER_RELEASE_VERSION`, verifies embedded version/profile metadata,
and compiles the NSIS installer without executing it. A real package requires an
explicit `-Version` (or `RELEASE_VERSION`/numeric tag), an x64 preflight helper
built from `crates/preflight` (for example with `--release --target-dir
native/target`), and `makensis.exe` via `-MakensisPath` or discovery. Offline
packaging checks run with:

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File native\packaging\validate.ps1
```

Never run an installer or point packaging tests at the production profile;
install, upgrade, rollback and uninstall rehearsals require a disposable
Windows profile or VM. See `packaging/README.md` and `crates/preflight/README.md`.

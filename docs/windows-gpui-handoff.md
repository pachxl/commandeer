# GPUI port: state and next steps

Written 2026-12-19 so that any agent or contributor can continue the port
without the earlier conversation. Evidence for each feature is in the
[migration ledger](windows-gpui-ledger.md). Delete this page when the port ships.

## Rules from the owner

- Work only on `codex/gpui-migration`. Never touch `main`: a push there
  releases the Tauri app.
- Full Windows port in Rust and GPUI: same features, data, look and feel,
  faster where possible. Linux, macOS and the Onix style are retired for now.
- A build that drops keystrokes, loses focus, changes what Enter launches or
  looks worse than the Tauri app fails the brief.
- Do not chase tiny pixel differences. A visual redesign follows the port, so
  keep styling centralised.
- The Tauri source in `src/` and `src-tauri/` stays as the working reference
  until the port ships.
- Never read or write the real Commandeer profile, and never run an installer
  on the owner's PC without asking.
- `Commandeer-handoff.zip` in the repository root is the original brief. It
  stays uncommitted, and the Stop hook's reminder about it can be ignored.
- Roles: DeepSeek Flash implements and writes tests, Claude orchestrates and
  reviews. Every large part gets an independent review.

## Done

Every part of the port is merged: core search and commands, data migration,
Windows services, hotkeys, tray, residents, updater, single instance, installer
with rollback, every Default view, volume mixer, usage panels, the palette and
its engine, the screenshot overlay and the visual parity harness.

## In progress

- The branch from the task "Fix capture, window drag and installer review
  findings", based on `df5e689`: eleven fixes from the second review.
  `git worktree list` shows its worktree. Merge it with `git merge --no-ff`, then
  apply `window_frame::use_borderless_popup` to every other PopUp window. GPUI
  creates them with a hidden caption that takes 8 px from the left, right and
  bottom of the client area.
- The independent review of the palette, the engine, and the preflight files
  `extractor.rs`, `profile.rs` and `webview2.rs`.

## Next

1. Fix what the palette review finds.
2. First keystrokes: with no delay after the hotkey, 22 of 25 synthetic runs
   kept every key against 25 of 25 in the Tauri app. Fix this or show that the
   final palette no longer has it.
3. Side-by-side run with `native/bench/windows-parity.ps1`. It needs about 30
   minutes with Commandeer closed and the PC left alone, so ask the owner.
4. Live checks that tests cannot cover: clipboard history, Explorer and
   Everything search, audio, monitor brightness, tray, transparency, mixed DPI
   and the screenshot overlay.
5. Real install, upgrade from the Tauri version, rollback and update in a spare
   Windows profile or virtual machine. Ask the owner first.
6. Update the ledger rows and the subsystem docs, then remove merged worktrees
   and their branches.
7. Ship only when the owner says so. The change that ships the first native
   release must also stop the Tauri release workflow.

## Checking a merge

The workers share one Cargo target directory, which can mix crates from
different worktrees. Verify in the main checkout with its own target directory:

```bash
cd native
unset CARGO_TARGET_DIR
export CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
(cd crates/preflight && cargo test)
powershell -File packaging/validate.ps1
```

The last full run, at the palette merge, had 690 passing tests. The C: drive has only
about 8 GB free, so avoid release builds and extra target directories.

## Keeping this document current

Update the lists above whenever a worker branch is merged or a step finishes.

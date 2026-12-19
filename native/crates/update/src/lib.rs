//! Native signed-update core for Commandeer (Windows x64 NSIS, Tauri manifest
//! compatible).
//!
//! This crate ports the testable contracts of the live Tauri updater
//! (`src-tauri/src/commands/updater.rs`, `.github/scripts/atomic-release.mjs`
//! and `src-tauri/tauri.conf.json`):
//!
//! - [`manifest`]: Tauri-compatible `latest.json` parsing, strict SemVer
//!   ordering, and Windows target selection (`windows-x86_64-nsis`, then
//!   `windows-x86_64`). The complete nine-key platform map remains preserved.
//! - [`verify`]: exact Tauri base64/minisign key and `.sig` encoding using the
//!   established `minisign-verify` crate and the published repository key.
//! - [`policy`]: installed-package-only gate plus the 30-second initial and
//!   six-hour repeat schedule with per-cycle `auto_update` opt-out.
//! - [`stage`]: temp-path atomic staging, stale-temp recovery, corrupt staged
//!   file discard, and cleanup of already-applied installers.
//! - [`handoff`]: checked Windows NSIS handoff arguments (`/P`, `/R`, `/UPDATE`,
//!   `/ARGS`) with Tauri's current-executable argument escaping.
//! - [`flow`]: one check-and-install pass with explicit injected network
//!   (`UpdateSource`) and installer-execution (`InstallerLauncher`) boundaries.
//!
//! No production network request, registry access, process launch, installer
//! execution, restart or global OS mutation happens in this crate. Tests use
//! synthetic development fixtures only; production network and OS adapters are
//! subsequent composition-root integration.

pub mod flow;
pub mod handoff;
#[cfg(feature = "http")]
pub mod http;
pub mod manifest;
pub mod policy;
pub mod stage;
pub mod verify;

#[cfg(test)]
mod test_support;

pub use flow::{UpdateError, UpdateRequest, UpdateResult, UpdateSource, check_and_install};
pub use handoff::{
    HandoffError, InstallerHandoff, InstallerLauncher, MAX_WINDOWS_COMMAND_LINE, NsisInstallMode,
    build_nsis_handoff, escape_nsis_arg,
};
#[cfg(feature = "http")]
pub use http::HttpUpdateSource;
pub use manifest::{
    ManifestError, PlatformAsset, ReleaseManifest, TARGET_WINDOWS, TARGET_WINDOWS_NSIS,
    UPDATE_ENDPOINT, UpdateCandidate, WINDOWS_TARGETS,
};
pub use policy::{
    CHECK_INTERVAL, CycleOutcome, INITIAL_CHECK_DELAY, LoopStep, PlatformKind, UpdateSchedule,
    auto_update_enabled, packaged_path,
};
pub use stage::{StageError, StagedInstaller, StagedRecovery, Staging};
pub use verify::{PUBLIC_KEY, SignatureVerifier, VerifyError, verify_signature};

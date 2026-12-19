//! One signed-update check-and-install pass with explicit injected boundaries.
//!
//! Network access (`UpdateSource`) and installer execution (`InstallerLauncher`)
//! are injected by the composition root, so this crate performs no production
//! network, registry or process calls and tests remain synthetic/world-isolated.

use std::fmt;
use std::path::Path;

use semver::Version;
use url::Url;

use crate::handoff::{HandoffError, InstallerLauncher, NsisInstallMode, build_nsis_handoff};
use crate::manifest::{ManifestError, ReleaseManifest, UPDATE_ENDPOINT};
use crate::policy::{PlatformKind, packaged_path};
use crate::stage::{StageError, StagedInstaller, StagedRecovery, Staging};
use crate::verify::{PUBLIC_KEY, SignatureVerifier, VerifyError};

/// Injected network boundary. A production adapter (HTTPS GitHub fetch/download)
/// is subsequent composition-root integration; tests implement this with
/// synthetic fixtures.
pub trait UpdateSource {
    /// Fetch raw `latest.json` bytes from the configured endpoint.
    fn fetch_manifest(&mut self, endpoint: &str) -> Result<Vec<u8>, String>;
    /// Download the selected installer bytes from the manifest URL.
    fn download(&mut self, url: &Url) -> Result<Vec<u8>, String>;
}

/// Inputs for one update pass. Defaults match the live `tauri.conf.json`
/// updater configuration (`passive` install mode, repository endpoint and
/// public key, no extra installer args).
#[derive(Debug, Clone)]
pub struct UpdateRequest<'a> {
    pub current_version: &'a Version,
    pub executable: &'a Path,
    /// Running application arguments excluding `argv[0]`, forwarded to the
    /// installer after Tauri's NSIS escaping.
    pub app_args: &'a [String],
    /// Configuration-supplied raw installer args (Tauri `installerArgs`).
    pub extra_installer_args: &'a [String],
    pub install_mode: NsisInstallMode,
    pub endpoint: &'a str,
    /// Tauri-encoded minisign public key (standard base64 of the key file text).
    pub pubkey: &'a str,
}

impl<'a> UpdateRequest<'a> {
    pub fn new(current_version: &'a Version, executable: &'a Path) -> Self {
        Self {
            current_version,
            executable,
            app_args: &[],
            extra_installer_args: &[],
            install_mode: NsisInstallMode::Passive,
            endpoint: UPDATE_ENDPOINT,
            pubkey: PUBLIC_KEY,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateResult {
    UpToDate,
    Installed {
        version: Version,
        staged: StagedInstaller,
    },
}

#[derive(Debug)]
pub enum UpdateError {
    NotPackagedInstall,
    Transport {
        stage: &'static str,
        message: String,
    },
    Manifest(ManifestError),
    Verify(VerifyError),
    Stage(StageError),
    Handoff(HandoffError),
    Launch(String),
}

impl fmt::Display for UpdateError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotPackagedInstall => {
                write!(
                    formatter,
                    "automatic updates are disabled outside an installed package"
                )
            }
            Self::Transport { stage, message } => {
                write!(formatter, "update {stage} request failed: {message}")
            }
            Self::Manifest(error) => write!(formatter, "invalid update manifest: {error}"),
            Self::Verify(error) => write!(formatter, "update verification failed: {error}"),
            Self::Stage(error) => write!(formatter, "could not stage update: {error}"),
            Self::Handoff(error) => write!(formatter, "could not build installer handoff: {error}"),
            Self::Launch(message) => {
                write!(formatter, "could not launch update installer: {message}")
            }
        }
    }
}

impl std::error::Error for UpdateError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Manifest(error) => Some(error),
            Self::Verify(error) => Some(error),
            Self::Stage(error) => Some(error),
            Self::Handoff(error) => Some(error),
            Self::NotPackagedInstall | Self::Transport { .. } | Self::Launch(_) => None,
        }
    }
}

impl From<ManifestError> for UpdateError {
    fn from(error: ManifestError) -> Self {
        Self::Manifest(error)
    }
}

impl From<VerifyError> for UpdateError {
    fn from(error: VerifyError) -> Self {
        Self::Verify(error)
    }
}

impl From<StageError> for UpdateError {
    fn from(error: StageError) -> Self {
        Self::Stage(error)
    }
}

impl From<HandoffError> for UpdateError {
    fn from(error: HandoffError) -> Self {
        Self::Handoff(error)
    }
}

/// Perform one update pass:
///
/// 1. enforce the installed-package-only policy;
/// 2. decode the embedded/injected Tauri public key;
/// 3. best-effort clean already-applied staged installers;
/// 4. fetch and parse `latest.json`, returning `UpToDate` unless strictly newer;
/// 5. select `windows-x86_64-nsis`, then `windows-x86_64`;
/// 6. reuse a re-verified staged installer for that version when present
///    (recovery/retry without network), otherwise download, verify the exact
///    minisign signature and atomically stage the bytes;
/// 7. build checked NSIS handoff arguments and invoke the injected launcher.
///
/// A launch failure returns the error but leaves the verified staged installer
/// in place so the next cycle can retry the handoff without re-downloading.
/// A corrupt staged installer is removed and never handed to the launcher.
pub fn check_and_install(
    source: &mut dyn UpdateSource,
    staging: &Staging,
    launcher: &mut dyn InstallerLauncher,
    request: &UpdateRequest<'_>,
) -> Result<UpdateResult, UpdateError> {
    let executable = request.executable.to_string_lossy();
    if !packaged_path(PlatformKind::Windows, &executable, false) {
        return Err(UpdateError::NotPackagedInstall);
    }

    let verifier = SignatureVerifier::from_tauri_base64(request.pubkey)?;
    // Cleanup is best-effort: stale files must not block a fresh update check.
    let _ = staging.cleanup_applied(request.current_version);

    let manifest_bytes =
        source
            .fetch_manifest(request.endpoint)
            .map_err(|message| UpdateError::Transport {
                stage: "manifest",
                message,
            })?;
    let manifest = ReleaseManifest::parse(&manifest_bytes)?;
    let Some(candidate) = manifest.candidate(request.current_version)? else {
        return Ok(UpdateResult::UpToDate);
    };

    let staged = match staging.recover(&candidate.version, &candidate.signature, &verifier)? {
        StagedRecovery::Reused(staged) => staged,
        StagedRecovery::None | StagedRecovery::DiscardedCorrupt => {
            let bytes =
                source
                    .download(&candidate.url)
                    .map_err(|message| UpdateError::Transport {
                        stage: "installer",
                        message,
                    })?;
            verifier.verify(&bytes, &candidate.signature)?;
            staging.stage(&candidate.version, &bytes)?
        }
    };

    let handoff = build_nsis_handoff(
        &staged.path,
        request.install_mode,
        request.app_args,
        request.extra_installer_args,
    )?;
    launcher.launch(&handoff).map_err(UpdateError::Launch)?;

    Ok(UpdateResult::Installed {
        version: candidate.version,
        staged,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::handoff::InstallerHandoff;
    use crate::manifest::TARGET_WINDOWS;
    use crate::policy::{CHECK_INTERVAL, INITIAL_CHECK_DELAY};
    use crate::test_support::{
        PAYLOAD, TEST_INSTALLER_URL, TEST_MANIFEST_ENDPOINT, fixture_manifest_bytes,
        fixture_pubkey, fixture_signature, nine_key_manifest_bytes,
    };
    use serde_json::json;
    use std::fs;
    use std::path::PathBuf;
    use std::time::Duration;

    fn windows_exe() -> &'static Path {
        Path::new(r"C:\Program Files\Commandeer\commandeer.exe")
    }

    fn version(text: &str) -> Version {
        Version::parse(text).unwrap()
    }

    fn request<'a>(
        current: &'a Version,
        executable: &'a Path,
        pubkey: &'a str,
    ) -> UpdateRequest<'a> {
        let mut request = UpdateRequest::new(current, executable);
        request.endpoint = TEST_MANIFEST_ENDPOINT;
        request.pubkey = pubkey;
        request
    }

    struct FakeSource {
        manifest: Result<Vec<u8>, String>,
        package: Result<Vec<u8>, String>,
        manifest_fetches: usize,
        downloads: Vec<Url>,
    }

    impl FakeSource {
        fn new(manifest: Vec<u8>, package: Vec<u8>) -> Self {
            Self {
                manifest: Ok(manifest),
                package: Ok(package),
                manifest_fetches: 0,
                downloads: Vec::new(),
            }
        }
    }

    impl UpdateSource for FakeSource {
        fn fetch_manifest(&mut self, _endpoint: &str) -> Result<Vec<u8>, String> {
            self.manifest_fetches += 1;
            self.manifest.clone()
        }

        fn download(&mut self, url: &Url) -> Result<Vec<u8>, String> {
            self.downloads.push(url.clone());
            self.package.clone()
        }
    }

    #[derive(Default)]
    struct FakeLauncher {
        failures_remaining: usize,
        handoffs: Vec<InstallerHandoff>,
    }

    impl InstallerLauncher for FakeLauncher {
        fn launch(&mut self, handoff: &InstallerHandoff) -> Result<(), String> {
            self.handoffs.push(handoff.clone());
            if self.failures_remaining > 0 {
                self.failures_remaining -= 1;
                Err("synthetic launch failure".to_string())
            } else {
                Ok(())
            }
        }
    }

    #[test]
    fn request_defaults_match_live_tauri_configuration() {
        let current = version("1.0.0");
        let request = UpdateRequest::new(&current, windows_exe());
        assert_eq!(request.endpoint, UPDATE_ENDPOINT);
        assert_eq!(request.pubkey, PUBLIC_KEY);
        assert_eq!(request.install_mode, NsisInstallMode::Passive);
        assert!(request.app_args.is_empty());
        assert!(request.extra_installer_args.is_empty());
    }

    #[test]
    fn installs_newer_signed_update_with_checked_passive_handoff() {
        let pubkey = fixture_pubkey();
        let signature = fixture_signature();
        let manifest = nine_key_manifest_bytes(
            "1.2.3",
            TEST_INSTALLER_URL,
            "https://example.test/generic",
            &signature,
        );
        let mut source = FakeSource::new(manifest, PAYLOAD.to_vec());
        let dir = tempfile::tempdir().unwrap();
        let staging = Staging::new(dir.path().join("updates"));
        let mut launcher = FakeLauncher::default();
        let current = version("1.0.0");
        let app_args = vec![
            "--flag".to_string(),
            "some space".to_string(),
            "/P".to_string(),
            r"C:\my dir\".to_string(),
        ];
        let extra_args = vec!["/custom".to_string()];
        let mut request = request(&current, windows_exe(), &pubkey);
        request.app_args = &app_args;
        request.extra_installer_args = &extra_args;

        let result = check_and_install(&mut source, &staging, &mut launcher, &request).unwrap();
        let expected_path = staging.installer_path(&version("1.2.3"));
        assert_eq!(
            result,
            UpdateResult::Installed {
                version: version("1.2.3"),
                staged: StagedInstaller {
                    version: version("1.2.3"),
                    path: expected_path.clone(),
                },
            }
        );
        assert_eq!(fs::read(&expected_path).unwrap(), PAYLOAD);
        assert_eq!(source.manifest_fetches, 1);
        assert_eq!(
            source.downloads,
            vec![Url::parse(TEST_INSTALLER_URL).unwrap()]
        );

        assert_eq!(launcher.handoffs.len(), 1);
        let handoff = &launcher.handoffs[0];
        assert_eq!(handoff.program, expected_path);
        assert_eq!(
            handoff.arguments,
            vec![
                "/P",
                "/R",
                "/UPDATE",
                "/ARGS",
                "--flag",
                "\"some space\"",
                "\"/P\"",
                r#""C:\my dir\\""#,
                "/custom",
            ]
        );
        assert_eq!(handoff.command_line(), handoff.arguments.join(" "));

        let entries: Vec<_> = fs::read_dir(staging.dir())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(entries.len(), 1);
    }

    #[test]
    fn up_to_date_does_not_download_or_launch() {
        let pubkey = fixture_pubkey();
        let signature = fixture_signature();
        let manifest = nine_key_manifest_bytes(
            "1.0.0",
            TEST_INSTALLER_URL,
            "https://example.test/generic",
            &signature,
        );
        let mut source = FakeSource::new(manifest, PAYLOAD.to_vec());
        source.package = Err("must not download".to_string());
        let dir = tempfile::tempdir().unwrap();
        let staging = Staging::new(dir.path().join("updates"));
        let mut launcher = FakeLauncher::default();
        let current = version("1.0.0");
        let request = request(&current, windows_exe(), &pubkey);

        let result = check_and_install(&mut source, &staging, &mut launcher, &request).unwrap();
        assert_eq!(result, UpdateResult::UpToDate);
        assert_eq!(source.manifest_fetches, 1);
        assert!(source.downloads.is_empty());
        assert!(launcher.handoffs.is_empty());
    }

    #[test]
    fn launch_failure_retains_verified_staging_and_retries_without_redownload() {
        let pubkey = fixture_pubkey();
        let signature = fixture_signature();
        let manifest = nine_key_manifest_bytes(
            "1.2.3",
            TEST_INSTALLER_URL,
            "https://example.test/generic",
            &signature,
        );
        let mut source = FakeSource::new(manifest, PAYLOAD.to_vec());
        let dir = tempfile::tempdir().unwrap();
        let staging = Staging::new(dir.path().join("updates"));
        let mut launcher = FakeLauncher {
            failures_remaining: 1,
            handoffs: Vec::new(),
        };
        let current = version("1.0.0");
        let request = request(&current, windows_exe(), &pubkey);

        let error = check_and_install(&mut source, &staging, &mut launcher, &request).unwrap_err();
        assert!(
            matches!(error, UpdateError::Launch(ref message) if message == "synthetic launch failure")
        );
        let staged_path = staging.installer_path(&version("1.2.3"));
        assert_eq!(fs::read(&staged_path).unwrap(), PAYLOAD);
        assert_eq!(source.downloads.len(), 1);
        assert_eq!(launcher.handoffs.len(), 1);

        let retried = check_and_install(&mut source, &staging, &mut launcher, &request).unwrap();
        assert!(matches!(
            retried,
            UpdateResult::Installed { version: ref installed, .. } if *installed == version("1.2.3")
        ));
        assert_eq!(source.manifest_fetches, 2);
        assert_eq!(
            source.downloads.len(),
            1,
            "retry must reuse the verified staged installer"
        );
        assert_eq!(launcher.handoffs.len(), 2);
        assert_eq!(fs::read(&staged_path).unwrap(), PAYLOAD);
    }

    #[test]
    fn corrupt_staged_file_is_discarded_and_replaced_by_verified_download() {
        let pubkey = fixture_pubkey();
        let signature = fixture_signature();
        let manifest = nine_key_manifest_bytes(
            "1.2.3",
            TEST_INSTALLER_URL,
            "https://example.test/generic",
            &signature,
        );
        let mut source = FakeSource::new(manifest, PAYLOAD.to_vec());
        let dir = tempfile::tempdir().unwrap();
        let staging = Staging::new(dir.path().join("updates"));
        fs::create_dir_all(staging.dir()).unwrap();
        let staged_path = staging.installer_path(&version("1.2.3"));
        fs::write(&staged_path, b"corrupt").unwrap();
        let mut launcher = FakeLauncher::default();
        let current = version("1.0.0");
        let request = request(&current, windows_exe(), &pubkey);

        let result = check_and_install(&mut source, &staging, &mut launcher, &request).unwrap();
        assert!(matches!(result, UpdateResult::Installed { .. }));
        assert_eq!(source.downloads.len(), 1);
        assert_eq!(fs::read(&staged_path).unwrap(), PAYLOAD);
        assert_eq!(launcher.handoffs.len(), 1);
    }

    #[test]
    fn corrupt_staged_file_is_removed_when_redownload_fails() {
        let pubkey = fixture_pubkey();
        let signature = fixture_signature();
        let manifest = nine_key_manifest_bytes(
            "1.2.3",
            TEST_INSTALLER_URL,
            "https://example.test/generic",
            &signature,
        );
        let mut source = FakeSource::new(manifest, PAYLOAD.to_vec());
        source.package = Err("synthetic offline".to_string());
        let dir = tempfile::tempdir().unwrap();
        let staging = Staging::new(dir.path().join("updates"));
        fs::create_dir_all(staging.dir()).unwrap();
        let staged_path = staging.installer_path(&version("1.2.3"));
        fs::write(&staged_path, b"corrupt").unwrap();
        let mut launcher = FakeLauncher::default();
        let current = version("1.0.0");
        let request = request(&current, windows_exe(), &pubkey);

        let error = check_and_install(&mut source, &staging, &mut launcher, &request).unwrap_err();
        assert!(matches!(
            error,
            UpdateError::Transport { stage: "installer", ref message } if message == "synthetic offline"
        ));
        assert!(!staged_path.exists());
        assert_eq!(source.downloads.len(), 1);
        assert!(launcher.handoffs.is_empty());
    }

    #[test]
    fn invalid_signature_is_rejected_before_staging_or_launch() {
        let pubkey = fixture_pubkey();
        let signature = fixture_signature();
        let manifest = nine_key_manifest_bytes(
            "1.2.3",
            TEST_INSTALLER_URL,
            "https://example.test/generic",
            &signature,
        );
        let mut source = FakeSource::new(manifest, b"Test".to_vec());
        let dir = tempfile::tempdir().unwrap();
        let staging = Staging::new(dir.path().join("updates"));
        let mut launcher = FakeLauncher::default();
        let current = version("1.0.0");
        let request = request(&current, windows_exe(), &pubkey);

        let error = check_and_install(&mut source, &staging, &mut launcher, &request).unwrap_err();
        assert!(matches!(
            error,
            UpdateError::Verify(VerifyError::SignatureRejected(_))
        ));
        assert!(!staging.installer_path(&version("1.2.3")).exists());
        assert!(launcher.handoffs.is_empty());
    }

    #[test]
    fn non_packaged_binary_is_rejected_before_network() {
        let pubkey = fixture_pubkey();
        let signature = fixture_signature();
        let manifest = nine_key_manifest_bytes(
            "1.2.3",
            TEST_INSTALLER_URL,
            "https://example.test/generic",
            &signature,
        );
        let mut source = FakeSource::new(manifest, PAYLOAD.to_vec());
        let dir = tempfile::tempdir().unwrap();
        let staging = Staging::new(dir.path().join("updates"));
        let mut launcher = FakeLauncher::default();
        let current = version("1.0.0");
        let raw_exe = Path::new(r"C:\repo\src-tauri\target\release\commandeer.exe");
        let request = request(&current, raw_exe, &pubkey);

        let error = check_and_install(&mut source, &staging, &mut launcher, &request).unwrap_err();
        assert!(matches!(error, UpdateError::NotPackagedInstall));
        assert_eq!(source.manifest_fetches, 0);
        assert!(source.downloads.is_empty());
        assert!(launcher.handoffs.is_empty());
    }

    #[test]
    fn falls_back_to_generic_windows_target_end_to_end() {
        let pubkey = fixture_pubkey();
        let signature = fixture_signature();
        let manifest = fixture_manifest_bytes(
            "1.2.3",
            json!({
                TARGET_WINDOWS: {
                    "url": TEST_INSTALLER_URL,
                    "signature": signature,
                }
            }),
        );
        let mut source = FakeSource::new(manifest, PAYLOAD.to_vec());
        let dir = tempfile::tempdir().unwrap();
        let staging = Staging::new(dir.path().join("updates"));
        let mut launcher = FakeLauncher::default();
        let current = version("1.0.0");
        let request = request(&current, windows_exe(), &pubkey);

        let result = check_and_install(&mut source, &staging, &mut launcher, &request).unwrap();
        assert!(matches!(result, UpdateResult::Installed { .. }));
        assert_eq!(
            source.downloads,
            vec![Url::parse(TEST_INSTALLER_URL).unwrap()]
        );
    }

    #[test]
    fn manifest_without_windows_target_fails_before_download() {
        let pubkey = fixture_pubkey();
        let signature = fixture_signature();
        let manifest = fixture_manifest_bytes(
            "1.2.3",
            json!({
                "darwin-aarch64": {
                    "url": "https://example.test/commandeer-1.2.3-darwin-aarch64.app.tar.gz",
                    "signature": signature,
                }
            }),
        );
        let mut source = FakeSource::new(manifest, PAYLOAD.to_vec());
        let dir = tempfile::tempdir().unwrap();
        let staging = Staging::new(dir.path().join("updates"));
        let mut launcher = FakeLauncher::default();
        let current = version("1.0.0");
        let request = request(&current, windows_exe(), &pubkey);

        let error = check_and_install(&mut source, &staging, &mut launcher, &request).unwrap_err();
        assert!(matches!(
            error,
            UpdateError::Manifest(ManifestError::TargetNotFound)
        ));
        assert_eq!(source.manifest_fetches, 1);
        assert!(source.downloads.is_empty());
        assert!(launcher.handoffs.is_empty());
    }

    #[test]
    fn invalid_public_key_fails_before_network() {
        let pubkey = "not base64!".to_string();
        let dir = tempfile::tempdir().unwrap();
        let staging = Staging::new(dir.path().join("updates"));
        let mut source = FakeSource::new(Vec::new(), PAYLOAD.to_vec());
        let mut launcher = FakeLauncher::default();
        let current = version("1.0.0");
        let request = request(&current, windows_exe(), &pubkey);

        let error = check_and_install(&mut source, &staging, &mut launcher, &request).unwrap_err();
        assert!(matches!(
            error,
            UpdateError::Verify(VerifyError::InvalidKey(_))
        ));
        assert_eq!(source.manifest_fetches, 0);
        assert!(source.downloads.is_empty());
        assert!(launcher.handoffs.is_empty());
    }

    #[test]
    fn applied_staged_installer_and_stale_temps_are_cleaned_on_next_check() {
        let pubkey = fixture_pubkey();
        let signature = fixture_signature();
        let manifest = nine_key_manifest_bytes(
            "1.0.0",
            TEST_INSTALLER_URL,
            "https://example.test/generic",
            &signature,
        );
        let mut source = FakeSource::new(manifest, PAYLOAD.to_vec());
        let dir = tempfile::tempdir().unwrap();
        let staging = Staging::new(dir.path().join("updates"));
        let applied = staging.stage(&version("1.0.0"), PAYLOAD).unwrap();
        let stale: PathBuf = staging.dir().join(".commandeer-update-interrupted.tmp");
        fs::write(&stale, b"partial").unwrap();
        let mut launcher = FakeLauncher::default();
        let current = version("1.0.0");
        let request = request(&current, windows_exe(), &pubkey);

        let result = check_and_install(&mut source, &staging, &mut launcher, &request).unwrap();
        assert_eq!(result, UpdateResult::UpToDate);
        assert!(!applied.path.exists());
        assert!(!stale.exists());
    }

    #[test]
    fn schedule_delay_constants_are_thirty_seconds_and_six_hours() {
        assert_eq!(INITIAL_CHECK_DELAY, Duration::from_secs(30));
        assert_eq!(CHECK_INTERVAL, Duration::from_secs(6 * 60 * 60));
    }
}

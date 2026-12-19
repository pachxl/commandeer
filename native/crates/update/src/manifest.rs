//! Tauri-compatible release manifest parsing and target selection.
//!
//! `latest.json` published by `.github/scripts/atomic-release.mjs` contains a
//! complete nine-key platform map. The Windows x64 NSIS updater selects the
//! first present key in Tauri's existing order:
//! `windows-x86_64-nsis`, then `windows-x86_64`.

use std::collections::HashMap;
use std::fmt;

use semver::Version;
use serde::Deserialize;
use url::Url;

/// Existing published updater endpoint from `src-tauri/tauri.conf.json`.
pub const UPDATE_ENDPOINT: &str =
    "https://github.com/pachxl/commandeer/releases/latest/download/latest.json";

/// Windows NSIS-specific manifest key (preferred).
pub const TARGET_WINDOWS_NSIS: &str = "windows-x86_64-nsis";
/// Generic Windows x64 manifest key (fallback).
pub const TARGET_WINDOWS: &str = "windows-x86_64";
/// Tauri-compatible Windows selection order.
pub const WINDOWS_TARGETS: [&str; 2] = [TARGET_WINDOWS_NSIS, TARGET_WINDOWS];

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct PlatformAsset {
    pub url: Url,
    pub signature: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseManifest {
    pub version: Version,
    pub notes: Option<String>,
    pub pub_date: Option<String>,
    pub platforms: HashMap<String, PlatformAsset>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateCandidate {
    pub version: Version,
    pub notes: Option<String>,
    pub pub_date: Option<String>,
    pub target: &'static str,
    pub url: Url,
    pub signature: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ManifestError {
    InvalidJson(String),
    InvalidVersion { raw: String, message: String },
    TargetNotFound,
    InsecureUrl(String),
}

impl fmt::Display for ManifestError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidJson(message) => {
                write!(formatter, "invalid release manifest JSON: {message}")
            }
            Self::InvalidVersion { raw, message } => {
                write!(formatter, "invalid release version `{raw}`: {message}")
            }
            Self::TargetNotFound => write!(
                formatter,
                "update manifest has neither `{TARGET_WINDOWS_NSIS}` nor `{TARGET_WINDOWS}`"
            ),
            Self::InsecureUrl(url) => write!(formatter, "update URL must use https: {url}"),
        }
    }
}

impl std::error::Error for ManifestError {}

#[derive(Deserialize)]
struct RawManifest {
    #[serde(alias = "name")]
    version: String,
    #[serde(default)]
    notes: Option<String>,
    #[serde(default)]
    pub_date: Option<String>,
    platforms: HashMap<String, PlatformAsset>,
}

impl ReleaseManifest {
    /// Parse `latest.json` bytes. Unknown fields and the other platform keys
    /// are retained/accepted so full product release manifests stay compatible.
    pub fn parse(bytes: &[u8]) -> Result<Self, ManifestError> {
        let raw: RawManifest = serde_json::from_slice(bytes)
            .map_err(|error| ManifestError::InvalidJson(error.to_string()))?;
        let version = parse_version(&raw.version)?;
        Ok(Self {
            version,
            notes: raw.notes,
            pub_date: raw.pub_date,
            platforms: raw.platforms,
        })
    }

    /// Select the Windows NSIS asset using Tauri's existing fallback order.
    /// The selected download URL must use HTTPS.
    pub fn windows_nsis_asset(&self) -> Result<(&'static str, &PlatformAsset), ManifestError> {
        for target in WINDOWS_TARGETS {
            if let Some(asset) = self.platforms.get(target) {
                if asset.url.scheme() != "https" {
                    return Err(ManifestError::InsecureUrl(asset.url.to_string()));
                }
                return Ok((target, asset));
            }
        }
        Err(ManifestError::TargetNotFound)
    }

    /// Return an update candidate only when this manifest version is strictly
    /// newer than `current` under SemVer precedence.
    pub fn candidate(&self, current: &Version) -> Result<Option<UpdateCandidate>, ManifestError> {
        if self.version <= *current {
            return Ok(None);
        }
        let (target, asset) = self.windows_nsis_asset()?;
        Ok(Some(UpdateCandidate {
            version: self.version.clone(),
            notes: self.notes.clone(),
            pub_date: self.pub_date.clone(),
            target,
            url: asset.url.clone(),
            signature: asset.signature.clone(),
        }))
    }
}

/// Tauri trims leading lowercase `v` prefixes before SemVer parsing.
fn parse_version(raw: &str) -> Result<Version, ManifestError> {
    Version::parse(raw.trim_start_matches('v')).map_err(|error| ManifestError::InvalidVersion {
        raw: raw.to_string(),
        message: error.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    const SIGNATURE: &str = "synthetic-signature";
    const NSIS_URL: &str = "https://example.test/commandeer-1.2.3-windows-x64-setup.exe";
    const GENERIC_URL: &str = "https://example.test/commandeer-1.2.3-windows-x86_64.exe";

    const NINE_KEYS: [&str; 9] = [
        "darwin-aarch64",
        "darwin-aarch64-app",
        "darwin-x86_64",
        "darwin-x86_64-app",
        "linux-x86_64",
        "linux-x86_64-appimage",
        "linux-x86_64-deb",
        "windows-x86_64",
        "windows-x86_64-nsis",
    ];

    fn asset(url: &str, signature: &str) -> Value {
        json!({ "url": url, "signature": signature })
    }

    fn nine_key_manifest(version: &str, nsis_url: &str, generic_url: &str) -> Vec<u8> {
        let mut platforms = serde_json::Map::new();
        for key in NINE_KEYS {
            let url = match key {
                TARGET_WINDOWS_NSIS => nsis_url,
                TARGET_WINDOWS => generic_url,
                _ => "https://example.test/other",
            };
            platforms.insert(key.to_string(), asset(url, SIGNATURE));
        }
        serde_json::to_vec(&json!({
            "version": version,
            "notes": "Synthetic release notes",
            "pub_date": "2026-12-19T00:00:00Z",
            "platforms": platforms,
        }))
        .unwrap()
    }

    fn manifest_with(version: &str, platforms: Value) -> ReleaseManifest {
        let bytes = serde_json::to_vec(&json!({
            "version": version,
            "platforms": platforms,
        }))
        .unwrap();
        ReleaseManifest::parse(&bytes).unwrap()
    }

    #[test]
    fn parses_full_nine_key_manifest_and_prefers_windows_nsis() {
        let bytes = nine_key_manifest("1.2.3", NSIS_URL, GENERIC_URL);
        let manifest = ReleaseManifest::parse(&bytes).unwrap();

        assert_eq!(manifest.version, Version::parse("1.2.3").unwrap());
        assert_eq!(manifest.notes.as_deref(), Some("Synthetic release notes"));
        assert_eq!(manifest.pub_date.as_deref(), Some("2026-12-19T00:00:00Z"));
        assert_eq!(manifest.platforms.len(), 9);
        for key in NINE_KEYS {
            assert!(manifest.platforms.contains_key(key), "missing {key}");
        }

        let (target, asset) = manifest.windows_nsis_asset().unwrap();
        assert_eq!(target, TARGET_WINDOWS_NSIS);
        assert_eq!(asset.url.as_str(), NSIS_URL);
        assert_eq!(asset.signature, SIGNATURE);

        let candidate = manifest
            .candidate(&Version::parse("1.0.0").unwrap())
            .unwrap()
            .unwrap();
        assert_eq!(candidate.target, TARGET_WINDOWS_NSIS);
        assert_eq!(candidate.url.as_str(), NSIS_URL);
        assert_eq!(candidate.version, Version::parse("1.2.3").unwrap());
    }

    #[test]
    fn falls_back_to_windows_x86_64_when_nsis_key_is_absent() {
        let manifest = manifest_with(
            "1.2.3",
            json!({ TARGET_WINDOWS: asset(GENERIC_URL, SIGNATURE) }),
        );

        let (target, asset) = manifest.windows_nsis_asset().unwrap();
        assert_eq!(target, TARGET_WINDOWS);
        assert_eq!(asset.url.as_str(), GENERIC_URL);
    }

    #[test]
    fn rejects_manifest_without_any_windows_target() {
        let manifest = manifest_with(
            "1.2.3",
            json!({ "darwin-aarch64": asset("https://example.test/mac", SIGNATURE) }),
        );

        assert_eq!(
            manifest.windows_nsis_asset().unwrap_err(),
            ManifestError::TargetNotFound
        );
        assert_eq!(
            manifest
                .candidate(&Version::parse("1.0.0").unwrap())
                .unwrap_err(),
            ManifestError::TargetNotFound
        );
    }

    #[test]
    fn only_strictly_newer_semver_versions_are_candidates() {
        let manifest = manifest_with(
            "1.2.3",
            json!({ TARGET_WINDOWS_NSIS: asset(NSIS_URL, SIGNATURE) }),
        );

        for current in ["1.2.2", "1.2.3-beta.1", "1.0.0"] {
            assert!(
                manifest
                    .candidate(&Version::parse(current).unwrap())
                    .unwrap()
                    .is_some(),
                "{current} should update to 1.2.3"
            );
        }
        for current in ["1.2.3", "1.2.3+build.5", "1.2.4", "2.0.0"] {
            assert!(
                manifest
                    .candidate(&Version::parse(current).unwrap())
                    .unwrap()
                    .is_none(),
                "{current} should not update to 1.2.3"
            );
        }

        let newer = manifest_with(
            "1.10.0",
            json!({ TARGET_WINDOWS_NSIS: asset(NSIS_URL, SIGNATURE) }),
        );
        assert!(
            newer
                .candidate(&Version::parse("1.9.0").unwrap())
                .unwrap()
                .is_some()
        );

        let prerelease = manifest_with(
            "1.0.0-rc.2",
            json!({ TARGET_WINDOWS_NSIS: asset(NSIS_URL, SIGNATURE) }),
        );
        assert!(
            prerelease
                .candidate(&Version::parse("1.0.0-rc.1").unwrap())
                .unwrap()
                .is_some()
        );
        assert!(
            prerelease
                .candidate(&Version::parse("1.0.0").unwrap())
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn up_to_date_manifest_does_not_require_windows_target() {
        let manifest = manifest_with("1.2.3", json!({}));
        assert_eq!(
            manifest
                .candidate(&Version::parse("1.2.3").unwrap())
                .unwrap(),
            None
        );
    }

    #[test]
    fn parses_v_prefix_and_name_alias_like_tauri() {
        let bytes = serde_json::to_vec(&json!({
            "version": "v1.2.3",
            "platforms": { TARGET_WINDOWS_NSIS: asset(NSIS_URL, SIGNATURE) },
        }))
        .unwrap();
        assert_eq!(
            ReleaseManifest::parse(&bytes).unwrap().version,
            Version::parse("1.2.3").unwrap()
        );

        let bytes = serde_json::to_vec(&json!({
            "name": "v2.0.1",
            "platforms": { TARGET_WINDOWS_NSIS: asset(NSIS_URL, SIGNATURE) },
        }))
        .unwrap();
        assert_eq!(
            ReleaseManifest::parse(&bytes).unwrap().version,
            Version::parse("2.0.1").unwrap()
        );

        let bytes = serde_json::to_vec(&json!({
            "version": "1.02.3",
            "platforms": {},
        }))
        .unwrap();
        assert!(matches!(
            ReleaseManifest::parse(&bytes).unwrap_err(),
            ManifestError::InvalidVersion { .. }
        ));
    }

    #[test]
    fn rejects_invalid_json_and_missing_entry_fields() {
        assert!(matches!(
            ReleaseManifest::parse(b"not json").unwrap_err(),
            ManifestError::InvalidJson(_)
        ));

        let missing_platforms = br#"{"version":"1.2.3"}"#;
        assert!(matches!(
            ReleaseManifest::parse(missing_platforms).unwrap_err(),
            ManifestError::InvalidJson(_)
        ));

        let missing_signature = br#"{
            "version":"1.2.3",
            "platforms":{"windows-x86_64-nsis":{"url":"https://example.test/app.exe"}}
        }"#;
        assert!(matches!(
            ReleaseManifest::parse(missing_signature).unwrap_err(),
            ManifestError::InvalidJson(_)
        ));

        let invalid_url = br#"{
            "version":"1.2.3",
            "platforms":{"windows-x86_64-nsis":{"url":"not a url","signature":"x"}}
        }"#;
        assert!(matches!(
            ReleaseManifest::parse(invalid_url).unwrap_err(),
            ManifestError::InvalidJson(_)
        ));
    }

    #[test]
    fn rejects_non_https_selected_download_url() {
        let manifest = manifest_with(
            "1.2.3",
            json!({ TARGET_WINDOWS_NSIS: asset("http://example.test/app.exe", SIGNATURE) }),
        );
        assert!(matches!(
            manifest.windows_nsis_asset().unwrap_err(),
            ManifestError::InsecureUrl(_)
        ));
    }
}

//! Preference extraction boundary.
//!
//! Production uses a fixed, folder-mapped WebView2 page on the disposable
//! snapshot; tests inject a synthetic fixture extractor and never launch the
//! WebView2 runtime.

use std::collections::BTreeMap;

use crate::error::PreflightError;
use crate::profile::DisposableSnapshot;

/// The only keys ever read from the legacy origin's `localStorage`.
pub const EXTRACT_MESSAGE_KIND: &str = "commandeer.preflight.extract.v1";

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExtractedEntries {
    /// Only keys from `commandeer_preferences::ALLOWLISTED_KEYS` may survive
    /// validation; non-allowlisted keys returned by a buggy extractor are
    /// dropped (and counted) before any export is written.
    pub entries: BTreeMap<String, String>,
    pub dropped_keys: usize,
}

pub trait ProfileExtractor {
    fn extract(&self, snapshot: &DisposableSnapshot) -> Result<ExtractedEntries, PreflightError>;
}

#[cfg(target_os = "windows")]
mod platform {
    use std::time::Duration;

    use super::{ExtractedEntries, ProfileExtractor};
    use crate::error::PreflightError;
    use crate::profile::DisposableSnapshot;

    /// Native WebView2 implementation over a private disposable profile copy.
    #[derive(Debug, Clone)]
    pub struct WebView2Extractor {
        timeout: Duration,
    }

    impl Default for WebView2Extractor {
        fn default() -> Self {
            Self {
                timeout: Duration::from_secs(20),
            }
        }
    }

    impl WebView2Extractor {
        pub fn with_timeout(timeout: Duration) -> Self {
            Self { timeout }
        }
    }

    impl ProfileExtractor for WebView2Extractor {
        fn extract(
            &self,
            snapshot: &DisposableSnapshot,
        ) -> Result<ExtractedEntries, PreflightError> {
            crate::webview2::extract_snapshot(snapshot.user_data_folder(), self.timeout)
        }
    }
}

#[cfg(not(target_os = "windows"))]
mod platform {
    use super::{ExtractedEntries, ProfileExtractor};
    use crate::error::PreflightError;
    use crate::profile::DisposableSnapshot;

    /// The legacy Tauri WebView2 profile store is Windows-only. On other
    /// platforms the helper fails closed rather than guessing at a profile.
    #[derive(Debug, Clone, Default)]
    pub struct WebView2Extractor;

    impl ProfileExtractor for WebView2Extractor {
        fn extract(
            &self,
            _snapshot: &DisposableSnapshot,
        ) -> Result<ExtractedEntries, PreflightError> {
            Err(PreflightError::ExtractorUnavailable(
                "native WebView2 extraction is only available on Windows".to_string(),
            ))
        }
    }
}

pub use platform::WebView2Extractor;

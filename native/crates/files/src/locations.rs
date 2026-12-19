//! Injected user folder locations used by file search, indexing and fixtures.
//!
//! The reference code resolved `USERPROFILE` and `HOME` directly. Native
//! services take the resolved locations explicitly so tests and fixtures never
//! touch the real desktop, documents, downloads or photo directories.

use std::path::{Path, PathBuf};

/// User folders used for the default global-search roots and `~` expansion.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchLocations {
    pub home: PathBuf,
    pub desktop: PathBuf,
    pub documents: PathBuf,
    pub downloads: PathBuf,
}

impl SearchLocations {
    /// Build the standard Windows layout under an injected home directory
    /// (`Desktop`, `Documents`, `Downloads`). No directories are read or
    /// created here.
    pub fn under_home(home: impl AsRef<Path>) -> Self {
        let home = home.as_ref().to_path_buf();
        Self {
            desktop: home.join("Desktop"),
            documents: home.join("Documents"),
            downloads: home.join("Downloads"),
            home,
        }
    }

    /// Build an explicit layout when the OS redirects the known folders
    /// independently (for example OneDrive Desktop/Documents folders).
    pub fn new(
        home: impl Into<PathBuf>,
        desktop: impl Into<PathBuf>,
        documents: impl Into<PathBuf>,
        downloads: impl Into<PathBuf>,
    ) -> Self {
        Self {
            home: home.into(),
            desktop: desktop.into(),
            documents: documents.into(),
            downloads: downloads.into(),
        }
    }

    /// Default roots in the reference order: Desktop, Documents, Downloads.
    pub fn default_roots(&self) -> Vec<PathBuf> {
        vec![
            self.desktop.clone(),
            self.documents.clone(),
            self.downloads.clone(),
        ]
    }

    /// Expand the reference `~/` prefix using the injected home directory.
    pub fn expand_tilde(&self, path: &str) -> PathBuf {
        if let Some(rest) = path.strip_prefix("~/") {
            self.home.join(rest)
        } else {
            PathBuf::from(path)
        }
    }

    /// Resolve configured `search_paths`, falling back to the default roots
    /// when the list is empty.
    pub fn collect_roots(&self, configured: &[String]) -> Vec<PathBuf> {
        if configured.is_empty() {
            self.default_roots()
        } else {
            configured
                .iter()
                .map(|path| self.expand_tilde(path))
                .collect()
        }
    }
}

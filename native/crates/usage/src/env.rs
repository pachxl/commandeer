//! Injected process environment for credential and executable discovery.

use std::{
    collections::BTreeMap,
    ffi::OsString,
    path::{Path, PathBuf},
};

/// Snapshot of the environment used by the usage commands.
///
/// Lookup is case-insensitive so Windows-style variable names behave the same
/// regardless of how a fixture supplies them.
#[derive(Clone, Default)]
pub struct UsageEnvironment {
    vars: BTreeMap<String, OsString>,
}

impl UsageEnvironment {
    pub fn system() -> Self {
        Self {
            vars: std::env::vars_os()
                .map(|(key, value)| (key.to_string_lossy().into_owned(), value))
                .collect(),
        }
    }

    pub fn from_pairs<I, K, V>(pairs: I) -> Self
    where
        I: IntoIterator<Item = (K, V)>,
        K: Into<String>,
        V: Into<OsString>,
    {
        Self {
            vars: pairs
                .into_iter()
                .map(|(key, value)| (key.into(), value.into()))
                .collect(),
        }
    }

    pub fn var_os(&self, name: &str) -> Option<&OsString> {
        self.vars.get(name).or_else(|| {
            self.vars
                .iter()
                .find(|(key, _)| key.eq_ignore_ascii_case(name))
                .map(|(_, value)| value)
        })
    }

    /// Mirrors `std::env::var` including its failure on non-Unicode values.
    pub fn var(&self, name: &str) -> Option<String> {
        self.var_os(name)
            .and_then(|value| value.to_str())
            .map(str::to_owned)
    }

    pub fn split_paths(&self, name: &str) -> Vec<PathBuf> {
        self.var_os(name)
            .map(|value| std::env::split_paths(value).collect())
            .unwrap_or_default()
    }

    /// Reference home lookup order: `USERPROFILE`, then `HOME`.
    pub fn home_dir(&self) -> Result<PathBuf, String> {
        self.var("USERPROFILE")
            .or_else(|| self.var("HOME"))
            .map(PathBuf::from)
            .ok_or_else(|| "could not resolve home directory".to_owned())
    }

    pub fn local_app_data(&self) -> Option<PathBuf> {
        self.var_os("LOCALAPPDATA")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
    }

    pub fn path_var(&self) -> Option<&OsString> {
        self.var_os("PATH")
    }
}

pub fn join(root: &Path, parts: &[&str]) -> PathBuf {
    let mut path = root.to_path_buf();
    for part in parts {
        path.push(part);
    }
    path
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn home_resolution_prefers_userprofile_then_home() {
        let both =
            UsageEnvironment::from_pairs([("USERPROFILE", r"C:\first"), ("HOME", r"C:\second")]);
        assert_eq!(both.home_dir().unwrap(), PathBuf::from(r"C:\first"));
        let fallback = UsageEnvironment::from_pairs([("HOME", r"C:\second")]);
        assert_eq!(fallback.home_dir().unwrap(), PathBuf::from(r"C:\second"));
        assert_eq!(
            UsageEnvironment::default().home_dir().unwrap_err(),
            "could not resolve home directory"
        );
    }

    #[test]
    fn lookup_is_case_insensitive() {
        let env = UsageEnvironment::from_pairs([("localappdata", r"C:\Local")]);
        assert_eq!(env.var("LOCALAPPDATA").as_deref(), Some(r"C:\Local"));
        assert_eq!(env.local_app_data(), Some(PathBuf::from(r"C:\Local")));
    }
}

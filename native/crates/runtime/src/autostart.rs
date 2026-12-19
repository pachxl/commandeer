//! Autostart enable/query/disable over an injected registry adapter.
//!
//! The reference uses `tauri-plugin-autostart` -> `auto-launch`, which owns the
//! per-user `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` value named
//! `commandeer` and consults the Task Manager override under
//! `...\Explorer\StartupApproved\Run`. This module preserves those identities
//! and semantics while keeping all registry access behind
//! [`AutostartRegistryAdapter`]. No real registry key is opened or written by
//! this crate or its tests.
//!
//! Preview/isolated profiles write to a distinct value name so they can never
//! toggle or report the installed application's autostart entry.

use std::fmt;
use std::path::Path;

pub use crate::identity::PRODUCTION_AUTOSTART_VALUE_NAME;
use crate::identity::ProfileIdentity;

pub const AUTOSTART_RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
pub const AUTOSTART_STARTUP_APPROVED_KEY: &str =
    r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";

/// Twelve-byte enabled override written by `auto-launch` when the Task Manager
/// override key exists (state 0x02 followed by eight zero bytes).
pub const STARTUP_APPROVED_ENABLED_BYTES: [u8; 12] = [0x02, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum RegistryHive {
    CurrentUser,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RegistryValue {
    String(String),
    Binary(Vec<u8>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegistryError {
    pub message: String,
}

impl RegistryError {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl fmt::Display for RegistryError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for RegistryError {}

/// Explicit storage/registry boundary supplied by the composition root (or a
/// synthetic fixture in tests). Calls are synchronous and only target HKCU.
pub trait AutostartRegistryAdapter {
    /// Read one value. `Ok(None)` means the key or value does not exist.
    fn read_value(
        &mut self,
        hive: RegistryHive,
        key: &str,
        value_name: &str,
    ) -> Result<Option<RegistryValue>, RegistryError>;

    /// Write one value, creating string/binary data as requested.
    fn write_value(
        &mut self,
        hive: RegistryHive,
        key: &str,
        value_name: &str,
        value: &RegistryValue,
    ) -> Result<(), RegistryError>;

    /// Delete one value.
    fn delete_value(
        &mut self,
        hive: RegistryHive,
        key: &str,
        value_name: &str,
    ) -> Result<(), RegistryError>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExecutablePathError {
    Empty,
    NotAbsolute,
    NonUnicode,
    EmbeddedNul,
    EmbeddedQuote,
    ControlCharacter,
}

impl fmt::Display for ExecutablePathError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => write!(formatter, "autostart executable path is empty"),
            Self::NotAbsolute => write!(formatter, "autostart executable path must be absolute"),
            Self::NonUnicode => write!(formatter, "autostart executable path is not Unicode"),
            Self::EmbeddedNul => write!(formatter, "autostart executable path contains NUL"),
            Self::EmbeddedQuote => {
                write!(formatter, "autostart executable path contains a quote")
            }
            Self::ControlCharacter => {
                write!(
                    formatter,
                    "autostart executable path contains a control character"
                )
            }
        }
    }
}

impl std::error::Error for ExecutablePathError {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AutostartError {
    InvalidExecutable(ExecutablePathError),
    Registry(RegistryError),
}

impl fmt::Display for AutostartError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidExecutable(error) => error.fmt(formatter),
            Self::Registry(error) => write!(formatter, "autostart registry error: {error}"),
        }
    }
}

impl std::error::Error for AutostartError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::InvalidExecutable(error) => Some(error),
            Self::Registry(error) => Some(error),
        }
    }
}

impl From<RegistryError> for AutostartError {
    fn from(error: RegistryError) -> Self {
        Self::Registry(error)
    }
}

/// Build the quoted per-user `Run` command line. Only the executable path is
/// included; no shell, arguments or environment expansion is added.
pub fn format_autostart_command(executable: &Path) -> Result<String, AutostartError> {
    let text = executable
        .to_str()
        .ok_or(AutostartError::InvalidExecutable(
            ExecutablePathError::NonUnicode,
        ))?;
    if text.is_empty() {
        return Err(AutostartError::InvalidExecutable(
            ExecutablePathError::Empty,
        ));
    }
    if !executable.is_absolute() {
        return Err(AutostartError::InvalidExecutable(
            ExecutablePathError::NotAbsolute,
        ));
    }
    if text.contains('\0') {
        return Err(AutostartError::InvalidExecutable(
            ExecutablePathError::EmbeddedNul,
        ));
    }
    if text.contains('"') {
        return Err(AutostartError::InvalidExecutable(
            ExecutablePathError::EmbeddedQuote,
        ));
    }
    if text.chars().any(char::is_control) {
        return Err(AutostartError::InvalidExecutable(
            ExecutablePathError::ControlCharacter,
        ));
    }
    Ok(format!("\"{text}\""))
}

/// One computed autostart registry entry for a profile/executable pair.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AutostartEntry {
    pub hive: RegistryHive,
    pub key: &'static str,
    pub value_name: String,
    pub command_line: String,
}

/// Autostart lifecycle adapter for one profile identity and executable path.
pub struct AutostartService<A> {
    identity: ProfileIdentity,
    value_name: String,
    command_line: String,
    adapter: A,
}

impl<A: AutostartRegistryAdapter> AutostartService<A> {
    pub fn new(
        identity: &ProfileIdentity,
        executable: &Path,
        adapter: A,
    ) -> Result<Self, AutostartError> {
        let command_line = format_autostart_command(executable)?;
        let value_name = identity.autostart_value_name();
        Ok(Self {
            identity: identity.clone(),
            value_name,
            command_line,
            adapter,
        })
    }

    pub fn identity(&self) -> &ProfileIdentity {
        &self.identity
    }

    pub fn value_name(&self) -> &str {
        &self.value_name
    }

    pub fn command_line(&self) -> &str {
        &self.command_line
    }

    pub fn entry(&self) -> AutostartEntry {
        AutostartEntry {
            hive: RegistryHive::CurrentUser,
            key: AUTOSTART_RUN_KEY,
            value_name: self.value_name.clone(),
            command_line: self.command_line.clone(),
        }
    }

    pub fn adapter(&self) -> &A {
        &self.adapter
    }

    pub fn adapter_mut(&mut self) -> &mut A {
        &mut self.adapter
    }

    pub fn into_adapter(self) -> A {
        self.adapter
    }

    /// Enable autostart by writing the HKCU Run value, then best-effort clear
    /// a Task Manager disable override when one exists.
    pub fn enable(&mut self) -> Result<(), AutostartError> {
        self.adapter.write_value(
            RegistryHive::CurrentUser,
            AUTOSTART_RUN_KEY,
            &self.value_name,
            &RegistryValue::String(self.command_line.clone()),
        )?;
        let override_present = matches!(
            self.adapter.read_value(
                RegistryHive::CurrentUser,
                AUTOSTART_STARTUP_APPROVED_KEY,
                &self.value_name,
            ),
            Ok(Some(RegistryValue::Binary(_)))
        );
        if override_present {
            let _ = self.adapter.write_value(
                RegistryHive::CurrentUser,
                AUTOSTART_STARTUP_APPROVED_KEY,
                &self.value_name,
                &RegistryValue::Binary(STARTUP_APPROVED_ENABLED_BYTES.to_vec()),
            );
        }
        Ok(())
    }

    /// Disable autostart by deleting this profile's HKCU Run value.
    pub fn disable(&mut self) -> Result<(), AutostartError> {
        self.adapter.delete_value(
            RegistryHive::CurrentUser,
            AUTOSTART_RUN_KEY,
            &self.value_name,
        )?;
        Ok(())
    }

    pub fn set_enabled(&mut self, enabled: bool) -> Result<(), AutostartError> {
        if enabled {
            self.enable()
        } else {
            self.disable()
        }
    }

    /// Query whether the profile's Run value exists and is not disabled by a
    /// Task Manager StartupApproved override. Matches `auto-launch`'s rule:
    /// a Run string value means enabled unless an override exists whose last
    /// eight bytes are not all zero.
    pub fn is_enabled(&mut self) -> Result<bool, AutostartError> {
        let run_value = self.adapter.read_value(
            RegistryHive::CurrentUser,
            AUTOSTART_RUN_KEY,
            &self.value_name,
        )?;
        if !matches!(run_value, Some(RegistryValue::String(_))) {
            return Ok(false);
        }
        let task_manager_enabled = match self.adapter.read_value(
            RegistryHive::CurrentUser,
            AUTOSTART_STARTUP_APPROVED_KEY,
            &self.value_name,
        ) {
            Ok(Some(RegistryValue::Binary(bytes))) if bytes.len() >= 8 => {
                Some(bytes.iter().rev().take(8).all(|byte| *byte == 0))
            }
            _ => None,
        };
        Ok(task_manager_enabled.unwrap_or(true))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[derive(Debug, Clone, PartialEq, Eq)]
    enum Call {
        Read(RegistryHive, String, String),
        Write(RegistryHive, String, String, RegistryValue),
        Delete(RegistryHive, String, String),
    }

    struct FakeRegistry {
        values: BTreeMap<(RegistryHive, String, String), RegistryValue>,
        calls: Vec<Call>,
        fail_read: Option<&'static str>,
    }

    impl FakeRegistry {
        fn new() -> Self {
            Self {
                values: BTreeMap::new(),
                calls: Vec::new(),
                fail_read: None,
            }
        }

        fn insert(&mut self, key: &str, name: &str, value: RegistryValue) {
            self.values.insert(
                (RegistryHive::CurrentUser, key.to_owned(), name.to_owned()),
                value,
            );
        }
    }

    impl AutostartRegistryAdapter for FakeRegistry {
        fn read_value(
            &mut self,
            hive: RegistryHive,
            key: &str,
            value_name: &str,
        ) -> Result<Option<RegistryValue>, RegistryError> {
            self.calls
                .push(Call::Read(hive, key.to_owned(), value_name.to_owned()));
            if let Some(message) = self.fail_read {
                return Err(RegistryError::new(message));
            }
            Ok(self
                .values
                .get(&(hive, key.to_owned(), value_name.to_owned()))
                .cloned())
        }

        fn write_value(
            &mut self,
            hive: RegistryHive,
            key: &str,
            value_name: &str,
            value: &RegistryValue,
        ) -> Result<(), RegistryError> {
            self.calls.push(Call::Write(
                hive,
                key.to_owned(),
                value_name.to_owned(),
                value.clone(),
            ));
            self.values
                .insert((hive, key.to_owned(), value_name.to_owned()), value.clone());
            Ok(())
        }

        fn delete_value(
            &mut self,
            hive: RegistryHive,
            key: &str,
            value_name: &str,
        ) -> Result<(), RegistryError> {
            self.calls
                .push(Call::Delete(hive, key.to_owned(), value_name.to_owned()));
            self.values
                .remove(&(hive, key.to_owned(), value_name.to_owned()));
            Ok(())
        }
    }

    fn temp_exe() -> std::path::PathBuf {
        std::env::temp_dir()
            .join("commandeer-runtime-synthetic")
            .join("commandeer.exe")
    }

    #[test]
    fn production_enable_writes_legacy_run_identity_and_query_reads_back() {
        let exe = temp_exe();
        let identity = ProfileIdentity::production();
        let service = AutostartService::new(&identity, &exe, FakeRegistry::new()).unwrap();
        assert_eq!(service.value_name(), "commandeer");
        assert_eq!(service.entry().hive, RegistryHive::CurrentUser);
        assert_eq!(service.entry().key, AUTOSTART_RUN_KEY);
        let mut service = service;
        let expected_command = format!("\"{}\"", exe.display());
        assert_eq!(service.command_line(), expected_command);

        service.enable().unwrap();
        let registry = service.adapter();
        assert_eq!(
            registry.values.get(&(
                RegistryHive::CurrentUser,
                AUTOSTART_RUN_KEY.to_owned(),
                "commandeer".to_owned()
            )),
            Some(&RegistryValue::String(expected_command.clone()))
        );
        assert_eq!(
            registry.calls[0],
            Call::Write(
                RegistryHive::CurrentUser,
                AUTOSTART_RUN_KEY.to_owned(),
                "commandeer".to_owned(),
                RegistryValue::String(expected_command)
            )
        );
        assert!(service.is_enabled().unwrap());

        service.set_enabled(false).unwrap();
        assert!(!service.is_enabled().unwrap());
        assert!(!service.adapter().values.contains_key(&(
            RegistryHive::CurrentUser,
            AUTOSTART_RUN_KEY.to_owned(),
            "commandeer".to_owned()
        )));
    }

    #[test]
    fn preview_autostart_is_isolated_from_production_value_name() {
        let exe = temp_exe();
        let production = ProfileIdentity::production();
        let preview = ProfileIdentity::preview();
        let isolated = ProfileIdentity::isolated("fixture-a").unwrap();

        let mut production_service =
            AutostartService::new(&production, &exe, FakeRegistry::new()).unwrap();
        production_service.enable().unwrap();
        let production_registry = production_service.into_adapter();

        let mut preview_service =
            AutostartService::new(&preview, &exe, FakeRegistry::new()).unwrap();
        assert_eq!(preview_service.value_name(), "commandeer-preview");
        preview_service.enable().unwrap();
        assert!(preview_service.is_enabled().unwrap());
        assert_eq!(
            preview_service.adapter().values.len(),
            1,
            "preview enable must not touch the production value"
        );
        assert!(preview_service.adapter().values.contains_key(&(
            RegistryHive::CurrentUser,
            AUTOSTART_RUN_KEY.to_owned(),
            "commandeer-preview".to_owned()
        )));
        assert!(!preview_service.adapter().values.contains_key(&(
            RegistryHive::CurrentUser,
            AUTOSTART_RUN_KEY.to_owned(),
            "commandeer".to_owned()
        )));
        assert!(production_registry.values.contains_key(&(
            RegistryHive::CurrentUser,
            AUTOSTART_RUN_KEY.to_owned(),
            "commandeer".to_owned()
        )));

        let isolated_service = AutostartService::new(&isolated, &exe, FakeRegistry::new()).unwrap();
        assert_eq!(isolated_service.value_name(), "commandeer-test-fixture-a");
    }

    #[test]
    fn query_uses_run_presence_and_startup_approved_override_rules() {
        let exe = temp_exe();
        let identity = ProfileIdentity::production();
        let mut service = AutostartService::new(&identity, &exe, FakeRegistry::new()).unwrap();
        assert!(!service.is_enabled().unwrap());
        assert!(
            service
                .adapter()
                .calls
                .iter()
                .all(|call| matches!(call, Call::Read(..))),
            "query must never write"
        );

        let command = format!("\"{}\"", exe.display());
        service.adapter_mut().insert(
            AUTOSTART_RUN_KEY,
            "commandeer",
            RegistryValue::String(command.clone()),
        );
        assert!(service.is_enabled().unwrap());

        // Task Manager disabled override (last eight bytes not all zero).
        service.adapter_mut().insert(
            AUTOSTART_STARTUP_APPROVED_KEY,
            "commandeer",
            RegistryValue::Binary(vec![3, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0]),
        );
        assert!(!service.is_enabled().unwrap());

        // Enabling clears the disable override best-effort.
        service.enable().unwrap();
        assert_eq!(
            service.adapter().values.get(&(
                RegistryHive::CurrentUser,
                AUTOSTART_STARTUP_APPROVED_KEY.to_owned(),
                "commandeer".to_owned()
            )),
            Some(&RegistryValue::Binary(
                STARTUP_APPROVED_ENABLED_BYTES.to_vec()
            ))
        );
        assert!(service.is_enabled().unwrap());

        // Short binary override behaves like missing (reference fallback true).
        service.adapter_mut().insert(
            AUTOSTART_STARTUP_APPROVED_KEY,
            "commandeer",
            RegistryValue::Binary(vec![3, 0]),
        );
        assert!(service.is_enabled().unwrap());
    }

    #[test]
    fn wrong_value_kind_or_missing_run_value_is_disabled() {
        let exe = temp_exe();
        let identity = ProfileIdentity::production();
        let mut service = AutostartService::new(&identity, &exe, FakeRegistry::new()).unwrap();
        service.adapter_mut().insert(
            AUTOSTART_RUN_KEY,
            "commandeer",
            RegistryValue::Binary(b"not-a-string".to_vec()),
        );
        assert!(!service.is_enabled().unwrap());
    }

    #[test]
    fn registry_errors_propagate_typed() {
        let exe = temp_exe();
        let identity = ProfileIdentity::production();
        let mut service = AutostartService::new(&identity, &exe, FakeRegistry::new()).unwrap();
        service.adapter_mut().fail_read = Some("synthetic access denied");
        assert_eq!(
            service.is_enabled(),
            Err(AutostartError::Registry(RegistryError::new(
                "synthetic access denied"
            )))
        );
    }

    #[test]
    fn executable_path_is_bounded_and_quoted() {
        let ok = format_autostart_command(&temp_exe()).unwrap();
        assert!(ok.starts_with('"') && ok.ends_with('"'));
        assert_eq!(
            format_autostart_command(std::path::Path::new("")),
            Err(AutostartError::InvalidExecutable(
                ExecutablePathError::Empty
            ))
        );
        assert_eq!(
            format_autostart_command(std::path::Path::new("relative.exe")),
            Err(AutostartError::InvalidExecutable(
                ExecutablePathError::NotAbsolute
            ))
        );
        let with_quote = std::env::temp_dir().join("bad\"name");
        assert_eq!(
            format_autostart_command(&with_quote),
            Err(AutostartError::InvalidExecutable(
                ExecutablePathError::EmbeddedQuote
            ))
        );
        let with_newline = std::env::temp_dir().join("bad\nname");
        assert_eq!(
            format_autostart_command(&with_newline),
            Err(AutostartError::InvalidExecutable(
                ExecutablePathError::ControlCharacter
            ))
        );
    }

    #[test]
    fn production_constant_is_legacy_name() {
        assert_eq!(PRODUCTION_AUTOSTART_VALUE_NAME, "commandeer");
    }
}

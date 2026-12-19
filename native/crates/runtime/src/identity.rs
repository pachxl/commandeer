//! Profile identity isolation and production system-integration descriptors.
//!
//! The production identity deliberately preserves the existing installed
//! application identity (`dev.commandeer`), protocol (`commandeer://`), install
//! directory (`%LOCALAPPDATA%\commandeer`) and executable name
//! (`commandeer.exe`). Preview and isolated synthetic identities never share
//! named-instance objects, autostart value names, or the production protocol
//! registration with the installed application.

use std::fmt;
use std::path::{Path, PathBuf};

/// Existing Tauri bundle identifier retained for on-disk compatibility.
pub const PRODUCTION_IDENTIFIER: &str = "dev.commandeer";
pub const PRODUCTION_INSTALL_DIR_NAME: &str = "commandeer";
pub const PRODUCTION_EXECUTABLE_NAME: &str = "commandeer.exe";
pub const PRODUCTION_PROTOCOL_SCHEME: &str = "commandeer";
pub const PRODUCTION_PROTOCOL_REGISTRY_KEY: &str = r"Software\Classes\commandeer";
pub const PRODUCTION_PROTOCOL_DESCRIPTION: &str = "URL:dev.commandeer protocol";
pub const PRODUCTION_AUTOSTART_VALUE_NAME: &str = "commandeer";
pub const PREVIEW_AUTOSTART_VALUE_NAME: &str = "commandeer-preview";

pub const MAX_ISOLATED_NAMESPACE_BYTES: usize = 48;
pub const MAX_SCOPE_KEY_BYTES: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ProfileKind {
    Production,
    Preview,
    Isolated,
}

/// Which resident profile this process belongs to.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ProfileIdentity {
    kind: ProfileKind,
    isolated_label: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IdentityError {
    InvalidIsolatedNamespace { max: usize },
    InvalidScopeKey { max: usize },
    InvalidLocalAppData,
}

impl fmt::Display for IdentityError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidIsolatedNamespace { max } => write!(
                formatter,
                "isolated profile namespaces must be 1-{max} ASCII letters, digits, '.', '_' or '-' and start with a letter or digit"
            ),
            Self::InvalidScopeKey { max } => write!(
                formatter,
                "user scope keys must be 1-{max} ASCII letters, digits, '.', '_' or '-' and start with a letter or digit"
            ),
            Self::InvalidLocalAppData => {
                write!(
                    formatter,
                    "the injected local AppData path is not a valid path"
                )
            }
        }
    }
}

impl std::error::Error for IdentityError {}

impl ProfileIdentity {
    /// The installed application's existing identity and protocol ownership.
    pub fn production() -> Self {
        Self {
            kind: ProfileKind::Production,
            isolated_label: None,
        }
    }

    /// The disposable preview identity used for migration development.
    ///
    /// Preview keeps all named runtime objects and autostart entries isolated
    /// from the installed application and never claims the OS `commandeer:`
    /// protocol registration.
    pub fn preview() -> Self {
        Self {
            kind: ProfileKind::Preview,
            isolated_label: None,
        }
    }

    /// A synthetic/development identity for tests and disposable profiles.
    ///
    /// The label is validated so it can safely form a named-pipe or named-mutex
    /// component and an autostart value name.
    pub fn isolated(namespace: impl AsRef<str>) -> Result<Self, IdentityError> {
        let namespace = namespace.as_ref();
        if !valid_component(namespace, MAX_ISOLATED_NAMESPACE_BYTES) {
            return Err(IdentityError::InvalidIsolatedNamespace {
                max: MAX_ISOLATED_NAMESPACE_BYTES,
            });
        }
        Ok(Self {
            kind: ProfileKind::Isolated,
            isolated_label: Some(namespace.to_owned()),
        })
    }

    pub fn kind(&self) -> ProfileKind {
        self.kind
    }

    pub fn is_production(&self) -> bool {
        self.kind == ProfileKind::Production
    }

    pub fn is_preview(&self) -> bool {
        self.kind == ProfileKind::Preview
    }

    /// Stable component inserted into Windows named objects.
    pub fn object_namespace(&self) -> String {
        match self.kind {
            ProfileKind::Production => "production".to_owned(),
            ProfileKind::Preview => "preview".to_owned(),
            ProfileKind::Isolated => format!(
                "isolated-{}",
                self.isolated_label.as_deref().unwrap_or("invalid")
            ),
        }
    }

    /// HKCU `Run` value name used for this profile's autostart entry.
    ///
    /// Production preserves the reference plugin's `commandeer` name.
    /// Preview and isolated profiles use distinct names so they cannot toggle
    /// or query the installed application's autostart entry.
    pub fn autostart_value_name(&self) -> String {
        match self.kind {
            ProfileKind::Production => PRODUCTION_AUTOSTART_VALUE_NAME.to_owned(),
            ProfileKind::Preview => PREVIEW_AUTOSTART_VALUE_NAME.to_owned(),
            ProfileKind::Isolated => format!(
                "commandeer-test-{}",
                self.isolated_label.as_deref().unwrap_or("invalid")
            ),
        }
    }

    pub fn display_name(&self) -> String {
        match self.kind {
            ProfileKind::Production => "Commandeer".to_owned(),
            ProfileKind::Preview => "Commandeer Preview".to_owned(),
            ProfileKind::Isolated => format!(
                "Commandeer Test ({})",
                self.isolated_label.as_deref().unwrap_or("invalid")
            ),
        }
    }

    /// Descriptor for the OS `commandeer://` protocol registration.
    ///
    /// Only the production identity owns the installed protocol. Preview and
    /// isolated profiles return `Ok(None)` and must not perform OS protocol
    /// registration.
    pub fn protocol_binding(
        &self,
        local_app_data: &Path,
    ) -> Result<Option<ProtocolBinding>, IdentityError> {
        if !self.is_production() {
            return Ok(None);
        }
        let local_text = local_app_data
            .to_str()
            .ok_or(IdentityError::InvalidLocalAppData)?;
        if local_text.is_empty() || local_text.contains('\0') || local_text.contains('"') {
            return Err(IdentityError::InvalidLocalAppData);
        }
        let executable = production_installed_executable(local_app_data);
        let executable_text = executable
            .to_str()
            .ok_or(IdentityError::InvalidLocalAppData)?;
        let open_command = format!("\"{executable_text}\" \"%1\"");
        Ok(Some(ProtocolBinding {
            scheme: PRODUCTION_PROTOCOL_SCHEME,
            registry_key: PRODUCTION_PROTOCOL_REGISTRY_KEY,
            description: PRODUCTION_PROTOCOL_DESCRIPTION,
            executable,
            open_command,
        }))
    }
}

/// The existing per-user install location:
/// `<LocalAppData>\commandeer\commandeer.exe`.
pub fn production_installed_executable(local_app_data: &Path) -> PathBuf {
    local_app_data
        .join(PRODUCTION_INSTALL_DIR_NAME)
        .join(PRODUCTION_EXECUTABLE_NAME)
}

/// Descriptor passed to the composition root's protocol registration adapter.
/// This crate never writes registry keys or claims OS protocol ownership.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProtocolBinding {
    /// Always `commandeer` for production; preserves `commandeer://` links.
    pub scheme: &'static str,
    /// `Software\Classes\commandeer`.
    pub registry_key: &'static str,
    /// `URL:dev.commandeer protocol`.
    pub description: &'static str,
    /// `<LocalAppData>\commandeer\commandeer.exe`.
    pub executable: PathBuf,
    /// `"<executable>" "%1"`, matching the installer registration.
    pub open_command: String,
}

/// Named local-object names for a profile and user scope.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstanceNames {
    /// Session-local mutex name, e.g. `Local\Commandeer.Instance.v1...`.
    pub mutex_name: String,
    /// Local named-pipe path, e.g. `\\.\pipe\Commandeer.Instance.v1...`.
    pub pipe_name: String,
}

/// Build deterministic named-object names from a validated profile identity and
/// a user-scope key (normally a hash of the current user SID and logon session).
///
/// Keeping the user scope in the name means two Windows users or sessions never
/// contend for the same primary lock or pipe, while the same user/session
/// deterministically finds the primary instance.
pub fn instance_names(
    identity: &ProfileIdentity,
    user_scope_key: &str,
) -> Result<InstanceNames, IdentityError> {
    if !valid_component(user_scope_key, MAX_SCOPE_KEY_BYTES) {
        return Err(IdentityError::InvalidScopeKey {
            max: MAX_SCOPE_KEY_BYTES,
        });
    }
    let namespace = identity.object_namespace();
    Ok(InstanceNames {
        mutex_name: format!("Local\\Commandeer.Instance.v1.{namespace}.{user_scope_key}"),
        pipe_name: format!("\\\\.\\pipe\\Commandeer.Instance.v1.{namespace}.{user_scope_key}"),
    })
}

/// Stable namespace component for either a profile path or Windows user scope.
pub fn namespace_key(value: &str) -> String {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for byte in value.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x100_0000_01b3);
    }
    format!("{hash:016x}")
}

fn valid_component(value: &str, max_bytes: usize) -> bool {
    if value.is_empty() || value.len() > max_bytes {
        return false;
    }
    let mut bytes = value.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    if !first.is_ascii_alphanumeric() {
        return false;
    }
    bytes.all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn production_preserves_protocol_and_installed_path() {
        let local = Path::new(r"C:\Users\fixture\AppData\Local");
        let identity = ProfileIdentity::production();
        let binding = identity.protocol_binding(local).unwrap().unwrap();

        assert_eq!(binding.scheme, "commandeer");
        assert_eq!(binding.registry_key, r"Software\Classes\commandeer");
        assert_eq!(binding.description, "URL:dev.commandeer protocol");
        assert_eq!(
            binding.executable,
            local.join("commandeer").join("commandeer.exe")
        );
        assert_eq!(
            binding.open_command,
            r#""C:\Users\fixture\AppData\Local\commandeer\commandeer.exe" "%1""#
        );
        assert_eq!(
            production_installed_executable(local),
            local.join("commandeer").join("commandeer.exe")
        );
        assert_eq!(binding.scheme, PRODUCTION_PROTOCOL_SCHEME);
    }

    #[test]
    fn preview_and_isolated_profiles_never_own_production_protocol() {
        let local = Path::new(r"C:\Users\fixture\AppData\Local");
        assert_eq!(
            ProfileIdentity::preview().protocol_binding(local).unwrap(),
            None
        );
        let isolated = ProfileIdentity::isolated("fixture-a").unwrap();
        assert_eq!(isolated.protocol_binding(local).unwrap(), None);
    }

    #[test]
    fn invalid_local_app_data_is_rejected_for_production_protocol() {
        let identity = ProfileIdentity::production();
        assert_eq!(
            identity.protocol_binding(Path::new("")),
            Err(IdentityError::InvalidLocalAppData)
        );
        assert_eq!(
            identity.protocol_binding(Path::new(r#"C:\bad"path"#)),
            Err(IdentityError::InvalidLocalAppData)
        );
    }

    #[test]
    fn autostart_names_are_isolated_and_production_name_matches_legacy() {
        let production = ProfileIdentity::production();
        let preview = ProfileIdentity::preview();
        let isolated = ProfileIdentity::isolated("fixture-a").unwrap();

        assert_eq!(production.autostart_value_name(), "commandeer");
        assert_eq!(preview.autostart_value_name(), "commandeer-preview");
        assert_eq!(isolated.autostart_value_name(), "commandeer-test-fixture-a");
        assert_ne!(
            production.autostart_value_name(),
            preview.autostart_value_name()
        );
        assert_eq!(production.kind(), ProfileKind::Production);
        assert_eq!(preview.kind(), ProfileKind::Preview);
        assert_eq!(isolated.kind(), ProfileKind::Isolated);
        assert_eq!(isolated.display_name(), "Commandeer Test (fixture-a)");
    }

    #[test]
    fn isolated_namespace_validation_rejects_named_object_injection() {
        assert!(ProfileIdentity::isolated("").is_err());
        assert!(ProfileIdentity::isolated("a/b").is_err());
        assert!(ProfileIdentity::isolated(r"a\b").is_err());
        assert!(ProfileIdentity::isolated("a b").is_err());
        assert!(ProfileIdentity::isolated(".hidden").is_err());
        assert!(ProfileIdentity::isolated("a".repeat(MAX_ISOLATED_NAMESPACE_BYTES + 1)).is_err());
        assert!(ProfileIdentity::isolated("A-z_0.9").is_ok());
    }

    #[test]
    fn production_preview_and_isolated_instance_names_do_not_collide() {
        let user = "0123456789abcdef";
        let production = instance_names(&ProfileIdentity::production(), user).unwrap();
        let preview = instance_names(&ProfileIdentity::preview(), user).unwrap();
        let isolated =
            instance_names(&ProfileIdentity::isolated("fixture-a").unwrap(), user).unwrap();
        let other_user =
            instance_names(&ProfileIdentity::production(), "fedcba9876543210").unwrap();

        assert!(production.mutex_name.starts_with("Local\\"));
        assert!(production.pipe_name.starts_with("\\\\.\\pipe\\"));
        assert!(production.mutex_name.contains(".production."));
        assert!(preview.mutex_name.contains(".preview."));
        assert!(isolated.mutex_name.contains(".isolated-fixture-a."));
        assert_ne!(production.mutex_name, preview.mutex_name);
        assert_ne!(production.pipe_name, preview.pipe_name);
        assert_ne!(production.pipe_name, isolated.pipe_name);
        assert_ne!(production.pipe_name, other_user.pipe_name);
        assert!(production.pipe_name.len() < 256);
    }

    #[test]
    fn instance_names_reject_invalid_user_scope_keys() {
        let production = ProfileIdentity::production();
        assert!(instance_names(&production, "").is_err());
        assert!(instance_names(&production, r"a\b").is_err());
        assert!(instance_names(&production, &"x".repeat(MAX_SCOPE_KEY_BYTES + 1)).is_err());
    }
}

//! Production Windows autostart registry adapter and `commandeer://` protocol
//! registration.
//!
//! Autostart semantics live in `commandeer_runtime::autostart`; this module
//! only supplies the real HKCU registry boundary. Preview and isolated
//! profiles therefore keep their distinct HKCU `Run` value names and never
//! touch the installed application's `commandeer` value.
//!
//! Protocol registration is production-only and additionally requires the
//! running executable to be the installed
//! `<LocalAppData>\commandeer\commandeer.exe`; a development or portable copy
//! never rewrites the user's `commandeer://` association.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use anyhow::Context as _;
use commandeer_engine::AutostartBackend;
use commandeer_runtime::{
    autostart::{
        AutostartRegistryAdapter, AutostartService, RegistryError, RegistryHive, RegistryValue,
    },
    identity::ProfileIdentity,
};
use windows::{
    Win32::{
        Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS},
        System::{
            Com::CoTaskMemFree,
            Registry::{
                HKEY, KEY_READ, KEY_SET_VALUE, KEY_WRITE, REG_BINARY, REG_EXPAND_SZ,
                REG_OPTION_NON_VOLATILE, REG_SZ, REG_VALUE_TYPE, RegCloseKey, RegCreateKeyExW,
                RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
            },
        },
        UI::Shell::{FOLDERID_LocalAppData, KNOWN_FOLDER_FLAG, SHGetKnownFolderPath},
    },
    core::PCWSTR,
};

/// Zero-sized production adapter over the current user's registry hive.
///
/// Every operation opens and closes its own key handle, so the adapter holds no
/// Win32 handle and is `Send` for use from a resident worker thread.
#[derive(Debug, Default, Clone, Copy)]
pub struct WindowsRegistryAdapter;

impl AutostartRegistryAdapter for WindowsRegistryAdapter {
    fn read_value(
        &mut self,
        hive: RegistryHive,
        key: &str,
        value_name: &str,
    ) -> Result<Option<RegistryValue>, RegistryError> {
        let hive = hive_root(hive);
        let key_w = wide_null(key);
        let mut hkey = HKEY::default();
        let status = unsafe {
            RegOpenKeyExW(
                hive,
                PCWSTR::from_raw(key_w.as_ptr()),
                None,
                KEY_READ,
                &mut hkey,
            )
        };
        if status == ERROR_FILE_NOT_FOUND {
            return Ok(None);
        }
        status
            .ok()
            .map_err(|error| RegistryError::new(format!("RegOpenKeyExW({key}) failed: {error}")))?;
        let _guard = KeyGuard(hkey);

        let name_w = wide_null(value_name);
        let mut kind = REG_VALUE_TYPE(0);
        let mut size = 0u32;
        let status = unsafe {
            RegQueryValueExW(
                hkey,
                PCWSTR::from_raw(name_w.as_ptr()),
                None,
                Some(&mut kind),
                None,
                Some(&mut size),
            )
        };
        if status == ERROR_FILE_NOT_FOUND {
            return Ok(None);
        }
        status.ok().map_err(|error| {
            RegistryError::new(format!(
                "RegQueryValueExW({key}\\{value_name}) size failed: {error}"
            ))
        })?;

        let mut bytes = vec![0u8; size as usize];
        if size > 0 {
            let mut actual = size;
            let status = unsafe {
                RegQueryValueExW(
                    hkey,
                    PCWSTR::from_raw(name_w.as_ptr()),
                    None,
                    Some(&mut kind),
                    Some(bytes.as_mut_ptr()),
                    Some(&mut actual),
                )
            };
            status.ok().map_err(|error| {
                RegistryError::new(format!(
                    "RegQueryValueExW({key}\\{value_name}) failed: {error}"
                ))
            })?;
            bytes.truncate(actual.min(size) as usize);
        }

        let value = match kind {
            REG_SZ | REG_EXPAND_SZ => RegistryValue::String(decode_utf16(&bytes)),
            REG_BINARY => RegistryValue::Binary(bytes),
            _ => RegistryValue::Binary(bytes),
        };
        Ok(Some(value))
    }

    fn write_value(
        &mut self,
        hive: RegistryHive,
        key: &str,
        value_name: &str,
        value: &RegistryValue,
    ) -> Result<(), RegistryError> {
        let hive = hive_root(hive);
        let key_w = wide_null(key);
        let mut hkey = HKEY::default();
        let status = unsafe {
            RegCreateKeyExW(
                hive,
                PCWSTR::from_raw(key_w.as_ptr()),
                None,
                PCWSTR::null(),
                REG_OPTION_NON_VOLATILE,
                KEY_WRITE,
                None,
                &mut hkey,
                None,
            )
        };
        status.ok().map_err(|error| {
            RegistryError::new(format!("RegCreateKeyExW({key}) failed: {error}"))
        })?;
        let _guard = KeyGuard(hkey);

        let name_w = wide_null(value_name);
        let (kind, data) = match value {
            RegistryValue::String(text) => (REG_SZ, encode_utf16_nul(text)),
            RegistryValue::Binary(bytes) => (REG_BINARY, bytes.clone()),
        };
        let status = unsafe {
            RegSetValueExW(
                hkey,
                PCWSTR::from_raw(name_w.as_ptr()),
                None,
                kind,
                Some(&data),
            )
        };
        status.ok().map_err(|error| {
            RegistryError::new(format!(
                "RegSetValueExW({key}\\{value_name}) failed: {error}"
            ))
        })
    }

    fn delete_value(
        &mut self,
        hive: RegistryHive,
        key: &str,
        value_name: &str,
    ) -> Result<(), RegistryError> {
        let hive = hive_root(hive);
        let key_w = wide_null(key);
        let mut hkey = HKEY::default();
        let status = unsafe {
            RegOpenKeyExW(
                hive,
                PCWSTR::from_raw(key_w.as_ptr()),
                None,
                KEY_SET_VALUE,
                &mut hkey,
            )
        };
        if status == ERROR_FILE_NOT_FOUND {
            return Ok(());
        }
        status
            .ok()
            .map_err(|error| RegistryError::new(format!("RegOpenKeyExW({key}) failed: {error}")))?;
        let _guard = KeyGuard(hkey);

        let name_w = wide_null(value_name);
        let status = unsafe { RegDeleteValueW(hkey, PCWSTR::from_raw(name_w.as_ptr())) };
        if status == ERROR_FILE_NOT_FOUND || status == ERROR_SUCCESS {
            return Ok(());
        }
        status.ok().map_err(|error| {
            RegistryError::new(format!(
                "RegDeleteValueW({key}\\{value_name}) failed: {error}"
            ))
        })
    }
}

/// Production per-user autostart service for one profile identity.
///
/// `Send` and safe to keep on a worker thread. Preview and isolated identities
/// write only their distinct value name; they can never toggle the installed
/// application's `commandeer` value.
pub struct Autostart {
    service: Mutex<AutostartService<WindowsRegistryAdapter>>,
}

impl Autostart {
    /// Build the autostart service for `identity` using the current executable
    /// path as the quoted HKCU `Run` command.
    pub fn new(identity: &ProfileIdentity) -> anyhow::Result<Self> {
        let executable = std::env::current_exe()
            .context("Could not resolve the current executable for autostart")?;
        let service = AutostartService::new(identity, &executable, WindowsRegistryAdapter)
            .map_err(|error| anyhow::anyhow!(error))?;
        Ok(Self {
            service: Mutex::new(service),
        })
    }

    /// Query whether this profile's Run value exists and is not disabled by a
    /// Task Manager StartupApproved override. Never writes the registry.
    pub fn is_enabled(&self) -> Result<bool, String> {
        self.service
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .is_enabled()
            .map_err(|error| error.to_string())
    }

    /// Enable or disable this profile's autostart entry.
    pub fn set(&self, enabled: bool) -> Result<(), String> {
        self.service
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .set_enabled(enabled)
            .map_err(|error| error.to_string())
    }
}

impl AutostartBackend for Autostart {
    fn get_autostart(&self) -> Result<bool, String> {
        self.is_enabled()
    }

    fn set_autostart(&self, enabled: bool) -> Result<(), String> {
        self.set(enabled)
    }
}

/// Register the `commandeer://` protocol for the installed application.
///
/// Returns `Ok(false)` without touching the registry when `identity` is not the
/// production identity or when the running executable is not the installed
/// `<LocalAppData>\commandeer\commandeer.exe`. Returns `Ok(true)` after writing
/// the description, `URL Protocol`, `DefaultIcon` and `shell\open\command`
/// values under `HKCU\Software\Classes\commandeer`.
pub fn register_protocol(identity: &ProfileIdentity) -> Result<bool, String> {
    if !identity.is_production() {
        return Ok(false);
    }
    let local_app_data = local_app_data_dir()
        .ok_or_else(|| "Could not resolve the local AppData directory".to_string())?;
    let binding = identity
        .protocol_binding(&local_app_data)
        .map_err(|error| error.to_string())?
        .ok_or_else(|| "The production protocol binding is unavailable".to_string())?;
    let running = std::env::current_exe().map_err(|error| error.to_string())?;
    if !same_executable(&running, &binding.executable) {
        return Ok(false);
    }

    let mut registry = WindowsRegistryAdapter;
    write_protocol_values(
        &mut registry,
        binding.registry_key,
        binding.description,
        &binding.executable,
        &binding.open_command,
    )
    .map_err(|error| error.to_string())?;
    Ok(true)
}

fn write_protocol_values(
    registry: &mut WindowsRegistryAdapter,
    registry_key: &str,
    description: &str,
    executable: &Path,
    open_command: &str,
) -> Result<(), RegistryError> {
    let write = |registry: &mut WindowsRegistryAdapter, key: &str, name: &str, value: &str| {
        registry.write_value(
            RegistryHive::CurrentUser,
            key,
            name,
            &RegistryValue::String(value.to_owned()),
        )
    };
    write(registry, registry_key, "", description)?;
    write(registry, registry_key, "URL Protocol", "")?;
    let icon_key = format!(r"{}\DefaultIcon", registry_key);
    write(
        registry,
        &icon_key,
        "",
        &format!("{},0", executable.display()),
    )?;
    let command_key = format!(r"{}\shell\open\command", registry_key);
    write(registry, &command_key, "", open_command)?;
    Ok(())
}

struct KeyGuard(HKEY);

impl Drop for KeyGuard {
    fn drop(&mut self) {
        let _ = unsafe { RegCloseKey(self.0) };
    }
}

fn hive_root(hive: RegistryHive) -> HKEY {
    match hive {
        RegistryHive::CurrentUser => {
            use windows::Win32::System::Registry::HKEY_CURRENT_USER;
            HKEY_CURRENT_USER
        }
    }
}

fn wide_null(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

fn encode_utf16_nul(text: &str) -> Vec<u8> {
    let mut units: Vec<u16> = text.encode_utf16().collect();
    units.push(0);
    units.into_iter().flat_map(u16::to_le_bytes).collect()
}

fn decode_utf16(bytes: &[u8]) -> String {
    let mut units: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u16::from_le_bytes(*pair))
        .collect();
    while units.last() == Some(&0) {
        units.pop();
    }
    String::from_utf16_lossy(&units)
}

fn local_app_data_dir() -> Option<PathBuf> {
    unsafe {
        let path = SHGetKnownFolderPath(&FOLDERID_LocalAppData, KNOWN_FOLDER_FLAG(0), None).ok();
        if let Some(path) = path {
            let converted = path.to_string().ok().map(PathBuf::from);
            CoTaskMemFree(Some(path.0 as *const core::ffi::c_void));
            if let Some(converted) = converted {
                return Some(converted);
            }
        }
    }
    std::env::var_os("LOCALAPPDATA")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

fn same_executable(running: &Path, installed: &Path) -> bool {
    normalize_executable(running) == normalize_executable(installed)
}

fn normalize_executable(path: &Path) -> String {
    let resolved = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let text = resolved.to_string_lossy().replace('/', "\\");
    let text = text
        .strip_prefix(r"\\?\")
        .map(str::to_owned)
        .unwrap_or(text);
    text.to_ascii_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;
    use commandeer_runtime::identity::production_installed_executable;
    use std::time::{SystemTime, UNIX_EPOCH};
    use windows::Win32::{
        Foundation::WIN32_ERROR,
        System::Registry::{HKEY_CURRENT_USER, RegDeleteKeyW, RegDeleteTreeW},
    };

    fn assert_send<T: Send>() {}

    #[test]
    fn autostart_service_is_send_for_worker_use() {
        assert_send::<Autostart>();
        assert_send::<WindowsRegistryAdapter>();
        let preview = ProfileIdentity::preview();
        let _autostart = Autostart::new(&preview).expect("preview autostart service");
        assert_eq!(preview.autostart_value_name(), "commandeer-preview");
    }

    #[test]
    fn protocol_registration_skips_non_production_and_non_installed_executables() {
        assert_eq!(register_protocol(&ProfileIdentity::preview()), Ok(false));
        let isolated = ProfileIdentity::isolated("protocol-test").unwrap();
        assert_eq!(register_protocol(&isolated), Ok(false));
        // The test harness is not the installed executable, so even production
        // identity must skip without writing the real protocol key.
        assert_eq!(register_protocol(&ProfileIdentity::production()), Ok(false));
    }

    #[test]
    fn installed_executable_comparison_normalizes_windows_paths() {
        let local = std::env::temp_dir().join("commandeer-autostart-synthetic-local");
        let installed = production_installed_executable(&local);
        assert!(same_executable(&installed, &installed));
        assert!(same_executable(
            Path::new(&installed.to_string_lossy().to_uppercase()),
            &installed
        ));
        assert!(!same_executable(
            &local.join("other").join("commandeer.exe"),
            &installed
        ));
    }

    struct ThrowawayKey {
        path: String,
    }

    impl Drop for ThrowawayKey {
        fn drop(&mut self) {
            let path_w = wide_null(&self.path);
            unsafe {
                let _: WIN32_ERROR =
                    RegDeleteTreeW(HKEY_CURRENT_USER, PCWSTR::from_raw(path_w.as_ptr()));
                let _: WIN32_ERROR =
                    RegDeleteKeyW(HKEY_CURRENT_USER, PCWSTR::from_raw(path_w.as_ptr()));
            }
        }
    }

    #[test]
    fn registry_adapter_round_trips_string_binary_and_missing_values_in_throwaway_key() {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let key = format!("Software\\commandeer-test-{}-{nonce}", std::process::id());
        let _guard = ThrowawayKey { path: key.clone() };
        let mut adapter = WindowsRegistryAdapter;

        assert_eq!(
            adapter
                .read_value(RegistryHive::CurrentUser, &key, "missing")
                .unwrap(),
            None
        );
        adapter
            .write_value(
                RegistryHive::CurrentUser,
                &key,
                "command",
                &RegistryValue::String("synthetic \"quoted\" value".to_string()),
            )
            .unwrap();
        assert_eq!(
            adapter
                .read_value(RegistryHive::CurrentUser, &key, "command")
                .unwrap(),
            Some(RegistryValue::String(
                "synthetic \"quoted\" value".to_string()
            ))
        );

        adapter
            .write_value(
                RegistryHive::CurrentUser,
                &key,
                "approved",
                &RegistryValue::Binary(vec![0x02, 0, 0, 0, 1, 2, 3]),
            )
            .unwrap();
        assert_eq!(
            adapter
                .read_value(RegistryHive::CurrentUser, &key, "approved")
                .unwrap(),
            Some(RegistryValue::Binary(vec![0x02, 0, 0, 0, 1, 2, 3]))
        );

        adapter
            .delete_value(RegistryHive::CurrentUser, &key, "command")
            .unwrap();
        assert_eq!(
            adapter
                .read_value(RegistryHive::CurrentUser, &key, "command")
                .unwrap(),
            None
        );
        // Deleting a missing value/key succeeds.
        adapter
            .delete_value(RegistryHive::CurrentUser, &key, "command")
            .unwrap();
        adapter
            .delete_value(
                RegistryHive::CurrentUser,
                "Software\\commandeer-test-missing-key",
                "absent",
            )
            .unwrap();
        // Reading a missing key succeeds as None.
        assert_eq!(
            adapter
                .read_value(
                    RegistryHive::CurrentUser,
                    "Software\\commandeer-test-missing-key",
                    "absent"
                )
                .unwrap(),
            None
        );
    }

    #[test]
    fn protocol_values_round_trip_in_throwaway_key() {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let key = format!(
            "Software\\commandeer-test-{}-proto-{nonce}",
            std::process::id()
        );
        let _guard = ThrowawayKey { path: key.clone() };
        let mut adapter = WindowsRegistryAdapter;
        let executable = Path::new(r"C:\Users\fixture\AppData\Local\commandeer\commandeer.exe");
        let open_command = r#""C:\Users\fixture\AppData\Local\commandeer\commandeer.exe" "%1""#;
        write_protocol_values(
            &mut adapter,
            &key,
            "URL:dev.commandeer protocol",
            executable,
            open_command,
        )
        .unwrap();

        let read = |adapter: &mut WindowsRegistryAdapter, subkey: &str, name: &str| {
            adapter
                .read_value(RegistryHive::CurrentUser, subkey, name)
                .unwrap()
        };
        assert_eq!(
            read(&mut adapter, &key, ""),
            Some(RegistryValue::String(
                "URL:dev.commandeer protocol".to_string()
            ))
        );
        assert_eq!(
            read(&mut adapter, &key, "URL Protocol"),
            Some(RegistryValue::String(String::new()))
        );
        assert_eq!(
            read(&mut adapter, &format!(r"{key}\DefaultIcon"), ""),
            Some(RegistryValue::String(format!("{},0", executable.display())))
        );
        assert_eq!(
            read(&mut adapter, &format!(r"{key}\shell\open\command"), ""),
            Some(RegistryValue::String(open_command.to_string()))
        );
    }
}

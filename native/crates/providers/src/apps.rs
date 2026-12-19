//! Applications provider (`src/providers/appLauncher.ts`, Windows behavior).
//!
//! Static commands for installed applications with running-state dots. The
//! reference module owns a localStorage/TTL cache around `list_apps` and
//! `running_app_paths`; the provider crate keeps the pure command conversion
//! here and leaves caching/background refresh to the host.

use std::collections::HashSet;

use commandeer_core::palette::CommandSource;
use serde::{Deserialize, Serialize};

use crate::host::ProviderHost;
use crate::model::{CommandAction, CommandData, ProviderCommand};

/// Reference installed-app list TTL.
pub const APP_LAUNCHER_TTL_MS: u64 = 5 * 60_000;
/// Reference running-state TTL.
pub const RUNNING_APPS_TTL_MS: u64 = 3_000;
/// Reference localStorage cache key.
pub const APPS_CACHE_KEY: &str = "commandeer:apps";

/// Record matching `AppInfo` / the composition root's app entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppInfo {
    pub name: String,
    pub path: String,
}

impl AppInfo {
    pub fn new(name: impl Into<String>, path: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            path: path.into(),
        }
    }
}

/// Port of `appToCommand`.
pub fn app_command(app: &AppInfo, running: &HashSet<String>) -> ProviderCommand {
    let mut command = ProviderCommand::new(format!("app:{}", app.path), &app.name, "app");
    command.description = Some("Application".to_string());
    command.icon_path = Some(app.path.clone());
    command.source = Some(CommandSource::App);
    command.folder_name = Some("Apps".to_string());
    command.action_label = Some("Open".to_string());
    command.running = running.contains(&app.path);
    command.data = CommandData::App { app: app.clone() };
    command.action = Some(CommandAction::RunApp {
        path: app.path.clone(),
    });
    command
}

/// Port of `apps.map(appToCommand)` given the installed apps and running paths.
pub fn app_commands(apps: &[AppInfo], running_paths: &[String]) -> Vec<ProviderCommand> {
    let running: HashSet<String> = running_paths.iter().cloned().collect();
    apps.iter().map(|app| app_command(app, &running)).collect()
}

/// Load installed apps and running paths through the injected host. A
/// `running_app_paths` failure only hides the running dots, matching the
/// reference `.catch(...)` in `refreshRunning`.
pub fn load_app_commands(host: &mut dyn ProviderHost) -> Result<Vec<ProviderCommand>, String> {
    let apps = host.list_apps()?;
    let running = host.running_app_paths().unwrap_or_default();
    Ok(app_commands(&apps, &running))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::{HostRequest, MemoryHost};
    use crate::model::ActivationOutcome;

    #[test]
    fn app_commands_preserve_metadata_and_running_dots() {
        let apps = vec![
            AppInfo::new("Notepad", "C:/Apps/notepad.exe"),
            AppInfo::new("Calc", "shell:AppsFolder\\Microsoft.WindowsCalculator"),
        ];
        let commands = app_commands(&apps, &["C:/Apps/notepad.exe".to_string()]);
        assert_eq!(
            commands
                .iter()
                .map(|command| command.id.as_str())
                .collect::<Vec<_>>(),
            vec![
                "app:C:/Apps/notepad.exe",
                "app:shell:AppsFolder\\Microsoft.WindowsCalculator",
            ]
        );
        let notepad = &commands[0];
        assert_eq!(notepad.label, "Notepad");
        assert_eq!(notepad.description.as_deref(), Some("Application"));
        assert_eq!(notepad.icon, "app");
        assert_eq!(notepad.icon_path.as_deref(), Some("C:/Apps/notepad.exe"));
        assert_eq!(notepad.source, Some(CommandSource::App));
        assert_eq!(notepad.folder_name.as_deref(), Some("Apps"));
        assert_eq!(notepad.action_label.as_deref(), Some("Open"));
        assert!(notepad.running);
        assert_eq!(
            notepad.data,
            CommandData::App {
                app: apps[0].clone()
            }
        );
        assert_eq!(
            notepad.action,
            Some(CommandAction::RunApp {
                path: "C:/Apps/notepad.exe".to_string()
            })
        );
        assert!(!commands[1].running);
        assert!(commands[1].keywords.is_empty());
        assert!(commands[1].aliases.is_empty());
        assert!(notepad.to_palette_item().running);
        assert_eq!(
            notepad.to_palette_item().data,
            commandeer_core::palette::ItemPayload::App {
                name: "Notepad".to_string(),
                path: "C:/Apps/notepad.exe".to_string(),
            }
        );
    }

    #[test]
    fn app_activation_runs_app_and_load_uses_host_requests() {
        let mut host = MemoryHost::new();
        host.apps = vec![AppInfo::new("Notepad", "C:/Apps/notepad.exe")];
        host.running_app_paths = vec!["C:/Apps/notepad.exe".to_string()];
        let commands = load_app_commands(&mut host).unwrap();
        assert!(commands[0].running);
        assert_eq!(
            host.requests,
            vec![HostRequest::ListApps, HostRequest::RunningAppPaths]
        );
        host.requests.clear();
        assert_eq!(
            commands[0].activate(&mut host).unwrap(),
            ActivationOutcome::Done
        );
        assert_eq!(
            host.requests,
            vec![HostRequest::RunApp {
                path: "C:/Apps/notepad.exe".to_string()
            }]
        );

        // A running-path lookup failure still returns the installed apps.
        let mut failing = MemoryHost::new();
        failing.apps = vec![AppInfo::new("Notepad", "C:/Apps/notepad.exe")];
        failing.fail(&HostRequest::RunningAppPaths, "running failed");
        let commands = load_app_commands(&mut failing).unwrap();
        assert_eq!(commands.len(), 1);
        assert!(!commands[0].running);
    }
}

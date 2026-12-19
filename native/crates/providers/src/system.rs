//! Windows System provider: power/session confirmations and appearance modes.
//!
//! Ported from `src/providers/system.ts` at reference commit `91a4244` for the
//! Windows-only GPUI target (Recycle Bin vocabulary, Hibernate present, no
//! macOS hibernate filter). Actions are typed host requests and are never
//! executed here.

use commandeer_core::palette::{CommandSource, PaletteItem};

use crate::host::ProviderHost;
use crate::model::{
    CommandAction, ProviderCommand, ProviderStep, ProviderStepResult, RootStepFactory,
    StepBehavior, SystemActionId,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SystemActionSpec {
    pub id: SystemActionId,
    pub slug: &'static str,
    pub label: &'static str,
    pub description: &'static str,
    pub icon: &'static str,
    pub keywords: &'static [&'static str],
    pub confirm: Option<&'static str>,
}

/// `SYSTEM_COMMANDS` in reference order for Windows.
pub const SYSTEM_ACTION_SPECS: [SystemActionSpec; 7] = [
    SystemActionSpec {
        id: SystemActionId::Lock,
        slug: "lock",
        label: "Lock Screen",
        description: "Lock your computer",
        icon: "lock",
        keywords: &["lock", "screen"],
        confirm: None,
    },
    SystemActionSpec {
        id: SystemActionId::Sleep,
        slug: "sleep",
        label: "Sleep",
        description: "Put your computer to sleep",
        icon: "moon",
        keywords: &["sleep", "suspend"],
        confirm: None,
    },
    SystemActionSpec {
        id: SystemActionId::Hibernate,
        slug: "hibernate",
        label: "Hibernate",
        description: "Hibernate your computer",
        icon: "snowflake",
        keywords: &["hibernate"],
        confirm: None,
    },
    SystemActionSpec {
        id: SystemActionId::Restart,
        slug: "restart",
        label: "Restart",
        description: "Restart your computer",
        icon: "refresh",
        keywords: &["restart", "reboot"],
        confirm: Some("Restart the computer now?"),
    },
    SystemActionSpec {
        id: SystemActionId::Shutdown,
        slug: "shutdown",
        label: "Shut Down",
        description: "Shut down your computer",
        icon: "power",
        keywords: &["shutdown", "power off", "turn off"],
        confirm: Some("Shut down the computer now?"),
    },
    SystemActionSpec {
        id: SystemActionId::Logout,
        slug: "logout",
        label: "Log Out",
        description: "Log out of your account",
        icon: "logout",
        keywords: &["logout", "sign out"],
        confirm: Some("Log out of this session? Unsaved work will be lost."),
    },
    SystemActionSpec {
        id: SystemActionId::EmptyTrash,
        slug: "empty-trash",
        label: "Empty Trash",
        description: "Empty the recycle bin",
        icon: "trash",
        keywords: &["trash", "recycle bin", "empty"],
        confirm: Some("Permanently delete everything in the Recycle Bin?"),
    },
];

pub fn system_action_spec(action: SystemActionId) -> &'static SystemActionSpec {
    SYSTEM_ACTION_SPECS
        .iter()
        .find(|spec| spec.id == action)
        .expect("all SystemActionId variants have a spec")
}

fn action_command(spec: &SystemActionSpec) -> ProviderCommand {
    let mut command = ProviderCommand::new(format!("system:{}", spec.slug), spec.label, spec.icon);
    command.description = Some(spec.description.to_string());
    command.source = Some(CommandSource::System);
    command.folder_name = Some("System".to_string());
    command.keywords = spec
        .keywords
        .iter()
        .map(|word| (*word).to_string())
        .collect();
    if spec.confirm.is_some() {
        command.root_step = Some(RootStepFactory::SystemConfirm { action: spec.id });
    } else {
        command.action = Some(CommandAction::SystemAction { action: spec.id });
    }
    command
}

/// Port of `systemProvider.getCommands()` for the Windows target.
pub fn system_commands() -> Vec<ProviderCommand> {
    let mut commands: Vec<ProviderCommand> =
        SYSTEM_ACTION_SPECS.iter().map(action_command).collect();

    let mut dark_on = ProviderCommand::new("system:dark-mode-on", "Enable Dark Mode", "moon");
    dark_on.description = Some("Switch the system to dark appearance".to_string());
    dark_on.source = Some(CommandSource::System);
    dark_on.folder_name = Some("System".to_string());
    dark_on.keywords = ["dark", "mode", "appearance", "theme"]
        .into_iter()
        .map(str::to_string)
        .collect();
    dark_on.action = Some(CommandAction::SetDarkMode { enabled: true });
    commands.push(dark_on);

    let mut dark_off = ProviderCommand::new("system:dark-mode-off", "Enable Light Mode", "sun");
    dark_off.description = Some("Switch the system to light appearance".to_string());
    dark_off.source = Some(CommandSource::System);
    dark_off.folder_name = Some("System".to_string());
    dark_off.keywords = ["light", "mode", "appearance", "theme"]
        .into_iter()
        .map(str::to_string)
        .collect();
    dark_off.action = Some(CommandAction::SetDarkMode { enabled: false });
    commands.push(dark_off);

    commands
}

pub(crate) fn system_confirm_step(action: SystemActionId) -> ProviderStep {
    let spec = system_action_spec(action);
    let confirm = spec.confirm.unwrap_or("");
    ProviderStep::new(
        format!("system:{}:confirm", spec.slug),
        spec.label,
        confirm,
        None,
        StepBehavior::SystemConfirm { action },
    )
}

pub(crate) fn load_confirm(action: SystemActionId) -> Vec<PaletteItem> {
    let spec = system_action_spec(action);
    vec![
        PaletteItem {
            id: "confirm".into(),
            label: spec.label.to_string(),
            sublabel: spec.confirm.map(str::to_string),
            icon: spec.icon.to_string(),
            action_label: Some("Confirm".to_string()),
            ..PaletteItem::default()
        },
        PaletteItem {
            id: "cancel".into(),
            label: "Cancel".to_string(),
            icon: "x".to_string(),
            action_label: Some("Cancel".to_string()),
            ..PaletteItem::default()
        },
    ]
}

pub(crate) fn select_confirm_item(
    item: &PaletteItem,
    action: SystemActionId,
    host: &mut dyn ProviderHost,
) -> Result<ProviderStepResult, String> {
    if item.id.as_str() != "confirm" {
        return Ok(ProviderStepResult::Pop);
    }
    host.system_action(action)?;
    Ok(ProviderStepResult::Done)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::{HostRequest, MemoryHost};
    use crate::model::{ActivationOutcome, RootActivation};

    #[test]
    fn commands_match_windows_reference_order_labels_ids_and_confirm_flags() {
        let commands = system_commands();
        assert_eq!(
            commands
                .iter()
                .map(|command| command.id.as_str())
                .collect::<Vec<_>>(),
            vec![
                "system:lock",
                "system:sleep",
                "system:hibernate",
                "system:restart",
                "system:shutdown",
                "system:logout",
                "system:empty-trash",
                "system:dark-mode-on",
                "system:dark-mode-off",
            ]
        );

        assert_eq!(commands[0].label, "Lock Screen");
        assert_eq!(
            commands[0].description.as_deref(),
            Some("Lock your computer")
        );
        assert_eq!(commands[0].icon, "lock");
        assert_eq!(commands[0].source, Some(CommandSource::System));
        assert_eq!(commands[0].folder_name.as_deref(), Some("System"));
        assert_eq!(commands[0].keywords, vec!["lock", "screen"]);
        assert_eq!(
            commands[0].action,
            Some(CommandAction::SystemAction {
                action: SystemActionId::Lock
            })
        );
        assert_eq!(commands[0].root_step, None);

        // Hibernate is retained on the Windows target.
        assert_eq!(commands[2].label, "Hibernate");
        assert_eq!(commands[2].icon, "snowflake");

        // Windows vocabulary: "Recycle Bin", not "Trash".
        let trash = &commands[6];
        assert_eq!(trash.description.as_deref(), Some("Empty the recycle bin"));
        let confirm = system_action_spec(SystemActionId::EmptyTrash)
            .confirm
            .unwrap();
        assert_eq!(confirm, "Permanently delete everything in the Recycle Bin?");
        assert_eq!(
            trash.root_step,
            Some(RootStepFactory::SystemConfirm {
                action: SystemActionId::EmptyTrash
            })
        );
        assert_eq!(trash.action, None);

        let dark_on = &commands[7];
        assert_eq!(dark_on.label, "Enable Dark Mode");
        assert_eq!(dark_on.icon, "moon");
        assert_eq!(
            dark_on.action,
            Some(CommandAction::SetDarkMode { enabled: true })
        );
        let dark_off = &commands[8];
        assert_eq!(dark_off.label, "Enable Light Mode");
        assert_eq!(dark_off.icon, "sun");
        assert_eq!(
            dark_off.action,
            Some(CommandAction::SetDarkMode { enabled: false })
        );
    }

    #[test]
    fn destructive_confirm_step_loads_confirm_cancel_and_only_runs_on_confirm() {
        let step = ProviderStep::system_confirm(SystemActionId::Restart);
        assert_eq!(step.id, "system:restart:confirm");
        assert_eq!(step.label, "Restart");
        assert_eq!(step.placeholder, "Restart the computer now?");
        assert!(step.capabilities().has_load);

        let mut host = MemoryHost::new();
        let items = step.load(&mut host).unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].id.as_str(), "confirm");
        assert_eq!(items[0].label, "Restart");
        assert_eq!(
            items[0].sublabel.as_deref(),
            Some("Restart the computer now?")
        );
        assert_eq!(items[0].icon, "refresh");
        assert_eq!(items[0].action_label.as_deref(), Some("Confirm"));
        assert_eq!(items[1].id.as_str(), "cancel");
        assert_eq!(items[1].label, "Cancel");
        assert_eq!(items[1].icon, "x");
        assert_eq!(items[1].action_label.as_deref(), Some("Cancel"));

        assert_eq!(
            step.on_select(&items[1], &mut host).unwrap(),
            ProviderStepResult::Pop
        );
        assert!(host.requests.is_empty());

        assert_eq!(
            step.on_select(&items[0], &mut host).unwrap(),
            ProviderStepResult::Done
        );
        assert_eq!(
            host.requests,
            vec![HostRequest::SystemAction(SystemActionId::Restart)]
        );
    }

    #[test]
    fn direct_system_and_appearance_actions_emit_typed_host_requests() {
        let commands = system_commands();
        let lock = &commands[0];
        assert_eq!(
            lock.activation(),
            RootActivation::Action(CommandAction::SystemAction {
                action: SystemActionId::Lock
            })
        );
        let mut host = MemoryHost::new();
        assert_eq!(lock.activate(&mut host).unwrap(), ActivationOutcome::Done);
        assert_eq!(
            host.requests,
            vec![HostRequest::SystemAction(SystemActionId::Lock)]
        );

        let dark = &commands[8];
        let mut host = MemoryHost::new();
        assert_eq!(dark.activate(&mut host).unwrap(), ActivationOutcome::Done);
        assert_eq!(
            host.requests,
            vec![HostRequest::SetDarkMode { enabled: false }]
        );

        // Errors surface as errors instead of looking successful.
        let mut failing = MemoryHost::new();
        failing.fail(&HostRequest::SystemAction(SystemActionId::Lock), "denied");
        assert_eq!(lock.activate(&mut failing).unwrap_err(), "denied");
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn action_ids_map_to_the_windows_service_enum() {
        use commandeer_windows::system::SystemAction;
        assert!(matches!(
            SystemActionId::Lock.to_windows_action(),
            SystemAction::Lock
        ));
        assert!(matches!(
            SystemActionId::EmptyTrash.to_windows_action(),
            SystemAction::EmptyTrash
        ));
        assert_eq!(SystemActionId::Hibernate.as_str(), "hibernate");
    }
}

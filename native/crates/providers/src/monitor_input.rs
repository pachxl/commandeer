//! Monitor input switching provider (`src/providers/monitorInput.ts`, Windows).
//!
//! Hardware-gated DDC/CI VCP 0x60 commands: one browse command plus a
//! search-only direct command per monitor × input. The host owns all DDC
//! traffic; this module only builds commands, step items and requests.

use std::collections::BTreeMap;

use commandeer_core::palette::{CommandSource, ItemPayload, PaletteAccessory, PaletteItem};
use serde::{Deserialize, Serialize};

use crate::host::ProviderHost;
use crate::model::{
    CommandAction, CommandData, ProviderCommand, ProviderStepResult, RootStepFactory,
};

pub const MONITOR_INPUT_COMMAND_ID: &str = "monitor-input:switch";

const BASE_KEYWORDS: [&str; 9] = [
    "monitor",
    "display",
    "screen",
    "input",
    "source",
    "switch",
    "ddc",
    "asus",
    "displaywidget",
];

/// Record matching `MonitorInput` in `src/lib/tauri.ts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MonitorInput {
    pub value: u8,
    pub label: String,
}

/// Record matching `MonitorInputs` in `src/lib/tauri.ts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MonitorInputs {
    pub id: String,
    pub name: String,
    pub position: String,
    pub current: Option<u8>,
    pub inputs: Vec<MonitorInput>,
}

#[cfg(target_os = "windows")]
impl From<commandeer_windows::monitor_input::MonitorInput> for MonitorInput {
    fn from(input: commandeer_windows::monitor_input::MonitorInput) -> Self {
        Self {
            value: input.value,
            label: input.label,
        }
    }
}

#[cfg(target_os = "windows")]
impl From<commandeer_windows::monitor_input::MonitorInputs> for MonitorInputs {
    fn from(monitor: commandeer_windows::monitor_input::MonitorInputs) -> Self {
        Self {
            id: monitor.id,
            name: monitor.name,
            position: monitor.position,
            current: monitor.current,
            inputs: monitor.inputs.into_iter().map(MonitorInput::from).collect(),
        }
    }
}

fn input_keywords(input: &MonitorInput) -> Vec<String> {
    let label = input.label.to_lowercase();
    let mut words = vec![label.clone()];
    if label.starts_with("displayport") {
        words.push("dp".to_string());
        words.push(label.replacen("displayport ", "dp", 1));
    }
    if label.starts_with("hdmi") {
        words.push("hdmi".to_string());
        words.push(label.replacen(' ', "", 1));
    }
    words
}

fn position_keywords(monitor: &MonitorInputs) -> Vec<String> {
    monitor
        .position
        .to_lowercase()
        .split(" · ")
        .map(str::to_string)
        .collect()
}

/// Port of `monitorNames`: append the desk position only when two monitors
/// share a model name.
pub fn monitor_names(monitors: &[MonitorInputs]) -> BTreeMap<String, String> {
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    for monitor in monitors {
        *counts.entry(monitor.name.as_str()).or_insert(0) += 1;
    }
    monitors
        .iter()
        .map(|monitor| {
            let name = if counts.get(monitor.name.as_str()).copied().unwrap_or(0) > 1 {
                format!("{} ({})", monitor.name, monitor.position)
            } else {
                monitor.name.clone()
            };
            (monitor.id.clone(), name)
        })
        .collect()
}

/// Port of `monitorInputCommands(monitors)`.
pub fn monitor_input_commands(monitors: &[MonitorInputs]) -> Vec<ProviderCommand> {
    if monitors.is_empty() {
        return Vec::new();
    }
    let names = monitor_names(monitors);
    let mut browse =
        ProviderCommand::new(MONITOR_INPUT_COMMAND_ID, "Switch Monitor Input", "monitor");
    browse.description =
        Some("Change a monitor’s input source (HDMI, DisplayPort, …) over DDC/CI".to_string());
    browse.source = Some(CommandSource::System);
    browse.folder_name = Some("System".to_string());
    let mut browse_keywords: Vec<String> = BASE_KEYWORDS
        .iter()
        .map(|word| (*word).to_string())
        .collect();
    browse_keywords.extend(
        ["hdmi", "displayport", "dp"]
            .into_iter()
            .map(str::to_string),
    );
    browse.keywords = browse_keywords;
    browse.root_step = Some(RootStepFactory::MonitorInputList);

    let mut commands = vec![browse];
    for monitor in monitors {
        for input in &monitor.inputs {
            let name = names
                .get(&monitor.id)
                .cloned()
                .unwrap_or_else(|| monitor.name.clone());
            let mut command = ProviderCommand::new(
                format!("monitor-input:{}:{}", monitor.id, input.value),
                format!("Switch {name} to {}", input.label),
                "monitor",
            );
            command.description = Some(format!("{} monitor", monitor.position));
            command.source = Some(CommandSource::System);
            command.folder_name = Some("System".to_string());
            command.search_only = true;
            let mut keywords: Vec<String> = BASE_KEYWORDS
                .iter()
                .map(|word| (*word).to_string())
                .collect();
            keywords.extend(input_keywords(input));
            keywords.extend(position_keywords(monitor));
            command.keywords = keywords;
            command.action_label = Some("Switch".to_string());
            command.data = CommandData::MonitorInput {
                monitor_id: monitor.id.clone(),
                value: input.value,
            };
            command.action = Some(CommandAction::SetMonitorInput {
                monitor_id: monitor.id.clone(),
                value: input.value,
            });
            commands.push(command);
        }
    }
    commands
}

/// Load cached monitor inputs (no DDC traffic) and build the provider commands.
pub fn load_monitor_input_commands(
    host: &mut dyn ProviderHost,
) -> Result<Vec<ProviderCommand>, String> {
    let monitors = host.cached_monitor_inputs()?;
    Ok(monitor_input_commands(&monitors))
}

pub(crate) fn load_items(host: &mut dyn ProviderHost) -> Result<Vec<PaletteItem>, String> {
    let monitors = host.list_monitor_inputs()?;
    let mut items = Vec::new();
    for monitor in &monitors {
        for input in &monitor.inputs {
            let mut keywords = input_keywords(input);
            keywords.push(monitor.name.clone());
            keywords.extend(position_keywords(monitor));
            let accessories = if monitor.current == Some(input.value) {
                vec![PaletteAccessory {
                    text: Some("Current".to_string()),
                    icon: None,
                    color: None,
                }]
            } else {
                Vec::new()
            };
            items.push(PaletteItem {
                id: format!("monitor-input:item:{}:{}", monitor.id, input.value).into(),
                label: input.label.clone(),
                sublabel: Some(format!("{} · {}", monitor.name, monitor.position)),
                icon: "monitor".to_string(),
                action_label: Some("Switch".to_string()),
                keywords,
                accessories,
                data: ItemPayload::MonitorInput {
                    monitor_id: monitor.id.clone(),
                    value: input.value,
                },
                ..PaletteItem::default()
            });
        }
    }
    Ok(items)
}

pub(crate) fn select_input(
    item: &PaletteItem,
    host: &mut dyn ProviderHost,
) -> Result<ProviderStepResult, String> {
    let ItemPayload::MonitorInput { monitor_id, value } = &item.data else {
        return Err("monitor input item has no input payload".to_string());
    };
    host.set_monitor_input(monitor_id, *value)?;
    Ok(ProviderStepResult::Done)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::{HostRequest, MemoryHost};
    use crate::model::{ActivationOutcome, RootActivation};

    fn monitor(id: &str, name: &str, position: &str) -> MonitorInputs {
        MonitorInputs {
            id: id.to_string(),
            name: name.to_string(),
            position: position.to_string(),
            current: None,
            inputs: vec![
                MonitorInput {
                    value: 0x0f,
                    label: "DisplayPort 1".to_string(),
                },
                MonitorInput {
                    value: 0x11,
                    label: "HDMI 1".to_string(),
                },
            ],
        }
    }

    #[test]
    fn input_keywords_strip_only_the_first_hdmi_space() {
        let one = MonitorInput {
            value: 1,
            label: "HDMI 1".into(),
        };
        assert!(input_keywords(&one).contains(&"hdmi1".to_string()));
        let two = MonitorInput {
            value: 2,
            label: "HDMI 2 1".into(),
        };
        let words = input_keywords(&two);
        assert!(words.contains(&"hdmi2 1".to_string()));
        assert!(!words.contains(&"hdmi21".to_string()));
    }

    #[test]
    fn stays_hidden_when_no_monitor_supports_input_select() {
        assert_eq!(monitor_input_commands(&[]), Vec::new());
    }

    #[test]
    fn adds_one_browse_command_plus_a_search_only_command_per_input() {
        let cmds = monitor_input_commands(&[monitor("a", "XG27AQDMG", "Main · Left")]);
        assert_eq!(
            cmds.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(),
            vec![
                "monitor-input:switch",
                "monitor-input:a:15",
                "monitor-input:a:17"
            ]
        );
        assert_eq!(cmds[2].label, "Switch XG27AQDMG to HDMI 1");
        assert!(cmds[1..].iter().all(|c| c.search_only));
        assert!(cmds[1].keywords.contains(&"dp".to_string()));
        assert!(cmds[1].keywords.contains(&"left".to_string()));
        assert_eq!(cmds[1].description.as_deref(), Some("Main · Left monitor"));
        assert_eq!(cmds[0].label, "Switch Monitor Input");
        assert_eq!(
            cmds[0].description.as_deref(),
            Some("Change a monitor’s input source (HDMI, DisplayPort, …) over DDC/CI")
        );
        assert_eq!(cmds[0].action_label, None);
        assert_eq!(cmds[0].folder_name.as_deref(), Some("System"));
        assert_eq!(cmds[1].keywords[0], "monitor");
        assert_eq!(
            cmds[1].action,
            Some(CommandAction::SetMonitorInput {
                monitor_id: "a".to_string(),
                value: 0x0f
            })
        );
    }

    #[test]
    fn disambiguates_identical_models_by_desk_position() {
        let names = monitor_names(&[
            monitor("a", "VG279Q", "Main · Left"),
            monitor("b", "VG279Q", "Right"),
        ]);
        assert_eq!(names.get("b").map(String::as_str), Some("VG279Q (Right)"));
        assert_eq!(
            monitor_names(&[monitor("a", "VG279Q", "Main · Left")])
                .get("a")
                .map(String::as_str),
            Some("VG279Q")
        );
    }

    #[test]
    fn browse_step_loads_fresh_inputs_and_switches_selected_input() {
        let step = RootStepFactory::MonitorInputList.build();
        assert_eq!(step.id, "monitor-input:list");
        assert_eq!(step.label, "Switch Monitor Input");
        assert_eq!(step.placeholder, "Choose an input...");
        assert_eq!(step.icon, None);
        assert!(step.capabilities().has_load);

        let mut host = MemoryHost::new();
        let mut m = monitor("a", "XG27AQDMG", "Main · Left");
        m.current = Some(0x11);
        host.monitor_inputs = vec![m];
        let items = step.load(&mut host).unwrap();
        assert_eq!(host.requests, vec![HostRequest::ListMonitorInputs]);
        assert_eq!(items.len(), 2);
        let dp = &items[0];
        assert_eq!(dp.id.as_str(), "monitor-input:item:a:15");
        assert_eq!(dp.label, "DisplayPort 1");
        assert_eq!(dp.sublabel.as_deref(), Some("XG27AQDMG · Main · Left"));
        assert_eq!(dp.icon, "monitor");
        assert_eq!(dp.action_label.as_deref(), Some("Switch"));
        assert!(dp.keywords.contains(&"dp1".to_string()));
        assert!(dp.keywords.contains(&"left".to_string()));
        assert_eq!(dp.accessories, Vec::new());
        assert_eq!(
            dp.data,
            ItemPayload::MonitorInput {
                monitor_id: "a".to_string(),
                value: 0x0f
            }
        );
        let hdmi = &items[1];
        assert_eq!(
            hdmi.accessories,
            vec![PaletteAccessory {
                text: Some("Current".to_string()),
                icon: None,
                color: None,
            }]
        );
        assert_eq!(hdmi.keywords[0], "hdmi 1");
        assert!(hdmi.keywords.contains(&"hdmi1".to_string()));

        host.requests.clear();
        assert_eq!(
            step.on_select(&items[1], &mut host).unwrap(),
            ProviderStepResult::Done
        );
        assert_eq!(
            host.requests,
            vec![HostRequest::SetMonitorInput {
                monitor_id: "a".to_string(),
                value: 0x11
            }]
        );
    }

    #[test]
    fn provider_commands_use_cached_inputs_and_direct_activation_switches() {
        let mut host = MemoryHost::new();
        assert!(load_monitor_input_commands(&mut host).unwrap().is_empty());
        assert_eq!(host.requests, vec![HostRequest::CachedMonitorInputs]);

        host.monitor_inputs = vec![monitor("a", "XG27AQDMG", "Main · Left")];
        let commands = load_monitor_input_commands(&mut host).unwrap();
        assert_eq!(commands.len(), 3);
        assert_eq!(
            commands[0].activation(),
            RootActivation::PushStep(Box::new(RootStepFactory::MonitorInputList.build()))
        );
        host.requests.clear();
        assert_eq!(
            commands[1].activate(&mut host).unwrap(),
            ActivationOutcome::Done
        );
        assert_eq!(
            host.requests,
            vec![HostRequest::SetMonitorInput {
                monitor_id: "a".to_string(),
                value: 0x0f
            }]
        );
    }
}

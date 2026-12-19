//! Script folders/commands, metadata, argument requirements and web search.
//!
//! Ported from `src/commands/index.ts` (Windows behavior) and the script
//! metadata parser in `commandeer-services::scripts`. Discovery itself stays in
//! `ScriptService`; this module only converts synthetic/current [`ScriptInfo`]
//! records into palette commands and steps.

use commandeer_core::palette::{
    CommandSource, ItemPayload, PaletteAccessory, PaletteItem, encode_uri_component,
};
use commandeer_services::{ScriptArgument, ScriptInfo, ScriptMetadata, ScriptService};

use crate::model::{
    CommandAction, CommandData, ProviderCommand, ProviderStep, ProviderStepResult, RootStepFactory,
};
use crate::util::item_text_data;

/// Named icons from `src/components/Icon.tsx` at reference commit `91a4244`.
const BUILTIN_ICON_NAMES: &[&str] = &[
    "search",
    "file",
    "app",
    "window",
    "calculator",
    "system",
    "settings",
    "quicklink",
    "note",
    "snippet",
    "script",
    "folder",
    "lock",
    "moon",
    "sun",
    "snowflake",
    "refresh",
    "power",
    "logout",
    "trash",
    "plus",
    "edit",
    "save",
    "chart",
    "gamepad",
    "copy",
    "bookmark",
    "pin",
    "eye",
    "cpu",
    "keyboard",
    "clock",
    "camera",
    "volume",
    "volume-off",
    "monitor",
    "x",
    "scale",
    "layout",
];

pub fn is_builtin_icon(name: &str) -> bool {
    BUILTIN_ICON_NAMES.contains(&name)
}

/// Typed requirement derived from one `@vicinae.argumentN` declaration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScriptArgumentRequirement {
    /// 1-based position (1..=3).
    pub index: u8,
    /// Raw `arg_type` string (`text`, `password`, `dropdown`, ...).
    pub arg_type: String,
    pub placeholder: Option<String>,
    pub required: bool,
    /// Dropdown `(title, value)` options in declaration order.
    pub options: Vec<(String, String)>,
}

impl ScriptArgumentRequirement {
    pub fn is_required(&self) -> bool {
        self.required
    }

    pub fn is_password(&self) -> bool {
        self.arg_type == "password"
    }

    pub fn is_dropdown(&self) -> bool {
        self.arg_type == "dropdown"
    }
}

impl From<&ScriptArgument> for ScriptArgumentRequirement {
    fn from(argument: &ScriptArgument) -> Self {
        Self {
            index: argument.index,
            arg_type: argument.arg_type.clone(),
            placeholder: argument.placeholder.clone(),
            required: !argument.optional,
            options: argument.data.clone(),
        }
    }
}

/// Ordered metadata argument requirements. The legacy command conversion does
/// not execute arguments (and `run_script` takes only a path); the requirements
/// are surfaced here so the catalog preserves them without inventing a UI flow.
pub fn script_argument_requirements(script: &ScriptInfo) -> Vec<ScriptArgumentRequirement> {
    let mut requirements: Vec<ScriptArgumentRequirement> = script
        .metadata
        .iter()
        .flat_map(|metadata| metadata.arguments.iter())
        .map(ScriptArgumentRequirement::from)
        .collect();
    requirements.sort_by_key(|argument| argument.index);
    requirements
}

pub fn script_has_arguments(script: &ScriptInfo) -> bool {
    script
        .metadata
        .as_ref()
        .is_some_and(|metadata| !metadata.arguments.is_empty())
}

pub fn script_required_argument_indexes(script: &ScriptInfo) -> Vec<u8> {
    script_argument_requirements(script)
        .into_iter()
        .filter(|argument| argument.required)
        .map(|argument| argument.index)
        .collect()
}

/// Inline script polling descriptor consumed by the palette's focus-only
/// poller (`src/hooks/useInlineScripts.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InlineScript {
    pub path: String,
    pub refresh_seconds: u64,
}

/// `scripts.filter(s => !s.is_folder && s.metadata?.mode === 'inline' &&
/// s.metadata.refresh_seconds != null)` in discovery order.
pub fn inline_scripts(scripts: &[ScriptInfo]) -> Vec<InlineScript> {
    scripts
        .iter()
        .filter(|script| !script.is_folder)
        .filter_map(|script| {
            let metadata = script.metadata.as_ref()?;
            if metadata.mode.as_deref() != Some("inline") {
                return None;
            }
            let refresh_seconds = metadata.refresh_seconds?;
            Some(InlineScript {
                path: script.path.clone(),
                refresh_seconds,
            })
        })
        .collect()
}

pub fn script_title(script: &ScriptInfo) -> String {
    script
        .metadata
        .as_ref()
        .and_then(|metadata| metadata.title.clone())
        .unwrap_or_else(|| script.name.clone())
}

/// Named metadata icon wins only when the name is in the built-in icon
/// library; otherwise the sibling PNG data URL or `script` fallback is used.
pub fn script_icon(script: &ScriptInfo) -> String {
    if let Some(named) = script
        .metadata
        .as_ref()
        .and_then(|metadata| metadata.icon_name.as_deref())
        && is_builtin_icon(named)
    {
        return named.to_string();
    }
    script.icon.clone().unwrap_or_else(|| "script".to_string())
}

/// Badge for an explicitly declared non-empty mode (`silent` default and empty
/// strings get no badge, mirroring JavaScript truthiness).
pub fn script_accessories(script: &ScriptInfo) -> Vec<PaletteAccessory> {
    script
        .metadata
        .as_ref()
        .and_then(|metadata| metadata.mode.as_deref())
        .filter(|mode| !mode.is_empty())
        .map(|mode| {
            vec![PaletteAccessory {
                text: Some(mode.to_string()),
                icon: None,
                color: None,
            }]
        })
        .unwrap_or_default()
}

pub fn inline_refresh_key(script: &ScriptInfo) -> Option<String> {
    let metadata = script.metadata.as_ref()?;
    (metadata.mode.as_deref() == Some("inline") && metadata.refresh_seconds.is_some())
        .then(|| script.path.clone())
}

/// Whether the script header declares `needsConfirmation true`.
pub fn script_needs_confirmation(script: &ScriptInfo) -> bool {
    script
        .metadata
        .as_ref()
        .is_some_and(|metadata| metadata.needs_confirmation)
}

fn needs_confirmation(script: &ScriptInfo) -> bool {
    script_needs_confirmation(script)
}

/// Port of `scriptsToCommands`: folders, loose scripts, metadata, confirmation
/// steps, inline refresh keys and exact legacy ordering/data.
pub fn scripts_to_commands(scripts: &[ScriptInfo]) -> Vec<ProviderCommand> {
    let mut commands = Vec::new();

    for script in scripts {
        if script.is_folder {
            let folder_name = script.name.clone();
            let folder_scripts: Vec<ScriptInfo> = scripts
                .iter()
                .filter(|candidate| candidate.folder.as_deref() == Some(folder_name.as_str()))
                .cloned()
                .collect();
            let mut command = ProviderCommand::new(
                format!("folder:{folder_name}"),
                folder_name.clone(),
                script.icon.clone().unwrap_or_else(|| "folder".to_string()),
            );
            command.source = Some(CommandSource::Script);
            command.is_folder = true;
            command.root_step = Some(RootStepFactory::ScriptFolder {
                folder_name,
                scripts: folder_scripts,
            });
            commands.push(command);
        } else {
            let live_key = inline_refresh_key(script);
            let metadata = script.metadata.as_ref();
            let mut command = ProviderCommand::new(
                format!("script:{}", script.path),
                script_title(script),
                script_icon(script),
            );
            command.description = metadata.and_then(|metadata| metadata.description.clone());
            command.source = Some(CommandSource::Script);
            command.folder_name = script.folder.clone();
            command.keywords = metadata
                .map(|metadata| metadata.keywords.clone())
                .unwrap_or_default();
            command.accessories = script_accessories(script);
            command.live_output_key = live_key.clone();
            command.action_label = live_key.map(|_| "Refresh".to_string());
            command.data = CommandData::Script {
                script: Box::new(script.clone()),
            };
            if needs_confirmation(script) {
                command.root_step = Some(RootStepFactory::ScriptConfirm {
                    script: Box::new(script.clone()),
                });
            } else {
                command.action = Some(CommandAction::RunScript {
                    path: script.path.clone(),
                });
            }
            commands.push(command);
        }
    }

    commands
}

fn script_list_item(script: &ScriptInfo) -> PaletteItem {
    let metadata = script.metadata.as_ref();
    PaletteItem {
        id: format!("script:{}", script.path).into(),
        label: script_title(script),
        sublabel: metadata.and_then(|metadata| metadata.description.clone()),
        icon: script_icon(script),
        keywords: metadata
            .map(|metadata| metadata.keywords.clone())
            .unwrap_or_default(),
        accessories: script_accessories(script),
        live_output_key: inline_refresh_key(script),
        data: ItemPayload::Text(script.path.clone()),
        ..PaletteItem::default()
    }
}

pub(crate) fn load_script_folder(_folder_name: &str, scripts: &[ScriptInfo]) -> Vec<PaletteItem> {
    scripts.iter().map(script_list_item).collect()
}

pub(crate) fn load_script_confirm(script: &ScriptInfo) -> Vec<PaletteItem> {
    let title = script_title(script);
    vec![
        PaletteItem {
            id: "confirm".into(),
            label: format!("Run {title}"),
            sublabel: Some("Press Enter to confirm".to_string()),
            icon: "script".to_string(),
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

pub(crate) fn select_script_folder_item(
    item: &PaletteItem,
    scripts: &[ScriptInfo],
    host: &mut dyn crate::host::ProviderHost,
) -> Result<ProviderStepResult, String> {
    let path = item_text_data(item)
        .map(str::to_owned)
        .or_else(|| item.id.as_str().strip_prefix("script:").map(str::to_owned))
        .ok_or_else(|| "script item has no path".to_string())?;
    if let Some(script) = scripts.iter().find(|script| script.path == path)
        && needs_confirmation(script)
    {
        return Ok(ProviderStepResult::Push(ProviderStep::script_confirm(
            script.clone(),
        )));
    }
    host.run_script(&path)?;
    Ok(ProviderStepResult::Done)
}

pub(crate) fn select_script_confirm_item(
    item: &PaletteItem,
    script: &ScriptInfo,
    host: &mut dyn crate::host::ProviderHost,
) -> Result<ProviderStepResult, String> {
    if item.id.as_str() != "confirm" {
        return Ok(ProviderStepResult::Pop);
    }
    host.run_script(&script.path)?;
    Ok(ProviderStepResult::Done)
}

/// Optional web-search command (feature-gated by
/// `FeatureFlags::web_search` in the legacy root assembly).
pub fn web_search_command() -> ProviderCommand {
    let mut command = ProviderCommand::new("builtin:search", "Search", "search");
    command.description = Some("Search the web".to_string());
    command.folder_name = Some("Tools".to_string());
    command.action_label = Some("Open".to_string());
    command.root_step = Some(RootStepFactory::WebSearchInput);
    command
}

/// Web search input `onCommitQuery`: no trimming; JavaScript
/// `encodeURIComponent` escaping (the shared core implementation).
pub(crate) fn commit_web_search_query(
    query: &str,
    host: &mut dyn crate::host::ProviderHost,
) -> Result<ProviderStepResult, String> {
    let url = format!(
        "https://www.google.com/search?q={}",
        encode_uri_component(query)
    );
    host.open_url(&url)?;
    Ok(ProviderStepResult::Done)
}

/// Discovery result pairing the raw `ScriptInfo` records (for the cold-start
/// cache and inline polling) with their converted root commands.
#[derive(Debug, Clone, PartialEq)]
pub struct ScriptDiscovery {
    pub scripts: Vec<ScriptInfo>,
    pub commands: Vec<ProviderCommand>,
}

/// Discovery through the current `commandeer-services` scanner. Call on a
/// worker; tests inject synthetic `ScriptInfo` records through
/// [`scripts_to_commands`] instead of touching a real scripts directory.
pub fn discover_script_commands(
    service: &ScriptService,
    scripts_dir: &str,
) -> Result<ScriptDiscovery, String> {
    let scripts = service.list_scripts(scripts_dir)?;
    let commands = scripts_to_commands(&scripts);
    Ok(ScriptDiscovery { scripts, commands })
}

/// Read-only convenience for metadata fields that have no root-command UI.
pub fn script_metadata(script: &ScriptInfo) -> Option<&ScriptMetadata> {
    script.metadata.as_ref()
}

/// Root assembly prefix for scripts and the optional web-search command.
pub fn legacy_root_prefix(
    scripts: &[ScriptInfo],
    features: &crate::model::FeatureFlags,
) -> Vec<ProviderCommand> {
    let mut commands = scripts_to_commands(scripts);
    if features.web_search {
        commands.push(web_search_command());
    }
    commands
}

/// Semantic helper for the three input kinds accepted by the script parser.
pub fn argument_kind_is_known(arg_type: &str) -> bool {
    matches!(arg_type, "text" | "password" | "dropdown")
}

/// Convenience helper for active inline script descriptors.
pub fn is_inline_script(script: &ScriptInfo) -> bool {
    matches!(script.metadata.as_ref(), Some(metadata) if metadata.mode.as_deref() == Some("inline") && metadata.refresh_seconds.is_some())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::{HostRequest, MemoryHost};
    use crate::model::{ActivationOutcome, ToastTone};
    use commandeer_services::ScriptArgument;

    fn script(name: &str, path: &str, ext: &str) -> ScriptInfo {
        ScriptInfo {
            name: name.to_string(),
            path: path.to_string(),
            ext: ext.to_string(),
            icon: None,
            folder: None,
            is_folder: false,
            metadata: None,
        }
    }

    fn metadata(script: &mut ScriptInfo) -> &mut ScriptMetadata {
        script.metadata.get_or_insert_with(ScriptMetadata::default)
    }

    #[test]
    fn icon_lookup_is_case_sensitive_and_metadata_named_icon_wins_only_when_known() {
        assert!(is_builtin_icon("script"));
        assert!(is_builtin_icon("volume-off"));
        assert!(!is_builtin_icon("Script"));
        assert!(!is_builtin_icon("unknown-icon"));

        let mut s = script("demo", "C:/scripts/demo.ps1", "ps1");
        s.icon = Some("data:image/png;base64,AAAA".to_string());
        metadata(&mut s).icon_name = Some("calendar".to_string());
        assert_eq!(script_icon(&s), "data:image/png;base64,AAAA");

        metadata(&mut s).icon_name = Some("clock".to_string());
        assert_eq!(script_icon(&s), "clock");

        metadata(&mut s).icon_name = None;
        assert_eq!(script_icon(&s), "data:image/png;base64,AAAA");

        s.icon = None;
        assert_eq!(script_icon(&s), "script");
    }

    #[test]
    fn scripts_to_commands_preserves_order_ids_metadata_confirm_and_arguments() {
        let mut root = script("hello", "C:/scripts/hello.ps1", "ps1");
        let meta = metadata(&mut root);
        meta.title = Some("Hello There".to_string());
        meta.description = Some("Say hello".to_string());
        meta.icon_name = Some("script".to_string());
        meta.mode = Some("inline".to_string());
        meta.refresh_seconds = Some(120);
        meta.needs_confirmation = true;
        meta.keywords = vec!["greeting".to_string(), "fixture".to_string()];
        meta.author = Some("Synthetic Author".to_string());
        meta.package_name = Some("fixtures".to_string());
        meta.arguments = vec![
            ScriptArgument {
                index: 2,
                arg_type: "dropdown".to_string(),
                placeholder: Some("Level".to_string()),
                optional: false,
                data: vec![("Info".to_string(), "info".to_string())],
            },
            ScriptArgument {
                index: 1,
                arg_type: "password".to_string(),
                placeholder: Some("Token".to_string()),
                optional: true,
                data: Vec::new(),
            },
        ];
        let mut folder = script("Tools", "C:/scripts/Tools", "");
        folder.is_folder = true;
        folder.icon = Some("data:image/png;base64,AQID".to_string());
        let mut nested = script("nested", "C:/scripts/Tools/nested.cmd", "cmd");
        nested.folder = Some("Tools".to_string());
        metadata(&mut nested).description = Some("Nested script".to_string());
        metadata(&mut nested).mode = Some("terminal".to_string());
        let plain = script("plain", "C:/scripts/plain.bat", "bat");

        let scripts = vec![root, folder, nested, plain];
        let commands = scripts_to_commands(&scripts);

        assert_eq!(
            commands
                .iter()
                .map(|cmd| cmd.id.as_str())
                .collect::<Vec<_>>(),
            vec![
                "script:C:/scripts/hello.ps1",
                "folder:Tools",
                "script:C:/scripts/Tools/nested.cmd",
                "script:C:/scripts/plain.bat",
            ]
        );

        let hello = &commands[0];
        assert_eq!(hello.label, "Hello There");
        assert_eq!(hello.description.as_deref(), Some("Say hello"));
        assert_eq!(hello.icon, "script");
        assert_eq!(hello.source, Some(CommandSource::Script));
        assert_eq!(hello.folder_name, None);
        assert_eq!(hello.keywords, vec!["greeting", "fixture"]);
        assert_eq!(hello.action_label.as_deref(), Some("Refresh"));
        assert_eq!(
            hello.live_output_key.as_deref(),
            Some("C:/scripts/hello.ps1")
        );
        assert_eq!(
            hello.accessories,
            vec![PaletteAccessory {
                text: Some("inline".to_string()),
                icon: None,
                color: None,
            }]
        );
        assert_eq!(hello.action, None);
        assert_eq!(
            hello.root_step,
            Some(RootStepFactory::ScriptConfirm {
                script: Box::new(scripts[0].clone())
            })
        );
        let CommandData::Script { script: stored } = &hello.data else {
            panic!("expected script data");
        };
        assert_eq!(
            stored.metadata.as_ref().unwrap().author.as_deref(),
            Some("Synthetic Author")
        );
        assert_eq!(
            stored.metadata.as_ref().unwrap().package_name.as_deref(),
            Some("fixtures")
        );

        let requirements = script_argument_requirements(&scripts[0]);
        assert_eq!(
            requirements,
            vec![
                ScriptArgumentRequirement {
                    index: 1,
                    arg_type: "password".to_string(),
                    placeholder: Some("Token".to_string()),
                    required: false,
                    options: Vec::new(),
                },
                ScriptArgumentRequirement {
                    index: 2,
                    arg_type: "dropdown".to_string(),
                    placeholder: Some("Level".to_string()),
                    required: true,
                    options: vec![("Info".to_string(), "info".to_string())],
                },
            ]
        );
        assert!(requirements[0].is_password());
        assert!(requirements[1].is_dropdown());
        assert!(script_has_arguments(&scripts[0]));
        assert_eq!(script_required_argument_indexes(&scripts[0]), vec![2]);
        assert_eq!(
            inline_scripts(&scripts),
            vec![InlineScript {
                path: "C:/scripts/hello.ps1".to_string(),
                refresh_seconds: 120,
            }]
        );

        let folder_command = &commands[1];
        assert_eq!(folder_command.label, "Tools");
        assert_eq!(folder_command.icon, "data:image/png;base64,AQID");
        assert!(folder_command.is_folder);
        assert_eq!(folder_command.action, None);
        assert_eq!(folder_command.description, None);
        assert_eq!(folder_command.action_label, None);

        let nested_command = &commands[2];
        assert_eq!(nested_command.folder_name.as_deref(), Some("Tools"));
        assert_eq!(nested_command.label, "nested");
        assert_eq!(nested_command.description.as_deref(), Some("Nested script"));
        assert_eq!(
            nested_command.action,
            Some(CommandAction::RunScript {
                path: "C:/scripts/Tools/nested.cmd".to_string()
            })
        );
        assert_eq!(nested_command.root_step, None);
        assert_eq!(
            nested_command.accessories,
            vec![PaletteAccessory {
                text: Some("terminal".to_string()),
                icon: None,
                color: None,
            }]
        );

        let plain_command = &commands[3];
        assert_eq!(plain_command.label, "plain");
        assert_eq!(plain_command.icon, "script");
        assert!(plain_command.keywords.is_empty());
        assert!(plain_command.accessories.is_empty());
        assert_eq!(plain_command.live_output_key, None);
        assert_eq!(plain_command.action_label, None);
    }

    #[test]
    fn empty_and_silent_metadata_follow_reference_truthiness() {
        let mut silent = script("silent", "C:/scripts/silent.ps1", "ps1");
        metadata(&mut silent).mode = Some(String::new());
        let commands = scripts_to_commands(std::slice::from_ref(&silent));
        assert!(commands[0].accessories.is_empty());
        assert_eq!(inline_refresh_key(&silent), None);

        let mut inline_no_refresh = script("inline", "C:/scripts/inline.ps1", "ps1");
        metadata(&mut inline_no_refresh).mode = Some("inline".to_string());
        assert_eq!(inline_refresh_key(&inline_no_refresh), None);
        assert!(
            scripts_to_commands(std::slice::from_ref(&inline_no_refresh))[0]
                .action_label
                .is_none()
        );

        let mut minimal = script("bare", "C:/scripts/bare.cmd", "cmd");
        minimal.metadata = Some(ScriptMetadata::default());
        let commands = scripts_to_commands(std::slice::from_ref(&minimal));
        assert_eq!(commands[0].action_label, None);
        assert_eq!(commands[0].live_output_key, None);
    }

    #[test]
    fn folder_step_loads_children_and_pushes_script_confirmation_before_running() {
        let folder = ScriptInfo {
            name: "Tools".to_string(),
            path: "C:/scripts/Tools".to_string(),
            ext: String::new(),
            icon: None,
            folder: None,
            is_folder: true,
            metadata: None,
        };
        let mut nested = script("nested", "C:/scripts/Tools/nested.cmd", "cmd");
        nested.folder = Some("Tools".to_string());
        metadata(&mut nested).description = Some("Nested".to_string());
        metadata(&mut nested).keywords = vec!["nested".to_string()];
        metadata(&mut nested).mode = Some("compact".to_string());
        let mut confirming = script("danger", "C:/scripts/Tools/danger.ps1", "ps1");
        confirming.folder = Some("Tools".to_string());
        metadata(&mut confirming).needs_confirmation = true;

        let commands = scripts_to_commands(&[folder, nested.clone(), confirming.clone()]);
        let ProviderCommand {
            root_step: Some(factory),
            ..
        } = &commands[0]
        else {
            panic!("expected folder root step");
        };
        let step = factory.build();
        assert_eq!(step.id, "folder-step:Tools");
        assert_eq!(step.label, "Tools");
        assert_eq!(step.placeholder, "Search Tools...");
        assert!(step.capabilities().has_load);

        let mut host = MemoryHost::new();
        let items = step.load(&mut host).unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].id.as_str(), "script:C:/scripts/Tools/nested.cmd");
        assert_eq!(items[0].label, "nested");
        assert_eq!(items[0].sublabel.as_deref(), Some("Nested"));
        assert_eq!(items[0].icon, "script");
        assert_eq!(items[0].keywords, vec!["nested"]);
        assert_eq!(
            items[0].data,
            ItemPayload::Text("C:/scripts/Tools/nested.cmd".to_string())
        );
        assert_eq!(
            items[0].accessories,
            vec![PaletteAccessory {
                text: Some("compact".to_string()),
                icon: None,
                color: None,
            }]
        );

        // A non-confirming folder child runs immediately.
        let result = step.on_select(&items[0], &mut host).unwrap();
        assert_eq!(result, ProviderStepResult::Done);
        assert_eq!(
            host.requests.last(),
            Some(&HostRequest::RunScript {
                path: "C:/scripts/Tools/nested.cmd".to_string()
            })
        );

        // A confirming child pushes the confirmation step and does not run yet.
        let before = host.requests.len();
        let result = step.on_select(&items[1], &mut host).unwrap();
        let ProviderStepResult::Push(confirm) = result else {
            panic!("expected confirmation step");
        };
        assert_eq!(confirm.id, "script:C:/scripts/Tools/danger.ps1:confirm");
        assert_eq!(confirm.label, "danger");
        assert_eq!(confirm.placeholder, "Run \"danger\"?");
        assert_eq!(host.requests.len(), before);

        let confirm_items = confirm.load(&mut host).unwrap();
        assert_eq!(confirm_items[0].id.as_str(), "confirm");
        assert_eq!(confirm_items[0].label, "Run danger");
        assert_eq!(
            confirm_items[0].sublabel.as_deref(),
            Some("Press Enter to confirm")
        );
        assert_eq!(confirm_items[0].action_label.as_deref(), Some("Confirm"));
        assert_eq!(confirm_items[1].id.as_str(), "cancel");
        assert_eq!(confirm_items[1].label, "Cancel");
        assert_eq!(confirm_items[1].icon, "x");
        assert_eq!(confirm_items[1].action_label.as_deref(), Some("Cancel"));

        let before = host.requests.len();
        assert_eq!(
            confirm.on_select(&confirm_items[1], &mut host).unwrap(),
            ProviderStepResult::Pop
        );
        assert_eq!(host.requests.len(), before);

        assert_eq!(
            confirm.on_select(&confirm_items[0], &mut host).unwrap(),
            ProviderStepResult::Done
        );
        assert_eq!(
            host.requests.last(),
            Some(&HostRequest::RunScript {
                path: "C:/scripts/Tools/danger.ps1".to_string()
            })
        );
    }

    #[test]
    fn root_inline_script_activation_refreshes_capture_and_stays_open() {
        let mut inline = script("live", "C:/scripts/live.ps1", "ps1");
        metadata(&mut inline).mode = Some("inline".to_string());
        metadata(&mut inline).refresh_seconds = Some(5);
        metadata(&mut inline).needs_confirmation = true;
        let commands = scripts_to_commands(std::slice::from_ref(&inline));
        let command = &commands[0];

        // Root Palette intercepts liveOutputKey before confirmation/action.
        assert_eq!(
            command.activation(),
            crate::model::RootActivation::RefreshInlineScript {
                path: "C:/scripts/live.ps1".to_string()
            }
        );
        let mut host = MemoryHost::new();
        host.capture_output = "42".to_string();
        assert_eq!(
            command.activate(&mut host).unwrap(),
            ActivationOutcome::Stay
        );
        assert_eq!(
            host.requests,
            vec![
                HostRequest::RunScriptCapture {
                    path: "C:/scripts/live.ps1".to_string()
                },
                HostRequest::Toast {
                    message: "Refreshed".to_string(),
                    tone: ToastTone::Info,
                },
            ]
        );

        let mut failing = MemoryHost::new();
        failing.fail(
            &HostRequest::RunScriptCapture {
                path: String::new(),
            },
            "boom",
        );
        assert_eq!(
            command.activate(&mut failing).unwrap(),
            ActivationOutcome::Stay
        );
        assert!(matches!(
            failing.requests.last(),
            Some(HostRequest::Toast { message, tone: ToastTone::Error })
                if message == "Refresh failed: boom"
        ));

        // Deep-link navigation ignores the root inline intercept and exposes the
        // confirmation root step for explicit activation.
        let deep = command.deep_link_step().unwrap();
        assert_eq!(deep.id, "script:C:/scripts/live.ps1:confirm");
    }

    #[test]
    fn web_search_command_is_gated_and_escapes_raw_query() {
        let mut features = crate::model::FeatureFlags::default();
        assert_eq!(legacy_root_prefix(&[], &features).len(), 1);
        let command = web_search_command();
        assert_eq!(command.id, "builtin:search");
        assert_eq!(command.label, "Search");
        assert_eq!(command.description.as_deref(), Some("Search the web"));
        assert_eq!(command.icon, "search");
        assert_eq!(command.source, None);
        assert_eq!(command.folder_name.as_deref(), Some("Tools"));
        assert_eq!(command.action_label.as_deref(), Some("Open"));

        let step = command.root_step.as_ref().unwrap().build();
        assert_eq!(step.id, "search-input");
        assert_eq!(step.label, "Search");
        assert_eq!(step.placeholder, "Type your search...");
        assert!(step.capabilities().has_commit_query);
        assert_eq!(
            step.on_select(&PaletteItem::default(), &mut MemoryHost::new())
                .unwrap(),
            ProviderStepResult::Done
        );

        let mut host = MemoryHost::new();
        assert_eq!(
            step.on_commit_query("  a b/c?d=e&f  ", &mut host).unwrap(),
            ProviderStepResult::Done
        );
        assert_eq!(
            host.requests.last(),
            Some(&HostRequest::OpenUrl {
                url: "https://www.google.com/search?q=%20%20a%20b%2Fc%3Fd%3De%26f%20%20"
                    .to_string()
            })
        );

        features.web_search = false;
        assert!(legacy_root_prefix(&[], &features).is_empty());
    }

    #[test]
    fn discover_script_commands_delegates_to_script_service_without_touching_profiles() {
        let service = ScriptService::new();
        // Empty string is the service's explicit empty-directory sentinel; it
        // returns an empty list without reading any path.
        let discovery = discover_script_commands(&service, "").unwrap();
        assert!(discovery.scripts.is_empty());
        assert!(discovery.commands.is_empty());
    }

    #[test]
    fn metadata_argument_helpers_cover_unknown_kinds_and_order() {
        assert!(argument_kind_is_known("text"));
        assert!(argument_kind_is_known("password"));
        assert!(argument_kind_is_known("dropdown"));
        assert!(!argument_kind_is_known("number"));
        let mut s = script("args", "C:/scripts/args.ps1", "ps1");
        metadata(&mut s).arguments = vec![ScriptArgument {
            index: 3,
            arg_type: "number".to_string(),
            placeholder: None,
            optional: true,
            data: Vec::new(),
        }];
        let requirements = script_argument_requirements(&s);
        assert_eq!(requirements.len(), 1);
        assert!(!requirements[0].required);
        assert!(!requirements[0].is_password());
        assert!(!requirements[0].is_dropdown());
        assert!(script_required_argument_indexes(&s).is_empty());
    }
}

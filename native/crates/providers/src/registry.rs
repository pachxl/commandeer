//! Provider registry/order and legacy root command assembly.
//!
//! Provider metadata matches `src/providers/index.ts` (load order, priority and
//! stable priority sort). `build_root_catalog` reproduces the legacy `App.tsx`
//! refresh order:
//! 1. script commands,
//! 2. optional `builtin:search` (web search visibility gate),
//! 3. provider commands sorted by descending priority with stable ties,
//! 4. `builtin:settings` last.

use commandeer_services::{Note, Quicklink, ScriptInfo};

use crate::host::ProviderHost;
use crate::model::{FeatureFlags, ProviderCommand};
use crate::notes::note_commands;
use crate::quicklinks::quicklink_commands;
use crate::scripts::scripts_to_commands;
use crate::settings::settings_command;
use crate::system::system_commands;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProviderSpec {
    pub id: &'static str,
    pub name: &'static str,
    pub priority: i32,
}

pub const APPS_PROVIDER: ProviderSpec = ProviderSpec {
    id: "apps",
    name: "Applications",
    priority: 60,
};
pub const SYSTEM_PROVIDER: ProviderSpec = ProviderSpec {
    id: "system",
    name: "System",
    priority: 40,
};
pub const VOLUME_PROVIDER: ProviderSpec = ProviderSpec {
    id: "volume",
    name: "Volume",
    priority: 40,
};
pub const MONITOR_INPUT_PROVIDER: ProviderSpec = ProviderSpec {
    id: "monitor-input",
    name: "Monitor Input",
    priority: 40,
};
pub const CLIPBOARD_PROVIDER: ProviderSpec = ProviderSpec {
    id: "clipboard",
    name: "Clipboard",
    priority: 35,
};
pub const PROCESSES_PROVIDER: ProviderSpec = ProviderSpec {
    id: "processes",
    name: "Processes",
    priority: 20,
};
pub const TOOLS_PROVIDER: ProviderSpec = ProviderSpec {
    id: "tools",
    name: "Tools",
    priority: 15,
};
pub const SCREENSHOT_PROVIDER: ProviderSpec = ProviderSpec {
    id: "screenshot",
    name: "Screenshot",
    priority: 50,
};
pub const CALCULATOR_PROVIDER: ProviderSpec = ProviderSpec {
    id: "calculator",
    name: "Calculator",
    priority: 10,
};
pub const BOOKMARKS_PROVIDER: ProviderSpec = ProviderSpec {
    id: "bookmarks",
    name: "Bookmarks",
    priority: 10,
};
pub const QUICKLINKS_PROVIDER: ProviderSpec = ProviderSpec {
    id: "quicklinks",
    name: "Quick Links",
    priority: 12,
};
pub const NOTES_PROVIDER: ProviderSpec = ProviderSpec {
    id: "notes",
    name: "Notes",
    priority: 11,
};

/// Registration order from `src/providers/index.ts`.
pub const ALL_PROVIDERS: [ProviderSpec; 12] = [
    APPS_PROVIDER,
    SYSTEM_PROVIDER,
    VOLUME_PROVIDER,
    MONITOR_INPUT_PROVIDER,
    CLIPBOARD_PROVIDER,
    PROCESSES_PROVIDER,
    TOOLS_PROVIDER,
    SCREENSHOT_PROVIDER,
    CALCULATOR_PROVIDER,
    BOOKMARKS_PROVIDER,
    QUICKLINKS_PROVIDER,
    NOTES_PROVIDER,
];

/// Stable descending-priority ordering used by `loadProviderCommands` and
/// `searchAllProviders` (ties preserve registration order).
pub fn ordered_providers() -> Vec<ProviderSpec> {
    let mut providers = ALL_PROVIDERS.to_vec();
    providers.sort_by_key(|provider| std::cmp::Reverse(provider.priority));
    providers
}

/// Commands contributed by one provider bucket for external providers that the
/// composition root supplies (Apps, Screenshot, Volume, Monitor Input,
/// Clipboard, Processes, Tools, Calculator, Bookmarks).
#[derive(Debug, Clone, PartialEq)]
pub struct ProviderBucket {
    pub provider: ProviderSpec,
    pub commands: Vec<ProviderCommand>,
}

impl ProviderBucket {
    pub fn new(provider: ProviderSpec, commands: Vec<ProviderCommand>) -> Self {
        Self { provider, commands }
    }
}

fn provider_rank(id: &str) -> Option<usize> {
    ordered_providers()
        .iter()
        .position(|provider| provider.id == id)
}

/// Assemble the complete root command list for our implemented families and
/// caller-supplied provider buckets in legacy order. Duplicate or unknown
/// provider buckets are rejected rather than silently duplicating commands.
pub fn build_root_catalog(
    scripts: &[ScriptInfo],
    quicklinks: &[Quicklink],
    notes: &[Note],
    features: &FeatureFlags,
    external: &[ProviderBucket],
) -> Result<Vec<ProviderCommand>, String> {
    validate_provider_order(external)?;
    let mut buckets: Vec<ProviderBucket> = external.to_vec();

    for bucket in &buckets {
        let expected = ALL_PROVIDERS
            .iter()
            .find(|provider| provider.id == bucket.provider.id)
            .ok_or_else(|| format!("unknown provider id: {}", bucket.provider.id))?;
        if expected != &bucket.provider {
            return Err(format!(
                "provider metadata mismatch for {}",
                bucket.provider.id
            ));
        }
    }

    let implemented = [
        (SYSTEM_PROVIDER, system_commands()),
        (QUICKLINKS_PROVIDER, quicklink_commands(quicklinks)),
        (NOTES_PROVIDER, note_commands(notes)),
    ];
    for (provider, commands) in implemented {
        if buckets
            .iter()
            .any(|bucket| bucket.provider.id == provider.id)
        {
            return Err(format!(
                "provider {} is already implemented by this crate",
                provider.id
            ));
        }
        buckets.push(ProviderBucket::new(provider, commands));
    }

    buckets.sort_by_key(|bucket| provider_rank(bucket.provider.id).unwrap_or(usize::MAX));

    let mut commands = scripts_to_commands(scripts);
    if features.web_search {
        commands.push(crate::scripts::web_search_command());
    }
    for bucket in buckets {
        commands.extend(bucket.commands);
    }
    commands.push(settings_command());
    Ok(commands)
}

/// Read quicklinks, notes and feature gates through the injected host and build
/// the root catalog. All reads are host requests; no profile file is touched.
pub fn load_root_catalog(
    scripts: &[ScriptInfo],
    host: &mut dyn ProviderHost,
    external: &[ProviderBucket],
) -> Result<Vec<ProviderCommand>, String> {
    let quicklinks = host.read_quicklinks()?;
    let notes = host.read_notes()?;
    let features = host.read_features()?;
    build_root_catalog(scripts, &quicklinks, &notes, &features, external)
}

/// Export a flat `ProviderBucket` list ordering helper for tests and callers
/// that want to validate their supplied buckets before assembly.
pub fn validate_provider_order(external: &[ProviderBucket]) -> Result<(), String> {
    let mut seen = std::collections::HashSet::new();
    for bucket in external {
        if provider_rank(bucket.provider.id).is_none() {
            return Err(format!("unknown provider id: {}", bucket.provider.id));
        }
        if !seen.insert(bucket.provider.id) {
            return Err(format!("duplicate provider id: {}", bucket.provider.id));
        }
        if matches!(bucket.provider.id, "system" | "quicklinks" | "notes") {
            return Err(format!(
                "provider {} is already implemented by this crate",
                bucket.provider.id
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{CommandAction, CommandData, FeatureFlags};
    use commandeer_core::palette::CommandSource;
    use commandeer_core::palette::{ItemPayload, search_text_for};
    use commandeer_core::ranking::SearchSource;
    use commandeer_services::{Note, Quicklink, ScriptInfo};

    fn script(path: &str) -> ScriptInfo {
        ScriptInfo {
            name: "demo".to_string(),
            path: path.to_string(),
            ext: "ps1".to_string(),
            icon: None,
            folder: None,
            is_folder: false,
            metadata: None,
        }
    }

    #[test]
    fn provider_registry_preserves_registration_and_priority_tie_order() {
        assert_eq!(
            ALL_PROVIDERS
                .iter()
                .map(|provider| provider.id)
                .collect::<Vec<_>>(),
            vec![
                "apps",
                "system",
                "volume",
                "monitor-input",
                "clipboard",
                "processes",
                "tools",
                "screenshot",
                "calculator",
                "bookmarks",
                "quicklinks",
                "notes",
            ]
        );
        let ordered = ordered_providers();
        assert_eq!(
            ordered
                .iter()
                .map(|provider| provider.id)
                .collect::<Vec<_>>(),
            vec![
                "apps",
                "screenshot",
                "system",
                "volume",
                "monitor-input",
                "clipboard",
                "processes",
                "tools",
                "quicklinks",
                "notes",
                "calculator",
                "bookmarks",
            ]
        );
        assert_eq!(QUICKLINKS_PROVIDER.priority, 12);
        assert_eq!(NOTES_PROVIDER.priority, 11);
        assert_eq!(SYSTEM_PROVIDER.priority, 40);
    }

    #[test]
    fn root_catalog_matches_legacy_assembly_order_and_feature_gates() {
        let scripts = vec![
            {
                let mut folder = script("C:/scripts/Tools");
                folder.name = "Tools".to_string();
                folder.is_folder = true;
                folder.path = "C:/scripts/Tools".to_string();
                folder.ext = String::new();
                folder
            },
            script("C:/scripts/Tools/demo.ps1"),
        ];
        let quicklinks = vec![Quicklink {
            id: "q1".to_string(),
            name: "Search".to_string(),
            url: "https://example.test/?q={query}".to_string(),
            icon: None,
        }];
        let notes = vec![Note {
            id: "n1".to_string(),
            title: "Note".to_string(),
            content: "Body".to_string(),
        }];
        let mut features = FeatureFlags::default();
        let external = vec![
            ProviderBucket::new(
                SCREENSHOT_PROVIDER,
                vec![crate::model::ProviderCommand::new(
                    "builtin:screenshot",
                    "Take Screenshot",
                    "camera",
                )],
            ),
            ProviderBucket::new(
                APPS_PROVIDER,
                vec![crate::model::ProviderCommand::new(
                    "app:demo", "Demo App", "app",
                )],
            ),
            ProviderBucket::new(
                CALCULATOR_PROVIDER,
                vec![crate::model::ProviderCommand::new(
                    "calculator:result",
                    "42",
                    "calculator",
                )],
            ),
            ProviderBucket::new(
                BOOKMARKS_PROVIDER,
                vec![crate::model::ProviderCommand::new(
                    "bookmark:https://example.test/",
                    "Example",
                    "bookmark",
                )],
            ),
        ];

        let commands =
            build_root_catalog(&scripts, &quicklinks, &notes, &features, &external).unwrap();
        let ids: Vec<&str> = commands.iter().map(|command| command.id.as_str()).collect();
        let prefix = &ids[..prefix_len(&commands)];
        assert_eq!(
            prefix,
            &[
                "folder:Tools",
                "script:C:/scripts/Tools/demo.ps1",
                "builtin:search",
                "app:demo",
                "builtin:screenshot",
                "system:lock",
                "system:sleep",
                "system:hibernate",
                "system:restart",
                "system:shutdown",
                "system:logout",
                "system:empty-trash",
                "system:dark-mode-on",
                "system:dark-mode-off",
                "quicklink:add",
                "quicklink:remove",
                "quicklink:q1",
                "note:add",
                "note:remove",
                "note:n1",
                "calculator:result",
                "bookmark:https://example.test/",
            ]
        );
        assert_eq!(ids.last().copied(), Some("builtin:settings"));
        assert_eq!(
            commands.last().unwrap().root_step,
            Some(crate::model::RootStepFactory::Settings)
        );

        features.web_search = false;
        let without_web =
            build_root_catalog(&scripts, &quicklinks, &notes, &features, &external).unwrap();
        assert!(
            !without_web
                .iter()
                .any(|command| command.id == "builtin:search")
        );

        // Empty quicklinks/notes omit their remove commands and entries.
        let minimal = build_root_catalog(&[], &[], &[], &FeatureFlags::default(), &[]).unwrap();
        let minimal_ids: Vec<&str> = minimal.iter().map(|command| command.id.as_str()).collect();
        assert_eq!(minimal_ids[0], "builtin:search");
        assert!(minimal_ids.contains(&"quicklink:add"));
        assert!(!minimal_ids.contains(&"quicklink:remove"));
        assert!(minimal_ids.contains(&"note:add"));
        assert!(!minimal_ids.contains(&"note:remove"));
        assert_eq!(minimal_ids.last().copied(), Some("builtin:settings"));
    }

    fn prefix_len(commands: &[ProviderCommand]) -> usize {
        commands
            .iter()
            .position(|command| command.id == "builtin:settings")
            .unwrap()
    }

    #[test]
    fn build_root_catalog_rejects_bad_or_duplicate_buckets() {
        let scripts = Vec::new();
        let features = FeatureFlags::default();
        let duplicate_system = vec![ProviderBucket::new(SYSTEM_PROVIDER, Vec::new())];
        assert!(
            build_root_catalog(&scripts, &[], &[], &features, &duplicate_system)
                .unwrap_err()
                .contains("already implemented")
        );
        let duplicate_ext = vec![
            ProviderBucket::new(BOOKMARKS_PROVIDER, Vec::new()),
            ProviderBucket::new(BOOKMARKS_PROVIDER, Vec::new()),
        ];
        let error = build_root_catalog(&scripts, &[], &[], &features, &duplicate_ext).unwrap_err();
        assert!(error.contains("already implemented") || error.contains("duplicate"));
        let unknown = ProviderBucket {
            provider: ProviderSpec {
                id: "mystery",
                name: "Mystery",
                priority: 1,
            },
            commands: Vec::new(),
        };
        assert!(build_root_catalog(&scripts, &[], &[], &features, &[unknown]).is_err());
    }

    #[test]
    fn load_root_catalog_uses_host_data_without_side_effects() {
        let scripts = vec![script("C:/scripts/demo.ps1")];
        let mut host = crate::host::MemoryHost::new();
        host.quicklinks = vec![Quicklink {
            id: "q1".to_string(),
            name: "Q".to_string(),
            url: "https://example.test/".to_string(),
            icon: None,
        }];
        host.notes = vec![Note {
            id: "n1".to_string(),
            title: "N".to_string(),
            content: "Body".to_string(),
        }];
        host.features.web_search = false;
        let commands = load_root_catalog(&scripts, &mut host, &[]).unwrap();
        assert!(
            !commands
                .iter()
                .any(|command| command.id == "builtin:search")
        );
        assert!(commands.iter().any(|command| command.id == "quicklink:q1"));
        assert!(commands.iter().any(|command| command.id == "note:n1"));
        assert_eq!(
            host.requests,
            vec![
                crate::host::HostRequest::ReadQuicklinks,
                crate::host::HostRequest::ReadNotes,
                crate::host::HostRequest::ReadFeatures,
            ]
        );
    }

    #[test]
    fn command_conversion_preserves_aliases_search_text_and_typed_actions() {
        let mut command = ProviderCommand::new("builtin:example", "Example Command", "search");
        command.description = Some("Does example work".to_string());
        command.source = Some(CommandSource::Clipboard);
        command.folder_name = Some("Tools".to_string());
        command.keywords = vec!["alpha".to_string()];
        command.aliases = vec!["beta".to_string()];
        command.action_label = Some("Run".to_string());
        command.action = Some(CommandAction::OpenUrl {
            url: "https://example.test/".to_string(),
        });
        command.data = CommandData::Text("payload".to_string());

        let core = command.to_core_command();
        assert_eq!(core.id.as_str(), "builtin:example");
        assert_eq!(core.aliases, vec!["beta"]);
        assert!(core.has_action);
        assert!(!core.has_root_step);
        assert_eq!(core.data, Some(ItemPayload::Text("payload".to_string())));
        assert_eq!(
            search_text_for(&core, None).as_deref(),
            Some("Example Command Does example work alpha beta")
        );

        let root_item = command.to_palette_item();
        assert_eq!(root_item.id.as_str(), "builtin:example");
        assert_eq!(root_item.sublabel.as_deref(), Some("Does example work"));
        assert_eq!(root_item.action_label.as_deref(), Some("Run"));
        assert_eq!(root_item.source, Some(CommandSource::Clipboard));

        let flat_item = command.to_flat_palette_item();
        assert_eq!(flat_item.sublabel.as_deref(), Some("Tools"));
        assert_eq!(
            flat_item.search_text.as_deref(),
            Some("Tools Example Command Does example work alpha beta")
        );

        let record = command.to_search_record();
        assert_eq!(record.source, Some(SearchSource::Clipboard));
        assert_eq!(record.sublabel.as_deref(), Some("Does example work"));
        assert_eq!(
            record.search_text.as_deref(),
            Some("Example Command Does example work alpha beta")
        );
        let flat_record = command.to_flat_search_record();
        assert_eq!(flat_record.sublabel.as_deref(), Some("Tools"));
        assert_eq!(
            flat_record.search_text.as_deref(),
            Some("Tools Example Command Does example work alpha beta")
        );
    }
}

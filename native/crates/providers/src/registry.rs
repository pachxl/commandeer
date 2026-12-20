//! Provider registry/order and legacy root command assembly.
//!
//! Provider metadata matches `src/providers/index.ts` (load order, priority and
//! stable priority sort). `build_root_catalog` reproduces the legacy `App.tsx`
//! refresh order:
//! 1. script commands,
//! 2. optional `builtin:search` (web search visibility gate),
//! 3. provider commands sorted by descending priority with stable ties,
//! 4. `builtin:settings` last.

use std::sync::Arc;

use commandeer_core::palette::Command as CoreCommand;
use commandeer_files::Bookmark;
use commandeer_services::{Note, Quicklink, ScriptInfo};
use commandeer_tools::{CurrencyRates, ToolsContext};

use crate::bookmarks::PreparedBookmarks;
use crate::host::ProviderHost;
use crate::model::{FeatureFlags, ProviderCommand};
use crate::notes::note_commands;
use crate::processes::ProcessGroup;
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

/// Measured cost class for providers that contribute inline search rows.
/// Cheap pure providers and snapshot-backed matching all run in memory with no
/// disk or process enumeration on the query path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderSearchCost {
    /// Pure in-memory evaluation (calculator).
    Pure,
    /// In-memory matching over a bounded-age snapshot refreshed off-thread.
    Snapshot,
}

impl ProviderSpec {
    /// Search cost classification; `None` for catalog-only providers.
    pub fn search_cost(&self) -> Option<ProviderSearchCost> {
        match self.id {
            "calculator" => Some(ProviderSearchCost::Pure),
            "bookmarks" | "processes" => Some(ProviderSearchCost::Snapshot),
            _ => None,
        }
    }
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

fn check_external_metadata(bucket: &ProviderBucket) -> Result<(), String> {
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
    Ok(())
}

/// Providers whose commands need host data and are accepted as external
/// buckets by the host-independent [`build_root_catalog`].
const HOST_LOADED_PROVIDERS: [&str; 3] = ["apps", "monitor-input", "bookmarks"];

/// Assemble the root catalog from already-built provider buckets in legacy
/// `App.tsx` order: scripts, optional `builtin:search`, provider commands in
/// descending priority with stable ties, then `builtin:settings` last.
fn assemble_catalog(
    scripts: &[ScriptInfo],
    features: &FeatureFlags,
    mut buckets: Vec<ProviderBucket>,
) -> Vec<ProviderCommand> {
    buckets.sort_by_key(|bucket| provider_rank(bucket.provider.id).unwrap_or(usize::MAX));
    let mut commands = scripts_to_commands(scripts);
    if features.web_search {
        commands.push(crate::scripts::web_search_command());
    }
    for bucket in buckets {
        commands.extend(bucket.commands);
    }
    commands.push(settings_command());
    commands
}

/// Assemble the root command list from scripts, quicklinks/notes/features and
/// caller-supplied `apps` / `monitor-input` / `bookmarks` buckets. Every other
/// provider is built here; duplicate or unknown buckets are rejected.
pub fn build_root_catalog(
    scripts: &[ScriptInfo],
    quicklinks: &[Quicklink],
    notes: &[Note],
    features: &FeatureFlags,
    external: &[ProviderBucket],
) -> Result<Vec<ProviderCommand>, String> {
    let mut buckets: Vec<ProviderBucket> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for bucket in external {
        check_external_metadata(bucket)?;
        if !seen.insert(bucket.provider.id) {
            return Err(format!("duplicate provider id: {}", bucket.provider.id));
        }
        if !HOST_LOADED_PROVIDERS.contains(&bucket.provider.id) {
            return Err(format!(
                "provider {} is already implemented by this crate",
                bucket.provider.id
            ));
        }
        buckets.push(bucket.clone());
    }

    let implemented = [
        (
            SCREENSHOT_PROVIDER,
            crate::screenshot::screenshot_commands(),
        ),
        (SYSTEM_PROVIDER, system_commands()),
        (VOLUME_PROVIDER, crate::volume::volume_commands()),
        (CLIPBOARD_PROVIDER, crate::clipboard::clipboard_commands()),
        (PROCESSES_PROVIDER, crate::processes::process_commands()),
        (TOOLS_PROVIDER, crate::tools::tools_commands()),
        (QUICKLINKS_PROVIDER, quicklink_commands(quicklinks)),
        (NOTES_PROVIDER, note_commands(notes)),
        (
            CALCULATOR_PROVIDER,
            crate::calculator::calculator_commands(),
        ),
    ];
    for (provider, commands) in implemented {
        buckets.push(ProviderBucket::new(provider, commands));
    }
    Ok(assemble_catalog(scripts, features, buckets))
}

/// Read provider data through the injected host and build the complete root
/// catalog. Mirrors `App.tsx` `refresh()`: scripts, optional web search,
/// provider commands sorted by descending priority (with the process kill
/// command inside the `processes` bucket), and settings last. Each provider is
/// isolated so one failure never removes the others.
pub fn load_root_catalog(
    scripts: &[ScriptInfo],
    host: &mut dyn ProviderHost,
    external: &[ProviderBucket],
) -> Result<Vec<ProviderCommand>, String> {
    validate_provider_order(external)?;
    // Damaged preferences must not take the commands away as well. Writes still
    // fail with the reason and leave the damaged file alone.
    let features = host.read_features().unwrap_or_default();
    let mut buckets: Vec<ProviderBucket> = Vec::new();
    for provider in ordered_providers() {
        let result: Result<Vec<ProviderCommand>, String> = match provider.id {
            "apps" => crate::apps::load_app_commands(host),
            "screenshot" => Ok(crate::screenshot::screenshot_commands()),
            "system" => Ok(system_commands()),
            "volume" => Ok(crate::volume::volume_commands()),
            "monitor-input" => crate::monitor_input::load_monitor_input_commands(host),
            "clipboard" => Ok(crate::clipboard::clipboard_commands()),
            "processes" => Ok(crate::processes::process_commands()),
            "tools" => Ok(crate::tools::tools_commands()),
            "quicklinks" => host
                .read_quicklinks()
                .map(|quicklinks| quicklink_commands(&quicklinks)),
            "notes" => host.read_notes().map(|notes| note_commands(&notes)),
            "calculator" => Ok(crate::calculator::calculator_commands()),
            "bookmarks" => crate::bookmarks::load_bookmark_commands(host),
            _ => Ok(Vec::new()),
        };
        if let Ok(commands) = result {
            buckets.push(ProviderBucket::new(provider, commands));
        }
    }
    Ok(assemble_catalog(scripts, &features, buckets))
}

/// In-memory snapshots used by the synchronous provider search path. Missing
/// snapshots simply contribute no rows; callers schedule a background refresh
/// and never wait for disk or process enumeration.
#[derive(Debug, Clone, Copy, Default)]
pub struct ProviderSearchSnapshot<'a> {
    pub process_groups: Option<&'a [ProcessGroup]>,
    pub bookmarks: Option<&'a [Bookmark]>,
}

/// Pure provider search over the supplied snapshots and rates snapshot. Same
/// provider order, rows, ids, keywords and duplicate rules as
/// [`search_providers`], without touching a [`ProviderHost`].
pub fn search_providers_from_snapshot(
    query: &str,
    snapshot: &ProviderSearchSnapshot<'_>,
    rates: Option<&CurrencyRates>,
    context: &ToolsContext,
) -> Vec<ProviderCommand> {
    let mut commands = Vec::new();
    for provider in ordered_providers() {
        let mut rows = match provider.id {
            "processes" => crate::processes::process_search_from_groups(
                snapshot.process_groups.unwrap_or(&[]),
                query,
            ),
            "calculator" => {
                let mut rows =
                    crate::calculator::calculator_search_commands_with_rates(query, context, rates);
                rows.extend(
                    crate::calculator::time_conversion_search_commands_with_context(query, context),
                );
                rows
            }
            "bookmarks" => {
                crate::bookmarks::bookmark_search_from(snapshot.bookmarks.unwrap_or(&[]), query)
            }
            _ => Vec::new(),
        };
        commands.append(&mut rows);
    }
    commands
}

/// Prepared in-memory snapshots for the shared-row search path. Bookmark rows
/// carry ready provider/core commands shared via Arc so broad queries avoid
/// per-row rebuilds on the UI thread.
#[derive(Debug, Clone, Copy, Default)]
pub struct PreparedProviderSearchSnapshot<'a> {
    pub process_groups: Option<&'a [ProcessGroup]>,
    pub bookmarks: Option<&'a PreparedBookmarks>,
}

/// One provider search row with both representations ready for the engine:
/// the typed provider command for activation and the core command for state.
#[derive(Debug, Clone, PartialEq)]
pub struct ProviderSearchRow {
    provider_command: Arc<ProviderCommand>,
    core_command: Arc<CoreCommand>,
}

impl ProviderSearchRow {
    fn owned(command: ProviderCommand) -> Self {
        let core_command = Arc::new(command.to_core_command());
        Self {
            provider_command: Arc::new(command),
            core_command,
        }
    }

    fn prepared(bookmark: &crate::bookmarks::PreparedBookmark) -> Self {
        Self {
            provider_command: bookmark.provider_command_arc(),
            core_command: bookmark.core_command_arc(),
        }
    }

    pub fn provider_command(&self) -> &Arc<ProviderCommand> {
        &self.provider_command
    }

    pub fn core_command(&self) -> &Arc<CoreCommand> {
        &self.core_command
    }

    pub fn into_parts(self) -> (Arc<ProviderCommand>, Arc<CoreCommand>) {
        (self.provider_command, self.core_command)
    }
}

/// Pure provider search over prepared snapshots, preserving provider order,
/// row order, ids and output of [`search_providers_from_snapshot`] while
/// sharing prepared bookmark commands via Arc.
pub fn search_provider_rows_from_prepared_snapshot(
    query: &str,
    snapshot: &PreparedProviderSearchSnapshot<'_>,
    rates: Option<&CurrencyRates>,
    context: &ToolsContext,
) -> Vec<ProviderSearchRow> {
    let mut rows = Vec::new();
    for provider in ordered_providers() {
        match provider.id {
            "processes" => {
                for command in crate::processes::process_search_from_groups(
                    snapshot.process_groups.unwrap_or(&[]),
                    query,
                ) {
                    rows.push(ProviderSearchRow::owned(command));
                }
            }
            "calculator" => {
                for command in
                    crate::calculator::calculator_search_commands_with_rates(query, context, rates)
                {
                    rows.push(ProviderSearchRow::owned(command));
                }
                for command in
                    crate::calculator::time_conversion_search_commands_with_context(query, context)
                {
                    rows.push(ProviderSearchRow::owned(command));
                }
            }
            "bookmarks" => {
                if let Some(bookmarks) = snapshot.bookmarks {
                    for bookmark in bookmarks.search(query) {
                        rows.push(ProviderSearchRow::prepared(&bookmark));
                    }
                }
            }
            _ => {}
        }
    }
    rows
}

/// Port of `searchAllProviders(query, config)`: descending provider priority
/// with stable ties, concatenating each provider's results. A provider error
/// is swallowed so it can never hide the other providers' rows.
pub fn search_providers(query: &str, host: &mut dyn ProviderHost) -> Vec<ProviderCommand> {
    let mut commands = Vec::new();
    for provider in ordered_providers() {
        let result: Result<Vec<ProviderCommand>, String> = match provider.id {
            "processes" => crate::processes::process_search(query, host),
            "calculator" => {
                crate::calculator::calculator_search_commands(query, host).map(|mut rows| {
                    rows.extend(crate::calculator::time_conversion_search_commands(query));
                    rows
                })
            }
            "bookmarks" => crate::bookmarks::bookmark_search(query, host),
            _ => Ok(Vec::new()),
        };
        if let Ok(mut rows) = result {
            commands.append(&mut rows);
        }
    }
    commands
}

/// All remaining providers are implemented by this crate, so callers no longer
/// supply external buckets; validation rejects unknown, duplicate, mismatched
/// or already-implemented buckets.
pub fn validate_provider_order(external: &[ProviderBucket]) -> Result<(), String> {
    let mut seen = std::collections::HashSet::new();
    for bucket in external {
        check_external_metadata(bucket)?;
        if !seen.insert(bucket.provider.id) {
            return Err(format!("duplicate provider id: {}", bucket.provider.id));
        }
    }
    if let Some(bucket) = external.first() {
        return Err(format!(
            "provider {} is already implemented by this crate",
            bucket.provider.id
        ));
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
                APPS_PROVIDER,
                vec![crate::model::ProviderCommand::new(
                    "app:demo", "Demo App", "app",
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
        let expected: Vec<&str> = vec![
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
            "volume:mixer",
            "volume:set",
            "volume:mute-toggle",
            "clipboard:history",
            "clipboard:clear",
            "builtin:kill-process",
            "builtin:calculator",
            "builtin:timezones",
            "quicklink:add",
            "quicklink:remove",
            "quicklink:q1",
            "note:add",
            "note:remove",
            "note:n1",
            "bookmark:https://example.test/",
            "builtin:settings",
        ];
        assert_eq!(ids, expected);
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
        let duplicate_screenshot = vec![ProviderBucket::new(SCREENSHOT_PROVIDER, Vec::new())];
        assert!(
            build_root_catalog(&scripts, &[], &[], &features, &duplicate_screenshot)
                .unwrap_err()
                .contains("already implemented")
        );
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
        host.apps = vec![crate::apps::AppInfo::new("Demo", "C:/Demo.lnk")];
        host.bookmarks = vec![commandeer_files::Bookmark {
            name: "Example".to_string(),
            url: "https://example.test/".to_string(),
            browser: "Chrome".to_string(),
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
        assert!(
            commands
                .iter()
                .any(|command| command.id == "app:C:/Demo.lnk")
        );
        assert!(
            commands
                .iter()
                .any(|command| command.id == "bookmark:https://example.test/")
        );
        assert!(
            commands
                .iter()
                .any(|command| command.id == "builtin:kill-process")
        );
        assert_eq!(
            commands.last().unwrap().id,
            crate::settings::SETTINGS_COMMAND_ID
        );
        assert_eq!(
            host.requests,
            vec![
                crate::host::HostRequest::ReadFeatures,
                crate::host::HostRequest::ListApps,
                crate::host::HostRequest::RunningAppPaths,
                crate::host::HostRequest::CachedMonitorInputs,
                crate::host::HostRequest::ReadQuicklinks,
                crate::host::HostRequest::ReadNotes,
                crate::host::HostRequest::ListBookmarks,
            ]
        );
    }

    #[test]
    fn load_root_catalog_tolerates_individual_provider_failures() {
        let mut host = crate::host::MemoryHost::new();
        host.fail(&crate::host::HostRequest::ListApps, "apps failed");
        host.fail(
            &crate::host::HostRequest::CachedMonitorInputs,
            "monitor failed",
        );
        host.fail(
            &crate::host::HostRequest::ReadQuicklinks,
            "quicklinks failed",
        );
        host.fail(&crate::host::HostRequest::ListBookmarks, "bookmarks failed");
        host.fail(
            &crate::host::HostRequest::ReadFeatures,
            "damaged preferences",
        );
        let commands = load_root_catalog(&[], &mut host, &[]).unwrap();
        let ids: Vec<&str> = commands.iter().map(|command| command.id.as_str()).collect();
        // Apps, monitor-input, quicklinks and bookmarks are omitted; the other
        // providers remain in priority order with settings last.
        assert!(!ids.iter().any(|id| id.starts_with("app:")));
        assert!(!ids.contains(&"monitor-input:switch"));
        assert!(!ids.contains(&"quicklink:add"));
        assert!(!ids.iter().any(|id| id.starts_with("bookmark:")));
        assert!(ids.contains(&"builtin:screenshot"));
        assert!(ids.contains(&"volume:mixer"));
        assert!(ids.contains(&"clipboard:history"));
        assert!(ids.contains(&"builtin:kill-process"));
        assert!(ids.contains(&"builtin:calculator"));
        assert!(ids.contains(&"note:add"));
        assert_eq!(ids.last().copied(), Some("builtin:settings"));
        assert!(
            ids.iter().position(|id| *id == "volume:mixer").unwrap()
                < ids
                    .iter()
                    .position(|id| *id == "clipboard:history")
                    .unwrap()
        );
        assert!(
            ids.iter()
                .position(|id| *id == "clipboard:history")
                .unwrap()
                < ids
                    .iter()
                    .position(|id| *id == "builtin:kill-process")
                    .unwrap()
        );
    }

    #[test]
    fn search_providers_orders_by_priority_and_isolates_failures() {
        let mut host = crate::host::MemoryHost::new();
        host.processes = vec![crate::processes::ProcessInfo {
            pid: 1,
            name: "demo".to_string(),
            memory_bytes: 1024 * 1024,
            exe_path: None,
        }];
        host.bookmarks = vec![commandeer_files::Bookmark {
            name: "Kill Demo".to_string(),
            url: "https://demo.test/".to_string(),
            browser: "Chrome".to_string(),
        }];
        let rows = search_providers("kill demo", &mut host);
        // No calculator result for "kill demo"; the bookmark includes the full
        // query and comes after processes.
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].id, "process:kill:demo");
        assert_eq!(rows[1].id, "bookmark:https://demo.test/");

        let mut failing = crate::host::MemoryHost::new();
        failing.fail(&crate::host::HostRequest::ListProcesses, "process failure");
        failing.bookmarks = vec![commandeer_files::Bookmark {
            name: "Kill Demo".to_string(),
            url: "https://demo.test/".to_string(),
            browser: "Chrome".to_string(),
        }];
        let rows = search_providers("kill demo", &mut failing);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id, "bookmark:https://demo.test/");

        let mut calc = crate::host::MemoryHost::new();
        let rows = search_providers(" 6*7 ", &mut calc);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].id, "calculator:result");
        assert_eq!(rows[1].id, "calculator:google");
    }

    #[test]
    fn snapshot_search_matches_host_search_and_provider_order() {
        let mut host = crate::host::MemoryHost::new();
        host.processes = vec![
            crate::processes::ProcessInfo {
                pid: 1,
                name: "demo".to_string(),
                memory_bytes: 1024 * 1024,
                exe_path: None,
            },
            crate::processes::ProcessInfo {
                pid: 2,
                name: "demo-helper".to_string(),
                memory_bytes: 512 * 1024,
                exe_path: None,
            },
        ];
        host.bookmarks = vec![
            Bookmark {
                name: "Kill Demo".to_string(),
                url: "https://demo.test/".to_string(),
                browser: "Chrome".to_string(),
            },
            Bookmark {
                name: "Duplicate Demo".to_string(),
                url: "https://demo.test/".to_string(),
                browser: "Edge".to_string(),
            },
        ];
        let query = "kill demo";
        let expected = search_providers(query, &mut host);
        let groups = crate::processes::load_process_groups_from(&host.processes);
        let snapshot = ProviderSearchSnapshot {
            process_groups: Some(&groups),
            bookmarks: Some(&host.bookmarks),
        };
        let context = ToolsContext::new(1_797_681_600_000, "America/New_York");
        let actual = search_providers_from_snapshot(query, &snapshot, None, &context);
        let ids: Vec<&str> = actual.iter().map(|row| row.id.as_str()).collect();
        assert_eq!(
            ids,
            vec![
                "process:kill:demo",
                "process:kill:demo-helper",
                "bookmark:https://demo.test/"
            ]
        );
        assert_eq!(
            actual
                .iter()
                .map(|row| row.to_core_command())
                .collect::<Vec<_>>(),
            expected
                .iter()
                .map(|row| row.to_core_command())
                .collect::<Vec<_>>()
        );

        // Empty snapshots contribute nothing without a provider error.
        let empty = search_providers_from_snapshot(
            "kill demo",
            &ProviderSearchSnapshot::default(),
            None,
            &context,
        );
        assert!(empty.is_empty());
        assert_eq!(
            CALCULATOR_PROVIDER.search_cost(),
            Some(ProviderSearchCost::Pure)
        );
        assert_eq!(
            BOOKMARKS_PROVIDER.search_cost(),
            Some(ProviderSearchCost::Snapshot)
        );
        assert_eq!(
            PROCESSES_PROVIDER.search_cost(),
            Some(ProviderSearchCost::Snapshot)
        );
        assert_eq!(APPS_PROVIDER.search_cost(), None);
    }

    #[test]
    fn prepared_snapshot_search_matches_raw_snapshot_output_and_order() {
        let processes = vec![
            crate::processes::ProcessInfo {
                pid: 1,
                name: "demo".to_string(),
                memory_bytes: 1024 * 1024,
                exe_path: None,
            },
            crate::processes::ProcessInfo {
                pid: 2,
                name: "demo-helper".to_string(),
                memory_bytes: 512 * 1024,
                exe_path: None,
            },
        ];
        let bookmarks = vec![
            Bookmark {
                name: "Rhino Docs".to_string(),
                url: "https://rhino.test/".to_string(),
                browser: "Edge".to_string(),
            },
            Bookmark {
                name: "Kill Demo".to_string(),
                url: "https://demo.test/".to_string(),
                browser: "Chrome".to_string(),
            },
            Bookmark {
                name: "HTTPS Reference".to_string(),
                url: "https://HTTPS-demo.test/".to_string(),
                browser: "Firefox".to_string(),
            },
        ];
        let groups = crate::processes::load_process_groups_from(&processes);
        let prepared = PreparedBookmarks::new(&bookmarks);
        let raw = ProviderSearchSnapshot {
            process_groups: Some(&groups),
            bookmarks: Some(&bookmarks),
        };
        let prepared_snapshot = PreparedProviderSearchSnapshot {
            process_groups: Some(&groups),
            bookmarks: Some(&prepared),
        };
        let context = ToolsContext::new(1_797_681_600_000, "America/New_York");
        let mut rates_map = std::collections::HashMap::new();
        rates_map.insert("USD".to_string(), 1.0);
        rates_map.insert("EUR".to_string(), 0.92);
        rates_map.insert("HTB".to_string(), 2.0);
        let rates = CurrencyRates {
            base: "USD".to_string(),
            date: "2026-12-20".to_string(),
            rates: rates_map,
        };

        for query in [
            "kill demo",
            "rhino",
            "ht",
            "HT",
            "100 usd in eur",
            "6*7",
            "4pm bst to est",
            "pst to gmt",
            " a ",
        ] {
            let expected = search_providers_from_snapshot(query, &raw, Some(&rates), &context);
            let actual_rows = search_provider_rows_from_prepared_snapshot(
                query,
                &prepared_snapshot,
                Some(&rates),
                &context,
            );
            let actual: Vec<ProviderCommand> = actual_rows
                .iter()
                .map(|row| row.provider_command().as_ref().clone())
                .collect();
            assert_eq!(actual, expected, "provider rows differ for {query:?}");
            let actual_core: Vec<CoreCommand> = actual_rows
                .iter()
                .map(|row| row.core_command().as_ref().clone())
                .collect();
            let expected_core: Vec<CoreCommand> = expected
                .iter()
                .map(ProviderCommand::to_core_command)
                .collect();
            assert_eq!(actual_core, expected_core, "core rows differ for {query:?}");
        }
    }

    #[test]
    fn prepared_snapshot_search_includes_inline_time_conversion_row() {
        let context = ToolsContext::new(1_797_681_600_000, "Europe/London");
        let snapshot = PreparedProviderSearchSnapshot::default();

        let rows = search_provider_rows_from_prepared_snapshot(
            "4pm bst to est",
            &snapshot,
            None,
            &context,
        );
        let ids: Vec<&str> = rows
            .iter()
            .map(|row| row.provider_command().id.as_str())
            .collect();
        assert_eq!(ids, vec!["time:result"]);
        let command = rows[0].provider_command();
        assert_eq!(command.label, "11:00 AM EST");
        assert_eq!(
            command.description.as_deref(),
            Some("4:00 PM GMT → 11:00 AM EST")
        );
        assert_eq!(command.icon, "clock");
        assert_eq!(command.source, Some(CommandSource::Calculator));
        assert_eq!(command.keywords, vec!["4pm bst to est".to_owned()]);
        assert_eq!(
            command.action,
            Some(CommandAction::CopyText {
                text: "11:00 AM EST".to_owned(),
                success_toast: None,
            })
        );

        // Zone-only and non-conversion queries produce no inline time row.
        for query in ["pst to gmt", "paris to london", "back to work", "est"] {
            let rows =
                search_provider_rows_from_prepared_snapshot(query, &snapshot, None, &context);
            assert!(
                !rows
                    .iter()
                    .any(|row| row.provider_command().id == "time:result"),
                "unexpected time row for {query:?}"
            );
        }
    }

    #[test]
    fn host_search_includes_inline_time_conversion_row() {
        let mut host = crate::host::MemoryHost::new();
        // Both zones are explicit, so the row id is stable regardless of the
        // real clock the host path reads.
        let rows = search_providers("4pm bst to est", &mut host);
        let ids: Vec<&str> = rows.iter().map(|row| row.id.as_str()).collect();
        assert_eq!(ids, vec!["time:result"]);
        assert!(matches!(
            rows[0].action,
            Some(CommandAction::CopyText { .. })
        ));

        // Zone-only queries convert "now" and stay out of inline search.
        let rows = search_providers("pst to gmt", &mut host);
        assert!(!rows.iter().any(|row| row.id == "time:result"));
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

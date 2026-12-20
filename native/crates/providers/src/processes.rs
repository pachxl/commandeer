//! Processes provider (`src/providers/processes.ts`): Kill Process step and
//! `kill <name>` inline search rows.
//!
//! Process enumeration and termination are host requests; grouping, memory
//! formatting, query matching and the partial-failure kill semantics match the
//! reference TypeScript.

use std::collections::HashMap;

use commandeer_core::palette::{CommandSource, ItemPayload, PaletteItem};
use commandeer_core::ranking::{is_js_whitespace, js_trim};
use serde::{Deserialize, Serialize};

use crate::host::ProviderHost;
use crate::model::{
    CommandAction, CommandData, ProviderCommand, ProviderStepResult, RootStepFactory,
};
use crate::util::js_round;

/// Process record matching `ProcessInfo` in `src/lib/tauri.ts` and
/// `commandeer_windows::process::ProcessInfo`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessInfo {
    pub pid: u32,
    pub name: String,
    pub memory_bytes: u64,
    pub exe_path: Option<String>,
}

/// Port of `ProcessGroup`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessGroup {
    pub name: String,
    pub pids: Vec<u32>,
    pub memory: u64,
    pub exe_path: Option<String>,
}

#[cfg(target_os = "windows")]
impl From<commandeer_windows::process::ProcessInfo> for ProcessInfo {
    fn from(process: commandeer_windows::process::ProcessInfo) -> Self {
        Self {
            pid: process.pid,
            name: process.name,
            memory_bytes: process.memory_bytes,
            exe_path: process.exe_path,
        }
    }
}

/// Port of `formatMemory`.
pub fn format_memory(bytes: u64) -> String {
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    if bytes as f64 >= GB {
        let tenths = (bytes as f64 / GB * 10.0 + 0.5).floor();
        format!("{:.1} GB", tenths / 10.0)
    } else {
        let megabytes = js_round(bytes as f64 / MB);
        format!("{megabytes} MB")
    }
}

/// Port of `loadProcessGroups` over an already-fetched process list.
/// Groups by lowercased name in first-seen order, sums memory, keeps the first
/// non-null exe path, then sorts by descending memory (stable).
pub fn load_process_groups_from(processes: &[ProcessInfo]) -> Vec<ProcessGroup> {
    let mut groups: Vec<ProcessGroup> = Vec::new();
    let mut index_by_key: HashMap<String, usize> = HashMap::new();
    for process in processes {
        let key = process.name.to_lowercase();
        let index = match index_by_key.get(&key) {
            Some(index) => *index,
            None => {
                let index = groups.len();
                index_by_key.insert(key, index);
                groups.push(ProcessGroup {
                    name: process.name.clone(),
                    pids: Vec::new(),
                    memory: 0,
                    exe_path: None,
                });
                index
            }
        };
        let group = &mut groups[index];
        group.pids.push(process.pid);
        group.memory += process.memory_bytes;
        if group.exe_path.is_none() {
            group.exe_path = process.exe_path.clone();
        }
    }
    groups.sort_by_key(|group| std::cmp::Reverse(group.memory));
    groups
}

/// Port of `loadProcessGroups` through the host.
pub fn load_process_groups(host: &mut dyn ProviderHost) -> Result<Vec<ProcessGroup>, String> {
    let processes = host.list_processes()?;
    Ok(load_process_groups_from(&processes))
}

/// Port of `groupSublabel`.
pub fn group_sublabel(group: &ProcessGroup) -> String {
    let prefix = if group.pids.len() > 1 {
        format!("{} processes · ", group.pids.len())
    } else {
        String::new()
    };
    format!("{prefix}{}", format_memory(group.memory))
}

/// Port of `processGroupToItem`.
pub fn process_group_to_item(group: &ProcessGroup) -> PaletteItem {
    PaletteItem {
        id: format!("process:{}", group.name.to_lowercase()).into(),
        label: group.name.clone(),
        sublabel: Some(group_sublabel(group)),
        icon: "trash".to_string(),
        icon_path: group.exe_path.clone(),
        source: Some(CommandSource::System),
        data: ItemPayload::Process {
            name: group.name.clone(),
            pids: group.pids.clone(),
            memory: group.memory,
            exe_path: group.exe_path.clone(),
        },
        action_label: Some("Kill".to_string()),
        ..PaletteItem::default()
    }
}

/// Extract the typed process group payload from a step/search item.
pub fn process_group_from_item(item: &PaletteItem) -> Option<ProcessGroup> {
    match &item.data {
        ItemPayload::Process {
            name,
            pids,
            memory,
            exe_path,
        } => Some(ProcessGroup {
            name: name.clone(),
            pids: pids.clone(),
            memory: *memory,
            exe_path: exe_path.clone(),
        }),
        _ => None,
    }
}

/// Port of `killAll`: kill each pid in order, collect errors, and fail only
/// when every kill failed (some pids may exit between listing and killing).
pub fn kill_all(pids: &[u32], host: &mut dyn ProviderHost) -> Result<(), String> {
    let mut errors: Vec<String> = Vec::new();
    for &pid in pids {
        if let Err(error) = host.kill_process(pid) {
            errors.push(error);
        }
    }
    if !pids.is_empty() && errors.len() == pids.len() {
        return Err(errors[0].clone());
    }
    Ok(())
}

/// Verify a displayed process group against a fresh process listing before
/// terminating anything. A pid that exited, or was reused by another image
/// name, is skipped; each surviving pid is then killed through the named host
/// request so the OS-level check runs on the same handle. Fails only when no
/// pid still belongs to `process_name` or every verified kill failed.
pub fn kill_all_verified(
    process_name: &str,
    pids: &[u32],
    host: &mut dyn ProviderHost,
) -> Result<(), String> {
    if pids.is_empty() {
        return Ok(());
    }
    let expected = process_name.to_lowercase();
    let current = host
        .list_processes()
        .map_err(|error| format!("could not verify running processes: {error}"))?;
    let targets: Vec<u32> = pids
        .iter()
        .copied()
        .filter(|pid| {
            current
                .iter()
                .any(|process| process.pid == *pid && process.name.to_lowercase() == expected)
        })
        .collect();
    if targets.is_empty() {
        return Err(format!("{process_name} is no longer running"));
    }
    let mut errors: Vec<String> = Vec::new();
    for &pid in &targets {
        if let Err(error) = host.kill_process_named(pid, process_name) {
            errors.push(error);
        }
    }
    if errors.len() == targets.len() {
        return Err(errors[0].clone());
    }
    Ok(())
}

/// Port of `killProcessCommand`.
pub fn kill_process_command() -> ProviderCommand {
    let mut command = ProviderCommand::new("builtin:kill-process", "Kill Process", "trash");
    command.description = Some("Terminate a running process".to_string());
    command.source = Some(CommandSource::System);
    command.folder_name = Some("Tools".to_string());
    command.keywords = ["kill", "process", "task", "terminate", "end"]
        .into_iter()
        .map(str::to_string)
        .collect();
    command.root_step = Some(RootStepFactory::ProcessKill);
    command
}

/// `processesProvider.getCommands()`.
pub fn process_commands() -> Vec<ProviderCommand> {
    vec![kill_process_command()]
}

pub(crate) fn load_kill_items(host: &mut dyn ProviderHost) -> Result<Vec<PaletteItem>, String> {
    let groups = load_process_groups(host)?;
    Ok(groups.iter().map(process_group_to_item).collect())
}

pub(crate) fn select_kill(
    item: &PaletteItem,
    host: &mut dyn ProviderHost,
) -> Result<ProviderStepResult, String> {
    let group = process_group_from_item(item)
        .ok_or_else(|| "process item has no process payload".to_string())?;
    kill_all_verified(&group.name, &group.pids, host)?;
    Ok(ProviderStepResult::Done)
}

fn is_line_terminator(ch: char) -> bool {
    matches!(ch, '\n' | '\r' | '\u{2028}' | '\u{2029}')
}

/// Port of `/^kill\s+(.{2,})$/i.exec(query.trim())` returning the lowercased
/// captured needle. `\s+` is greedy and may backtrack one whitespace char when
/// the remainder would otherwise be a single code unit.
pub fn parse_kill_query(query: &str) -> Option<String> {
    let trimmed = js_trim(query);
    let bytes = trimmed.as_bytes();
    if bytes.len() < 4 || !bytes[..4].eq_ignore_ascii_case(b"kill") {
        return None;
    }
    let rest = &trimmed[4..];
    let mut whitespace_seen = Vec::new();
    let mut boundary = rest.len();
    for (index, ch) in rest.char_indices() {
        if is_js_whitespace(ch) {
            whitespace_seen.push((index, ch));
            boundary = index + ch.len_utf8();
        } else {
            break;
        }
    }
    if whitespace_seen.is_empty() {
        return None;
    }
    let remainder = &rest[boundary..];
    if remainder.is_empty() || remainder.chars().any(is_line_terminator) {
        return None;
    }
    let units = remainder.encode_utf16().count();
    let captured = if units >= 2 {
        remainder.to_string()
    } else {
        // `\s+` needs at least one character; it can only backtrack one
        // whitespace char when the run has at least two characters.
        if whitespace_seen.len() < 2 {
            return None;
        }
        let &(_, last_space) = whitespace_seen.last()?;
        if is_line_terminator(last_space) {
            return None;
        }
        format!("{last_space}{remainder}")
    };
    Some(captured.to_lowercase())
}

fn process_search_groups(groups: &[ProcessGroup], needle: &str) -> Vec<ProviderCommand> {
    let mut commands = Vec::new();
    for group in groups {
        if !group.name.to_lowercase().contains(needle) {
            continue;
        }
        if commands.len() == 8 {
            break;
        }
        let mut command = ProviderCommand::new(
            format!("process:kill:{}", group.name.to_lowercase()),
            format!("Kill {}", group.name),
            "trash",
        );
        command.description = Some(group_sublabel(group));
        command.icon_path = group.exe_path.clone();
        command.source = Some(CommandSource::System);
        command.keywords = vec!["kill".to_string()];
        command.action_label = Some("Kill".to_string());
        command.data = CommandData::Process {
            group: group.clone(),
        };
        command.action = Some(CommandAction::KillProcess {
            name: group.name.clone(),
            pids: group.pids.clone(),
        });
        commands.push(command);
    }
    commands
}

/// Pure `kill <name>` search over already-grouped snapshot rows.
pub fn process_search_from_groups(groups: &[ProcessGroup], query: &str) -> Vec<ProviderCommand> {
    let Some(needle) = parse_kill_query(query) else {
        return Vec::new();
    };
    process_search_groups(groups, &needle)
}

/// Port of `processesProvider.search(query)`.
pub fn process_search(
    query: &str,
    host: &mut dyn ProviderHost,
) -> Result<Vec<ProviderCommand>, String> {
    let Some(needle) = parse_kill_query(query) else {
        return Ok(Vec::new());
    };
    let groups = load_process_groups(host)?;
    Ok(process_search_groups(&groups, &needle))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::{HostRequest, MemoryHost};
    use crate::model::{ActivationOutcome, ProviderStep, RootActivation};

    fn process(pid: u32, name: &str, mb: u64, exe: Option<&str>) -> ProcessInfo {
        ProcessInfo {
            pid,
            name: name.to_string(),
            memory_bytes: mb * 1024 * 1024,
            exe_path: exe.map(str::to_string),
        }
    }

    #[test]
    fn memory_formatting_matches_reference() {
        assert_eq!(format_memory(0), "0 MB");
        assert_eq!(format_memory(512 * 1024), "1 MB");
        assert_eq!(format_memory(512 * 1024 * 1024), "512 MB");
        assert_eq!(format_memory(1024 * 1024 * 1024), "1.0 GB");
        assert_eq!(format_memory(1536 * 1024 * 1024), "1.5 GB");
        assert_eq!(format_memory(1280 * 1024 * 1024), "1.3 GB");
    }

    #[test]
    fn groups_preserve_first_name_sum_memory_and_sort_descending_stably() {
        let groups = load_process_groups_from(&[
            process(1, "Chrome", 100, None),
            process(2, "notepad", 50, Some("C:/notepad.exe")),
            process(3, "chrome", 200, Some("C:/chrome.exe")),
            process(4, "Notepad", 60, Some("C:/other.exe")),
        ]);
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].name, "Chrome");
        assert_eq!(groups[0].pids, vec![1, 3]);
        assert_eq!(groups[0].memory, 300 * 1024 * 1024);
        assert_eq!(groups[0].exe_path.as_deref(), Some("C:/chrome.exe"));
        assert_eq!(groups[1].name, "notepad");
        assert_eq!(groups[1].pids, vec![2, 4]);
        assert_eq!(groups[1].exe_path.as_deref(), Some("C:/notepad.exe"));

        let item = process_group_to_item(&groups[0]);
        assert_eq!(item.id.as_str(), "process:chrome");
        assert_eq!(item.label, "Chrome");
        assert_eq!(item.sublabel.as_deref(), Some("2 processes · 300 MB"));
        assert_eq!(item.icon, "trash");
        assert_eq!(item.icon_path.as_deref(), Some("C:/chrome.exe"));
        assert_eq!(item.source, Some(CommandSource::System));
        assert_eq!(item.action_label.as_deref(), Some("Kill"));
        assert_eq!(
            item.data,
            ItemPayload::Process {
                name: "Chrome".to_string(),
                pids: vec![1, 3],
                memory: 300 * 1024 * 1024,
                exe_path: Some("C:/chrome.exe".to_string()),
            }
        );
    }

    #[test]
    fn kill_step_lists_grouped_processes_and_kills_all_pids() {
        let step = RootStepFactory::ProcessKill.build();
        assert_eq!(step.id, "process:kill");
        assert_eq!(step.label, "Kill Process");
        assert_eq!(step.placeholder, "Search processes to kill...");
        assert!(step.capabilities().has_load);

        let mut host = MemoryHost::new();
        host.processes = vec![
            process(10, "demo.exe", 20, Some("C:/demo.exe")),
            process(11, "demo.exe", 30, None),
            process(12, "other.exe", 5, None),
        ];
        let items = step.load(&mut host).unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].id.as_str(), "process:demo.exe");
        assert_eq!(items[0].sublabel.as_deref(), Some("2 processes · 50 MB"));
        assert_eq!(items[1].id.as_str(), "process:other.exe");
        host.requests.clear();
        assert_eq!(
            step.on_select(&items[0], &mut host).unwrap(),
            ProviderStepResult::Done
        );
        assert_eq!(
            host.requests,
            vec![
                HostRequest::ListProcesses,
                HostRequest::KillProcessNamed {
                    pid: 10,
                    name: "demo.exe".to_string()
                },
                HostRequest::KillProcessNamed {
                    pid: 11,
                    name: "demo.exe".to_string()
                }
            ]
        );
    }

    #[test]
    fn kill_verification_skips_exited_and_reused_pids() {
        let mut host = MemoryHost::new();
        host.processes = vec![
            process(10, "demo.exe", 20, Some("C:/demo.exe")),
            process(11, "demo.exe", 30, None),
            process(12, "other.exe", 5, None),
        ];
        let items = RootStepFactory::ProcessKill
            .build()
            .load(&mut host)
            .unwrap();
        host.requests.clear();

        // PID 10 was reused by another image; PID 11 is gone.
        host.processes = vec![
            process(10, "other.exe", 99, None),
            process(12, "other.exe", 5, None),
            process(13, "demo.exe", 20, None),
        ];
        let error = RootStepFactory::ProcessKill
            .build()
            .on_select(&items[0], &mut host)
            .unwrap_err();
        assert!(error.contains("no longer running"), "{error}");
        assert_eq!(host.requests, vec![HostRequest::ListProcesses]);

        // One matching PID remains: only that PID is requested for termination.
        host.requests.clear();
        host.processes = vec![
            process(10, "other.exe", 99, None),
            process(11, "demo.exe", 30, None),
        ];
        assert_eq!(
            RootStepFactory::ProcessKill
                .build()
                .on_select(&items[0], &mut host)
                .unwrap(),
            ProviderStepResult::Done
        );
        assert_eq!(
            host.requests,
            vec![
                HostRequest::ListProcesses,
                HostRequest::KillProcessNamed {
                    pid: 11,
                    name: "demo.exe".to_string()
                }
            ]
        );

        // A failed verification listing kills nothing.
        host.requests.clear();
        host.fail(&HostRequest::ListProcesses, "enumeration failed");
        let error = kill_all_verified("demo.exe", &[10], &mut host).unwrap_err();
        assert!(error.contains("enumeration failed"), "{error}");
        assert_eq!(host.requests, vec![HostRequest::ListProcesses]);
    }

    #[test]
    fn kill_all_fails_only_when_every_pid_failed() {
        let mut host = MemoryHost::new();
        host.kill_errors.insert(1, "denied one".to_string());
        assert_eq!(kill_all(&[1, 2], &mut host), Ok(()));
        assert_eq!(
            host.requests,
            vec![
                HostRequest::KillProcess { pid: 1 },
                HostRequest::KillProcess { pid: 2 }
            ]
        );
        assert!(
            host.requests
                .iter()
                .all(|request| matches!(request, HostRequest::KillProcess { .. }))
        );

        let mut all_fail = MemoryHost::new();
        all_fail.kill_errors.insert(1, "first error".to_string());
        all_fail.kill_errors.insert(2, "second error".to_string());
        assert_eq!(
            kill_all(&[1, 2], &mut all_fail),
            Err("first error".to_string())
        );
        assert_eq!(kill_all(&[], &mut all_fail), Ok(()));
    }

    #[test]
    fn kill_inline_search_matches_case_insensitive_prefix_and_limits_to_eight() {
        assert_eq!(parse_kill_query("kill  ab"), Some("ab".to_string()));
        assert_eq!(parse_kill_query("KILL Foo"), Some("foo".to_string()));
        assert_eq!(parse_kill_query("kill a"), None);
        assert_eq!(parse_kill_query("kill a b"), Some("a b".to_string()));
        assert_eq!(parse_kill_query("kill  a"), Some(" a".to_string()));
        assert_eq!(parse_kill_query("killer foo"), None);
        assert_eq!(parse_kill_query(" kill foo "), Some("foo".to_string()));
        assert_eq!(
            parse_kill_query("\u{feff}kill\u{feff}foo\u{00a0}"),
            Some("foo".to_string())
        );
        assert_eq!(parse_kill_query("\u{0085}kill foo"), None);
        assert_eq!(parse_kill_query("kill\nfoo"), Some("foo".to_string()));
        assert_eq!(parse_kill_query("kill foo\nbar"), None);

        let mut host = MemoryHost::new();
        host.processes = (0..10)
            .map(|index| ProcessInfo {
                pid: index,
                name: format!("demo-{index}"),
                memory_bytes: u64::from(10 - index) * 1024 * 1024,
                exe_path: None,
            })
            .collect();
        let commands = process_search("kill demo", &mut host).unwrap();
        assert_eq!(commands.len(), 8);
        assert_eq!(commands[0].id, "process:kill:demo-0");
        assert_eq!(commands[0].label, "Kill demo-0");
        assert_eq!(commands[0].description.as_deref(), Some("10 MB"));
        assert_eq!(commands[0].keywords, vec!["kill"]);
        assert_eq!(commands[0].action_label.as_deref(), Some("Kill"));
        assert_eq!(commands[0].source, Some(CommandSource::System));
        assert_eq!(
            commands[0].action,
            Some(CommandAction::KillProcess {
                name: "demo-0".to_string(),
                pids: vec![0]
            })
        );
        assert!(commands[0].folder_name.is_none());

        // Non-matching query never lists processes.
        let mut untouched = MemoryHost::new();
        assert!(
            process_search("find demo", &mut untouched)
                .unwrap()
                .is_empty()
        );
        assert!(untouched.requests.is_empty());

        // Snapshot search returns the identical rows without a host read.
        let groups = load_process_groups_from(&host.processes);
        assert_eq!(process_search_from_groups(&groups, "kill demo"), commands);
    }

    #[test]
    fn command_activation_and_root_step() {
        let command = kill_process_command();
        assert_eq!(command.id, "builtin:kill-process");
        assert_eq!(command.label, "Kill Process");
        assert_eq!(
            command.description.as_deref(),
            Some("Terminate a running process")
        );
        assert!(!command.no_close);
        assert_eq!(
            command.activation(),
            RootActivation::PushStep(Box::new(ProviderStep::process_kill()))
        );
        let mut host = MemoryHost::new();
        let ActivationOutcome::Push(step) = command.activate(&mut host).unwrap() else {
            panic!("expected process kill step");
        };
        assert_eq!(step.id, "process:kill");
    }
}

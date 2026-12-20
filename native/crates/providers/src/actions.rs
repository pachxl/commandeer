//! Ctrl+K item action panel (`src/lib/paletteActions.ts`).
//!
//! `build_item_actions` is pure and mirrors `buildItemActions` exactly:
//! source-specific primary/copy/delete actions, then pin, show-at-root, alias
//! and per-command hotkey actions for persistent root commands.
//! `execute_item_action` maps each action onto typed host requests and returns
//! the palette flow the caller must apply.

use std::collections::HashMap;

use commandeer_core::palette::{
    ActionItem, ConfirmOptions, ItemPayload, PaletteItem, can_toggle_show_at_root,
};
use commandeer_core::ranking::js_trim;
use commandeer_files::Bookmark;
use commandeer_services::{CommandOverride, Note, Quicklink};

use crate::clipboard::ClipboardItem;
use crate::host::ProviderHost;
use crate::model::{CommandData, ProviderCommand, ProviderStep, ProviderStepResult, ToastTone};
use crate::util::{item_text_data, utf16_slice_lossy};

/// Context passed to [`build_item_actions`].
pub struct ActionContext<'a> {
    pub item: &'a PaletteItem,
    pub command: Option<&'a ProviderCommand>,
    pub is_root_command: bool,
    pub override_: Option<&'a CommandOverride>,
}

/// Typed behavior of one action-panel entry.
#[derive(Debug, Clone, PartialEq)]
pub enum ItemActionKind {
    /// A submenu parent; selecting it drills into `submenu`.
    Submenu,
    /// Copy `text` to the clipboard and show the copy HUD pill.
    CopyText {
        text: String,
    },
    OpenFile {
        path: String,
    },
    RevealPath {
        path: String,
    },
    PasteToPrevious {
        text: String,
    },
    BookmarkOpen {
        url: String,
    },
    /// Root command with a direct action: caller activates the command.
    PrimaryActivateCommand,
    /// Root command with a root step: caller pushes the built step.
    PrimaryPushStep {
        step: Box<ProviderStep>,
    },
    /// Step/dynamic row: caller routes through the normal selection path.
    PrimarySelectItem,
    Pin {
        command_id: String,
        pinned: bool,
    },
    ShowAtRoot {
        command_id: String,
        show_at_root: bool,
    },
    OverrideAlias {
        command_id: String,
        item_label: String,
    },
    OverrideHotkey {
        command_id: String,
        item_label: String,
    },
    DeleteQuicklink {
        quicklink: Quicklink,
    },
    DeleteNote {
        note: Note,
    },
}

/// Action-panel entry compatible with `commandeer_core::palette::ActionItem`.
#[derive(Debug, Clone, PartialEq)]
pub struct ItemAction {
    pub id: String,
    pub label: String,
    pub shortcut: Option<String>,
    pub icon: Option<String>,
    pub kind: ItemActionKind,
    pub submenu: Vec<ItemAction>,
}

impl ItemAction {
    pub fn to_core_action_item(&self) -> ActionItem {
        ActionItem {
            id: self.id.clone(),
            label: self.label.clone(),
            shortcut: self.shortcut.clone(),
            icon: self.icon.clone(),
            has_handler: self.submenu.is_empty(),
            submenu: self
                .submenu
                .iter()
                .map(ItemAction::to_core_action_item)
                .collect(),
        }
    }
}

/// Palette flow requested by an executed action.
#[derive(Debug, Clone, PartialEq)]
pub enum ActionFlow {
    /// Keep the current palette view (the action panel closes on its own).
    Stay,
    /// Dismiss/reset the palette.
    Close,
    /// Caller should run the resolved root command activation.
    ActivateCommand,
    /// Caller should route the selected item through the normal step/root
    /// selection path.
    SelectItem,
    /// Caller should push this step.
    Push(Box<ProviderStep>),
}

fn leaf(
    id: &str,
    label: impl Into<String>,
    shortcut: Option<&str>,
    icon: Option<&str>,
    kind: ItemActionKind,
) -> ItemAction {
    ItemAction {
        id: id.to_string(),
        label: label.into(),
        shortcut: shortcut.map(str::to_string),
        icon: icon.map(str::to_string),
        kind,
        submenu: Vec::new(),
    }
}

fn push_copy(actions: &mut Vec<ItemAction>, label: &str, value: &str, shortcut: Option<&str>) {
    actions.push(leaf(
        "copy",
        label,
        shortcut,
        Some("copy"),
        ItemActionKind::CopyText {
            text: value.to_string(),
        },
    ));
}

fn primary_kind(ctx: &ActionContext<'_>) -> ItemActionKind {
    let Some(command) = ctx.command else {
        return ItemActionKind::PrimarySelectItem;
    };
    if command.action.is_some() {
        return ItemActionKind::PrimaryActivateCommand;
    }
    if let Some(factory) = &command.root_step {
        return ItemActionKind::PrimaryPushStep {
            step: Box::new(factory.build()),
        };
    }
    ItemActionKind::PrimarySelectItem
}

fn push_primary(actions: &mut Vec<ItemAction>, id: &str, label: &str, ctx: &ActionContext<'_>) {
    actions.push(leaf(id, label, Some("↵"), None, primary_kind(ctx)));
}

fn quicklink_from_ctx(ctx: &ActionContext<'_>) -> Option<Quicklink> {
    if let ItemPayload::Quicklink {
        id,
        name,
        url,
        icon,
    } = &ctx.item.data
    {
        return Some(Quicklink {
            id: id.clone(),
            name: name.clone(),
            url: url.clone(),
            icon: icon.clone(),
        });
    }
    match ctx.command.map(|command| &command.data) {
        Some(CommandData::Quicklink(quicklink)) => Some(quicklink.clone()),
        _ => None,
    }
}

fn note_from_ctx(ctx: &ActionContext<'_>) -> Option<Note> {
    if let ItemPayload::Note { id, title, content } = &ctx.item.data {
        return Some(Note {
            id: id.clone(),
            title: title.clone(),
            content: content.clone(),
        });
    }
    match ctx.command.map(|command| &command.data) {
        Some(CommandData::Note(note)) => Some(note.clone()),
        _ => None,
    }
}

fn clipboard_from_ctx(ctx: &ActionContext<'_>) -> Option<ClipboardItem> {
    if let ItemPayload::Clipboard {
        id,
        text,
        copied_at,
    } = &ctx.item.data
    {
        return Some(ClipboardItem {
            id: id.clone(),
            text: text.clone(),
            copied_at: copied_at.clone(),
        });
    }
    match ctx.command.map(|command| &command.data) {
        Some(CommandData::Clipboard { item }) => Some(item.clone()),
        _ => None,
    }
}

fn bookmark_from_ctx(ctx: &ActionContext<'_>) -> Option<Bookmark> {
    if let ItemPayload::Bookmark { name, url, browser } = &ctx.item.data {
        return Some(Bookmark {
            name: name.clone(),
            url: url.clone(),
            browser: browser.clone(),
        });
    }
    match ctx.command.map(|command| &command.data) {
        Some(CommandData::Bookmark { bookmark }) => Some(bookmark.clone()),
        _ => None,
    }
}

fn file_actions(actions: &mut Vec<ItemAction>, file_path: &str) {
    let stripped = file_path.trim_end_matches(['/', '\\']);
    let base = stripped
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("")
        .to_string();
    let base_units = base.encode_utf16().count();
    let path_units = file_path.encode_utf16().count();
    let prefix = utf16_slice_lossy(file_path, path_units.saturating_sub(base_units));
    let dir_trimmed = prefix.trim_end_matches(['/', '\\']);
    let dir = if dir_trimmed.is_empty() {
        file_path.to_string()
    } else {
        dir_trimmed.to_string()
    };

    actions.push(leaf(
        "open",
        "Open file",
        Some("↵"),
        None,
        ItemActionKind::OpenFile {
            path: file_path.to_string(),
        },
    ));
    actions.push(leaf(
        "reveal",
        "Reveal in File Explorer",
        Some("R"),
        Some("folder"),
        ItemActionKind::RevealPath {
            path: file_path.to_string(),
        },
    ));
    actions.push(ItemAction {
        id: "copy".to_string(),
        label: "Copy…".to_string(),
        shortcut: Some("C".to_string()),
        icon: Some("copy".to_string()),
        kind: ItemActionKind::Submenu,
        submenu: vec![
            leaf(
                "copy-path",
                "Copy Full Path",
                None,
                Some("copy"),
                ItemActionKind::CopyText {
                    text: file_path.to_string(),
                },
            ),
            leaf(
                "copy-name",
                "Copy File Name",
                None,
                Some("copy"),
                ItemActionKind::CopyText { text: base },
            ),
            leaf(
                "copy-dir",
                "Copy Containing Folder",
                None,
                Some("copy"),
                ItemActionKind::CopyText { text: dir },
            ),
        ],
    });
}

/// Port of `buildItemActions(item, ctx)`.
pub fn build_item_actions(ctx: &ActionContext<'_>) -> Vec<ItemAction> {
    let item = ctx.item;
    let mut actions: Vec<ItemAction> = Vec::new();

    match item.source {
        Some(commandeer_core::palette::CommandSource::File) => {
            let file_path = item_text_data(item).unwrap_or("");
            file_actions(&mut actions, file_path);
        }
        Some(commandeer_core::palette::CommandSource::Clipboard) => {
            if let Some(clipboard) = clipboard_from_ctx(ctx) {
                actions.push(leaf(
                    "paste",
                    "Paste to active app",
                    Some("↵"),
                    None,
                    ItemActionKind::PasteToPrevious {
                        text: clipboard.text.clone(),
                    },
                ));
                actions.push(leaf(
                    "copy",
                    "Copy to clipboard",
                    Some("C"),
                    Some("copy"),
                    ItemActionKind::CopyText {
                        text: clipboard.text,
                    },
                ));
            } else {
                push_primary(&mut actions, "open", "Open", ctx);
            }
        }
        Some(commandeer_core::palette::CommandSource::Calculator) => {
            push_copy(&mut actions, "Copy result", &item.label, Some("C"));
        }
        Some(commandeer_core::palette::CommandSource::Script) => {
            push_primary(&mut actions, "run", "Run script", ctx);
        }
        Some(commandeer_core::palette::CommandSource::System) => {
            push_primary(&mut actions, "run", "Run command", ctx);
        }
        Some(commandeer_core::palette::CommandSource::Quicklink) => {
            push_primary(&mut actions, "open", "Open link", ctx);
            if let Some(quicklink) = quicklink_from_ctx(ctx) {
                push_copy(&mut actions, "Copy URL", &quicklink.url, Some("C"));
                actions.push(leaf(
                    "delete",
                    "Delete quick link",
                    Some("⌫"),
                    Some("trash"),
                    ItemActionKind::DeleteQuicklink { quicklink },
                ));
            }
        }
        Some(commandeer_core::palette::CommandSource::Note) => {
            push_primary(&mut actions, "copy", "Copy note", ctx);
            if let Some(note) = note_from_ctx(ctx) {
                actions.push(leaf(
                    "delete",
                    "Delete note",
                    Some("⌫"),
                    Some("trash"),
                    ItemActionKind::DeleteNote { note },
                ));
            }
        }
        Some(commandeer_core::palette::CommandSource::Bookmark) => {
            if let Some(bookmark) = bookmark_from_ctx(ctx) {
                actions.push(leaf(
                    "open",
                    "Open in browser",
                    Some("↵"),
                    None,
                    ItemActionKind::BookmarkOpen {
                        url: bookmark.url.clone(),
                    },
                ));
                push_copy(&mut actions, "Copy URL", &bookmark.url, Some("C"));
            } else {
                push_primary(&mut actions, "open", "Open", ctx);
                push_copy(&mut actions, "Copy name", &item.label, Some("C"));
            }
        }
        _ => {
            push_primary(&mut actions, "open", "Open", ctx);
            push_copy(&mut actions, "Copy name", &item.label, Some("C"));
        }
    }

    // Alias, pin & hotkey actions for persistent root commands (not dynamic
    // step/search rows, whose ids never appear in the root list).
    if ctx.is_root_command {
        let ov = ctx.override_;
        let pinned = ov.and_then(|value| value.pinned).unwrap_or(false);
        actions.push(leaf(
            "pin",
            if pinned { "Unpin" } else { "Pin" },
            None,
            Some("bookmark"),
            ItemActionKind::Pin {
                command_id: item.id.as_str().to_string(),
                pinned: !pinned,
            },
        ));
        let can_toggle = ctx
            .command
            .map(|command| can_toggle_show_at_root(&command.to_core_command()))
            .unwrap_or(false);
        if can_toggle {
            let show_at_root = ov.and_then(|value| value.show_at_root).unwrap_or(false);
            actions.push(leaf(
                "show-at-root",
                if show_at_root {
                    "Hide from Root"
                } else {
                    "Show in Root"
                },
                None,
                Some("pin"),
                ItemActionKind::ShowAtRoot {
                    command_id: item.id.as_str().to_string(),
                    show_at_root: !show_at_root,
                },
            ));
        }
        let alias = ov
            .and_then(|value| value.alias.as_deref())
            .filter(|alias| !alias.is_empty());
        actions.push(leaf(
            "alias",
            match alias {
                Some(alias) => format!("Change Alias ({alias})"),
                None => "Set Alias…".to_string(),
            },
            None,
            Some("edit"),
            ItemActionKind::OverrideAlias {
                command_id: item.id.as_str().to_string(),
                item_label: item.label.clone(),
            },
        ));
        let hotkey = ov
            .and_then(|value| value.hotkey.as_deref())
            .filter(|hotkey| !hotkey.is_empty());
        actions.push(leaf(
            "hotkey",
            match hotkey {
                Some(hotkey) => format!("Change Hotkey ({hotkey})"),
                None => "Set Global Hotkey…".to_string(),
            },
            None,
            Some("keyboard"),
            ItemActionKind::OverrideHotkey {
                command_id: item.id.as_str().to_string(),
                item_label: item.label.clone(),
            },
        ));
    }

    actions
}

/// Find an action by root-to-leaf submenu parent ids and action id (matches
/// the core action panel's `menu_path` + `action_id` invocation contract).
pub fn find_action<'a>(
    actions: &'a [ItemAction],
    menu_path: &[String],
    action_id: &str,
) -> Option<&'a ItemAction> {
    let mut current = actions;
    for parent_id in menu_path {
        let parent = current.iter().find(|action| action.id == *parent_id)?;
        current = &parent.submenu;
    }
    current.iter().find(|action| action.id == action_id)
}

enum OverridePatch {
    Alias(Option<String>),
    Pinned(bool),
    ShowAtRoot(bool),
}

fn normalize_override(ov: &mut CommandOverride) {
    if ov.alias.as_deref().is_none_or(str::is_empty) {
        ov.alias = None;
    }
    if ov.pinned == Some(false) {
        ov.pinned = None;
    }
    if ov.hotkey.as_deref().is_none_or(str::is_empty) {
        ov.hotkey = None;
    }
    if ov.show_at_root == Some(false) {
        ov.show_at_root = None;
    }
}

fn set_override(
    host: &mut dyn ProviderHost,
    command_id: &str,
    patch: OverridePatch,
) -> Result<(), String> {
    let mut all: HashMap<String, CommandOverride> = host.read_overrides()?;
    let mut next = all.get(command_id).cloned().unwrap_or_default();
    match patch {
        OverridePatch::Alias(alias) => next.alias = alias,
        OverridePatch::Pinned(pinned) => next.pinned = Some(pinned),
        OverridePatch::ShowAtRoot(show_at_root) => next.show_at_root = Some(show_at_root),
    }
    normalize_override(&mut next);
    if next.alias.is_none()
        && next.pinned.is_none()
        && next.hotkey.is_none()
        && next.show_at_root.is_none()
    {
        all.remove(command_id);
    } else {
        all.insert(command_id.to_string(), next);
    }
    host.write_overrides(all)
}

/// Execute an action-panel entry against the injected host.
pub fn execute_item_action(
    action: &ItemAction,
    host: &mut dyn ProviderHost,
) -> Result<ActionFlow, String> {
    match &action.kind {
        ItemActionKind::Submenu => Ok(ActionFlow::Stay),
        ItemActionKind::CopyText { text } => {
            host.copy_text(text)?;
            host.show_hud("Copied to clipboard", Some("copy"));
            Ok(ActionFlow::Stay)
        }
        ItemActionKind::OpenFile { path } => {
            host.open_path(path)?;
            host.hide_palette()?;
            Ok(ActionFlow::Close)
        }
        ItemActionKind::RevealPath { path } => {
            host.reveal_path(path)?;
            host.hide_palette()?;
            Ok(ActionFlow::Close)
        }
        ItemActionKind::BookmarkOpen { url } => {
            host.open_url(url)?;
            host.hide_palette()?;
            Ok(ActionFlow::Close)
        }
        ItemActionKind::PasteToPrevious { text } => match host.paste_to_previous(text) {
            Ok(true) => Ok(ActionFlow::Close),
            Ok(false) => {
                host.show_hud("Copied — press Ctrl+V to paste", Some("copy"));
                Ok(ActionFlow::Stay)
            }
            Err(error) => {
                host.toast("Failed to paste", ToastTone::Error);
                Err(error)
            }
        },
        ItemActionKind::PrimaryActivateCommand => Ok(ActionFlow::ActivateCommand),
        ItemActionKind::PrimaryPushStep { step } => Ok(ActionFlow::Push(step.clone())),
        ItemActionKind::PrimarySelectItem => Ok(ActionFlow::SelectItem),
        ItemActionKind::Pin { command_id, pinned } => {
            set_override(host, command_id, OverridePatch::Pinned(*pinned))?;
            host.toast(
                if *pinned {
                    "Pinned — boosts search rank"
                } else {
                    "Unpinned"
                },
                ToastTone::Success,
            );
            Ok(ActionFlow::Stay)
        }
        ItemActionKind::ShowAtRoot {
            command_id,
            show_at_root,
        } => {
            set_override(host, command_id, OverridePatch::ShowAtRoot(*show_at_root))?;
            host.toast(
                if *show_at_root {
                    "Shown on main page"
                } else {
                    "Hidden from main page"
                },
                ToastTone::Success,
            );
            Ok(ActionFlow::Stay)
        }
        ItemActionKind::OverrideAlias {
            command_id,
            item_label,
        } => Ok(ActionFlow::Push(Box::new(
            ProviderStep::override_alias_step(command_id.clone(), item_label.clone()),
        ))),
        ItemActionKind::OverrideHotkey {
            command_id,
            item_label,
        } => Ok(ActionFlow::Push(Box::new(
            ProviderStep::override_hotkey_step(command_id.clone(), item_label.clone()),
        ))),
        ItemActionKind::DeleteQuicklink { quicklink } => {
            let confirmed = host.confirm(&ConfirmOptions {
                key: Some("delete-quicklink".to_string()),
                message: format!("Delete \"{}\"?", quicklink.name),
                detail: Some("This quick link cannot be recovered.".to_string()),
                confirm_label: Some("Delete".to_string()),
                cancel_label: None,
                danger: true,
            })?;
            if !confirmed {
                return Ok(ActionFlow::Stay);
            }
            let all = host.read_quicklinks()?;
            let remaining: Vec<Quicklink> = all
                .into_iter()
                .filter(|candidate| candidate.id != quicklink.id)
                .collect();
            host.write_quicklinks(remaining)?;
            host.refresh_commands();
            host.reload_current_step()?;
            host.toast("Quick link deleted", ToastTone::Success);
            Ok(ActionFlow::Stay)
        }
        ItemActionKind::DeleteNote { note } => {
            let confirmed = host.confirm(&ConfirmOptions {
                key: Some("delete-note".to_string()),
                message: format!("Delete \"{}\"?", note.title),
                detail: Some("This note cannot be recovered.".to_string()),
                confirm_label: Some("Delete".to_string()),
                cancel_label: None,
                danger: true,
            })?;
            if !confirmed {
                return Ok(ActionFlow::Stay);
            }
            let all = host.read_notes()?;
            let remaining: Vec<Note> = all
                .into_iter()
                .filter(|candidate| candidate.id != note.id)
                .collect();
            host.write_notes(remaining)?;
            host.refresh_commands();
            host.reload_current_step()?;
            host.toast("Note deleted", ToastTone::Success);
            Ok(ActionFlow::Stay)
        }
    }
}

pub(crate) fn commit_alias_query(
    command_id: &str,
    query: &str,
    host: &mut dyn ProviderHost,
) -> Result<ProviderStepResult, String> {
    let trimmed = js_trim(query);
    let alias = if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    };
    set_override(host, command_id, OverridePatch::Alias(alias))?;
    Ok(ProviderStepResult::Pop)
}

pub(crate) fn commit_hotkey_query(
    command_id: &str,
    query: &str,
    host: &mut dyn ProviderHost,
) -> Result<ProviderStepResult, String> {
    let trimmed = js_trim(query);
    let hotkey = if trimmed.is_empty() {
        None
    } else {
        Some(trimmed)
    };
    host.set_command_hotkey(command_id, hotkey)?;
    // Reference `invalidateOverridesCache(); await refreshOverrides()` re-reads
    // the overrides after the backend wrote them directly.
    let _ = host.read_overrides()?;
    Ok(ProviderStepResult::Pop)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::{HostRequest, MemoryHost};
    use crate::model::{ProviderStepResult, RootStepFactory, SystemActionId};
    use crate::notes::note_commands;
    use crate::quicklinks::quicklink_commands;
    use crate::system::system_commands;
    use commandeer_core::palette::CommandSource;

    fn item(id: &str, label: &str, source: Option<CommandSource>) -> PaletteItem {
        PaletteItem {
            id: id.into(),
            label: label.to_string(),
            icon: "x".to_string(),
            source,
            ..PaletteItem::default()
        }
    }

    fn ids(actions: &[ItemAction]) -> Vec<&str> {
        actions.iter().map(|action| action.id.as_str()).collect()
    }

    fn context<'a>(
        item: &'a PaletteItem,
        command: Option<&'a ProviderCommand>,
        is_root_command: bool,
        override_: Option<&'a CommandOverride>,
    ) -> ActionContext<'a> {
        ActionContext {
            item,
            command,
            is_root_command,
            override_,
        }
    }

    #[test]
    fn file_actions_include_open_reveal_copy_submenu_and_execute_requests() {
        let file = PaletteItem {
            data: ItemPayload::Text("C:/Users/me/docs/report.txt".to_string()),
            ..item(
                "file:C:/Users/me/docs/report.txt",
                "report.txt",
                Some(CommandSource::File),
            )
        };
        let actions = build_item_actions(&context(&file, None, false, None));
        assert_eq!(ids(&actions), vec!["open", "reveal", "copy"]);
        assert_eq!(actions[0].label, "Open file");
        assert_eq!(actions[0].shortcut.as_deref(), Some("↵"));
        assert_eq!(actions[0].icon, None);
        assert_eq!(actions[1].label, "Reveal in File Explorer");
        assert_eq!(actions[1].shortcut.as_deref(), Some("R"));
        assert_eq!(actions[1].icon.as_deref(), Some("folder"));
        assert_eq!(actions[2].label, "Copy…");
        assert_eq!(actions[2].shortcut.as_deref(), Some("C"));
        assert_eq!(actions[2].icon.as_deref(), Some("copy"));
        assert_eq!(
            actions[2]
                .submenu
                .iter()
                .map(|action| action.label.as_str())
                .collect::<Vec<_>>(),
            vec!["Copy Full Path", "Copy File Name", "Copy Containing Folder"]
        );
        assert_eq!(
            actions[2].submenu[1].kind,
            ItemActionKind::CopyText {
                text: "report.txt".to_string()
            }
        );
        assert_eq!(
            actions[2].submenu[2].kind,
            ItemActionKind::CopyText {
                text: "C:/Users/me/docs".to_string()
            }
        );

        let mut host = MemoryHost::new();
        assert_eq!(
            execute_item_action(&actions[1], &mut host).unwrap(),
            ActionFlow::Close
        );
        assert_eq!(
            host.requests,
            vec![
                HostRequest::RevealPath {
                    path: "C:/Users/me/docs/report.txt".to_string()
                },
                HostRequest::HidePalette,
            ]
        );
        host.requests.clear();
        assert_eq!(
            execute_item_action(&actions[0], &mut host).unwrap(),
            ActionFlow::Close
        );
        assert_eq!(
            host.requests,
            vec![
                HostRequest::OpenPath {
                    path: "C:/Users/me/docs/report.txt".to_string()
                },
                HostRequest::HidePalette,
            ]
        );
        host.requests.clear();
        let copy_name = find_action(&actions, &["copy".to_string()], "copy-name").unwrap();
        assert_eq!(
            execute_item_action(copy_name, &mut host).unwrap(),
            ActionFlow::Stay
        );
        assert_eq!(
            host.requests,
            vec![
                HostRequest::CopyText {
                    text: "report.txt".to_string()
                },
                HostRequest::ShowHud {
                    message: "Copied to clipboard".to_string(),
                    icon: Some("copy".to_string()),
                },
            ]
        );

        // Reference path-part quirks are preserved (trailing slash slicing).
        let trailing = PaletteItem {
            data: ItemPayload::Text("C:/foo/".to_string()),
            ..item("file:C:/foo/", "foo", Some(CommandSource::File))
        };
        let trailing_actions = build_item_actions(&context(&trailing, None, false, None));
        assert_eq!(
            trailing_actions[2].submenu[1].kind,
            ItemActionKind::CopyText {
                text: "foo".to_string()
            }
        );
        assert_eq!(
            trailing_actions[2].submenu[2].kind,
            ItemActionKind::CopyText {
                text: "C:/f".to_string()
            }
        );
    }

    #[test]
    fn quicklink_actions_open_copy_delete_with_confirm_and_refresh() {
        let links = vec![Quicklink {
            id: "q1".to_string(),
            name: "Search".to_string(),
            url: "https://example.test/?q={query}".to_string(),
            icon: None,
        }];
        let commands = quicklink_commands(&links);
        let command = &commands[2];
        let item = command.to_palette_item();
        assert_eq!(
            item.data,
            ItemPayload::Quicklink {
                id: "q1".to_string(),
                name: "Search".to_string(),
                url: "https://example.test/?q={query}".to_string(),
                icon: None,
            }
        );
        let actions = build_item_actions(&context(&item, Some(command), true, None));
        assert_eq!(
            ids(&actions),
            vec![
                "open",
                "copy",
                "delete",
                "pin",
                "show-at-root",
                "alias",
                "hotkey"
            ]
        );
        assert_eq!(actions[0].label, "Open link");
        assert_eq!(actions[0].shortcut.as_deref(), Some("↵"));
        assert_eq!(actions[1].label, "Copy URL");
        assert_eq!(actions[1].shortcut.as_deref(), Some("C"));
        assert_eq!(actions[1].icon.as_deref(), Some("copy"));
        assert_eq!(actions[2].label, "Delete quick link");
        assert_eq!(actions[2].shortcut.as_deref(), Some("⌫"));
        assert_eq!(actions[2].icon.as_deref(), Some("trash"));

        let mut host = MemoryHost::new();
        assert_eq!(
            execute_item_action(&actions[0], &mut host).unwrap(),
            ActionFlow::Push(Box::new(ProviderStep::quicklink_input(links[0].clone())))
        );
        host.requests.clear();
        assert_eq!(
            execute_item_action(&actions[1], &mut host).unwrap(),
            ActionFlow::Stay
        );
        assert_eq!(
            host.requests,
            vec![
                HostRequest::CopyText {
                    text: "https://example.test/?q={query}".to_string()
                },
                HostRequest::ShowHud {
                    message: "Copied to clipboard".to_string(),
                    icon: Some("copy".to_string()),
                },
            ]
        );

        // Cancel leaves the store untouched.
        host.quicklinks = links.clone();
        host.queue_confirm(false);
        host.requests.clear();
        assert_eq!(
            execute_item_action(&actions[2], &mut host).unwrap(),
            ActionFlow::Stay
        );
        assert_eq!(host.quicklinks, links);
        assert_eq!(
            host.requests,
            vec![HostRequest::Confirm(ConfirmOptions {
                key: Some("delete-quicklink".to_string()),
                message: "Delete \"Search\"?".to_string(),
                detail: Some("This quick link cannot be recovered.".to_string()),
                confirm_label: Some("Delete".to_string()),
                cancel_label: None,
                danger: true,
            })]
        );

        // Confirm filters, refreshes commands, reloads the step and toasts.
        host.queue_confirm(true);
        host.requests.clear();
        assert_eq!(
            execute_item_action(&actions[2], &mut host).unwrap(),
            ActionFlow::Stay
        );
        assert!(host.quicklinks.is_empty());
        assert_eq!(
            host.requests,
            vec![
                HostRequest::Confirm(ConfirmOptions {
                    key: Some("delete-quicklink".to_string()),
                    message: "Delete \"Search\"?".to_string(),
                    detail: Some("This quick link cannot be recovered.".to_string()),
                    confirm_label: Some("Delete".to_string()),
                    cancel_label: None,
                    danger: true,
                }),
                HostRequest::ReadQuicklinks,
                HostRequest::WriteQuicklinks(Vec::new()),
                HostRequest::RefreshCommands,
                HostRequest::ReloadCurrentStep,
                HostRequest::Toast {
                    message: "Quick link deleted".to_string(),
                    tone: ToastTone::Success,
                },
            ]
        );
    }

    #[test]
    fn note_actions_copy_primary_and_delete_with_confirm() {
        let notes = vec![Note {
            id: "n1".to_string(),
            title: "Title".to_string(),
            content: "Body".to_string(),
        }];
        let commands = note_commands(&notes);
        let command = &commands[2];
        let item = command.to_palette_item();
        assert_eq!(
            item.data,
            ItemPayload::Note {
                id: "n1".to_string(),
                title: "Title".to_string(),
                content: "Body".to_string(),
            }
        );
        assert_eq!(item.detail_markdown.as_deref(), Some("Body"));
        let actions = build_item_actions(&context(&item, Some(command), true, None));
        assert_eq!(
            ids(&actions),
            vec!["copy", "delete", "pin", "show-at-root", "alias", "hotkey"]
        );
        assert_eq!(actions[0].label, "Copy note");
        assert_eq!(
            execute_item_action(&actions[0], &mut MemoryHost::new()).unwrap(),
            ActionFlow::ActivateCommand
        );
        assert_eq!(actions[1].label, "Delete note");
        assert_eq!(actions[1].shortcut.as_deref(), Some("⌫"));
        assert_eq!(actions[1].icon.as_deref(), Some("trash"));

        let mut host = MemoryHost::new();
        host.notes = notes.clone();
        host.queue_confirm(true);
        assert_eq!(
            execute_item_action(&actions[1], &mut host).unwrap(),
            ActionFlow::Stay
        );
        assert!(host.notes.is_empty());
        assert_eq!(
            host.requests,
            vec![
                HostRequest::Confirm(ConfirmOptions {
                    key: Some("delete-note".to_string()),
                    message: "Delete \"Title\"?".to_string(),
                    detail: Some("This note cannot be recovered.".to_string()),
                    confirm_label: Some("Delete".to_string()),
                    cancel_label: None,
                    danger: true,
                }),
                HostRequest::ReadNotes,
                HostRequest::WriteNotes(Vec::new()),
                HostRequest::RefreshCommands,
                HostRequest::ReloadCurrentStep,
                HostRequest::Toast {
                    message: "Note deleted".to_string(),
                    tone: ToastTone::Success,
                },
            ]
        );
    }

    #[test]
    fn clipboard_actions_paste_copy_and_error_handling() {
        let clip = PaletteItem {
            data: ItemPayload::Clipboard {
                id: "c1".to_string(),
                text: "synthetic text".to_string(),
                copied_at: "2026-08-07T12:34:56Z".to_string(),
            },
            ..item(
                "clipboard:c1",
                "synthetic text",
                Some(CommandSource::Clipboard),
            )
        };
        let actions = build_item_actions(&context(&clip, None, false, None));
        assert_eq!(ids(&actions), vec!["paste", "copy"]);
        assert_eq!(actions[0].label, "Paste to active app");
        assert_eq!(actions[0].shortcut.as_deref(), Some("↵"));
        assert_eq!(actions[1].label, "Copy to clipboard");
        assert_eq!(actions[1].shortcut.as_deref(), Some("C"));
        assert_eq!(actions[1].icon.as_deref(), Some("copy"));

        let mut host = MemoryHost::new();
        assert_eq!(
            execute_item_action(&actions[0], &mut host).unwrap(),
            ActionFlow::Close
        );
        assert_eq!(
            host.requests,
            vec![HostRequest::PasteToPrevious {
                text: "synthetic text".to_string()
            }]
        );

        let mut copy_only = MemoryHost::new();
        copy_only.paste_succeeds = false;
        assert_eq!(
            execute_item_action(&actions[0], &mut copy_only).unwrap(),
            ActionFlow::Stay
        );
        assert_eq!(
            copy_only.requests,
            vec![
                HostRequest::PasteToPrevious {
                    text: "synthetic text".to_string()
                },
                HostRequest::ShowHud {
                    message: "Copied — press Ctrl+V to paste".to_string(),
                    icon: Some("copy".to_string()),
                },
            ]
        );

        let mut failing = MemoryHost::new();
        failing.fail(
            &HostRequest::PasteToPrevious {
                text: String::new(),
            },
            "no previous window",
        );
        assert_eq!(
            execute_item_action(&actions[0], &mut failing).unwrap_err(),
            "no previous window"
        );
        assert_eq!(
            failing.requests,
            vec![
                HostRequest::PasteToPrevious {
                    text: "synthetic text".to_string()
                },
                HostRequest::Toast {
                    message: "Failed to paste".to_string(),
                    tone: ToastTone::Error,
                },
            ]
        );

        let mut copy_host = MemoryHost::new();
        assert_eq!(
            execute_item_action(&actions[1], &mut copy_host).unwrap(),
            ActionFlow::Stay
        );
        assert_eq!(
            copy_host.requests,
            vec![
                HostRequest::CopyText {
                    text: "synthetic text".to_string()
                },
                HostRequest::ShowHud {
                    message: "Copied to clipboard".to_string(),
                    icon: Some("copy".to_string()),
                },
            ]
        );
    }

    #[test]
    fn bookmark_calculator_and_default_source_actions() {
        let bookmark = Bookmark {
            name: "Example".to_string(),
            url: "https://example.test/".to_string(),
            browser: "Chrome".to_string(),
        };
        let bookmark_command = crate::bookmarks::bookmark_command(&bookmark);
        let bookmark_item = bookmark_command.to_palette_item();
        assert_eq!(
            bookmark_item.data,
            ItemPayload::Bookmark {
                name: "Example".to_string(),
                url: "https://example.test/".to_string(),
                browser: "Chrome".to_string(),
            }
        );
        let actions = build_item_actions(&context(
            &bookmark_item,
            Some(&bookmark_command),
            false,
            None,
        ));
        assert_eq!(ids(&actions), vec!["open", "copy"]);
        assert_eq!(actions[0].label, "Open in browser");
        assert_eq!(actions[0].shortcut.as_deref(), Some("↵"));
        assert_eq!(actions[1].label, "Copy URL");
        assert_eq!(actions[1].shortcut.as_deref(), Some("C"));
        let mut host = MemoryHost::new();
        assert_eq!(
            execute_item_action(&actions[0], &mut host).unwrap(),
            ActionFlow::Close
        );
        assert_eq!(
            host.requests,
            vec![
                HostRequest::OpenUrl {
                    url: "https://example.test/".to_string()
                },
                HostRequest::HidePalette,
            ]
        );

        let calculator = item("calculator:result", "42", Some(CommandSource::Calculator));
        let actions = build_item_actions(&context(&calculator, None, false, None));
        assert_eq!(ids(&actions), vec!["copy"]);
        assert_eq!(actions[0].label, "Copy result");
        assert_eq!(actions[0].shortcut.as_deref(), Some("C"));
        assert_eq!(actions[0].icon.as_deref(), Some("copy"));
        let mut host = MemoryHost::new();
        assert_eq!(
            execute_item_action(&actions[0], &mut host).unwrap(),
            ActionFlow::Stay
        );
        assert_eq!(
            host.requests,
            vec![
                HostRequest::CopyText {
                    text: "42".to_string()
                },
                HostRequest::ShowHud {
                    message: "Copied to clipboard".to_string(),
                    icon: Some("copy".to_string()),
                },
            ]
        );

        // Default source with no command falls back to SelectItem.
        let dynamic = item("dynamic:row", "Dynamic Row", None);
        let actions = build_item_actions(&context(&dynamic, None, false, None));
        assert_eq!(ids(&actions), vec!["open", "copy"]);
        assert_eq!(actions[0].label, "Open");
        assert_eq!(actions[1].label, "Copy name");
        let mut host = MemoryHost::new();
        assert_eq!(
            execute_item_action(&actions[0], &mut host).unwrap(),
            ActionFlow::SelectItem
        );
        assert!(host.requests.is_empty());

        // Root system action returns ActivateCommand; confirm-root pushes step.
        let system = system_commands();
        let lock_item = system[0].to_palette_item();
        let lock_actions = build_item_actions(&context(&lock_item, Some(&system[0]), false, None));
        assert_eq!(ids(&lock_actions), vec!["run"]);
        assert_eq!(lock_actions[0].label, "Run command");
        assert_eq!(
            execute_item_action(&lock_actions[0], &mut MemoryHost::new()).unwrap(),
            ActionFlow::ActivateCommand
        );
        let restart_item = system[3].to_palette_item();
        let restart_actions =
            build_item_actions(&context(&restart_item, Some(&system[3]), false, None));
        assert_eq!(
            execute_item_action(&restart_actions[0], &mut MemoryHost::new()).unwrap(),
            ActionFlow::Push(Box::new(ProviderStep::system_confirm(
                SystemActionId::Restart
            )))
        );

        // Script source primary is "Run script".
        let script = item("script:C:/scripts/a.ps1", "A", Some(CommandSource::Script));
        let script_actions = build_item_actions(&context(&script, None, false, None));
        assert_eq!(ids(&script_actions), vec!["run"]);
        assert_eq!(script_actions[0].label, "Run script");
    }

    #[test]
    fn pin_show_alias_and_hotkey_actions_use_overrides_and_steps() {
        let commands = system_commands();
        let command = &commands[0];
        let item = command.to_palette_item();
        let override_ = CommandOverride {
            alias: Some("lockscreen".to_string()),
            pinned: Some(true),
            hotkey: Some("Ctrl+Alt+L".to_string()),
            show_at_root: Some(true),
        };
        let actions = build_item_actions(&context(&item, Some(command), true, Some(&override_)));
        let by_id = |id: &str| actions.iter().find(|action| action.id == id).unwrap();
        assert_eq!(by_id("pin").label, "Unpin");
        assert_eq!(by_id("pin").icon.as_deref(), Some("bookmark"));
        assert_eq!(by_id("show-at-root").label, "Hide from Root");
        assert_eq!(by_id("show-at-root").icon.as_deref(), Some("pin"));
        assert_eq!(by_id("alias").label, "Change Alias (lockscreen)");
        assert_eq!(by_id("alias").icon.as_deref(), Some("edit"));
        assert_eq!(by_id("hotkey").label, "Change Hotkey (Ctrl+Alt+L)");
        assert_eq!(by_id("hotkey").icon.as_deref(), Some("keyboard"));

        let mut host = MemoryHost::new();
        host.overrides
            .insert("system:lock".to_string(), override_.clone());
        assert_eq!(
            execute_item_action(by_id("pin"), &mut host).unwrap(),
            ActionFlow::Stay
        );
        assert_eq!(
            host.overrides["system:lock"],
            CommandOverride {
                pinned: None,
                ..override_.clone()
            }
        );
        assert!(matches!(
            host.requests.last(),
            Some(HostRequest::Toast { message, tone: ToastTone::Success })
                if message == "Unpinned"
        ));
        assert_eq!(host.requests.first(), Some(&HostRequest::ReadOverrides));
        assert!(matches!(
            host.requests.get(1),
            Some(HostRequest::WriteOverrides(_))
        ));

        host.requests.clear();
        host.overrides
            .insert("system:lock".to_string(), override_.clone());
        assert_eq!(
            execute_item_action(by_id("show-at-root"), &mut host).unwrap(),
            ActionFlow::Stay
        );
        assert_eq!(host.overrides["system:lock"].show_at_root, None);
        assert!(matches!(
            host.requests.last(),
            Some(HostRequest::Toast { message, tone: ToastTone::Success })
                if message == "Hidden from main page"
        ));

        let empty_override = CommandOverride::default();
        let actions =
            build_item_actions(&context(&item, Some(command), true, Some(&empty_override)));
        let by_id = |id: &str| actions.iter().find(|action| action.id == id).unwrap();
        assert_eq!(by_id("pin").label, "Pin");
        assert_eq!(by_id("show-at-root").label, "Show in Root");
        assert_eq!(by_id("alias").label, "Set Alias…");
        assert_eq!(by_id("hotkey").label, "Set Global Hotkey…");

        host.requests.clear();
        host.overrides.clear();
        assert_eq!(
            execute_item_action(by_id("pin"), &mut host).unwrap(),
            ActionFlow::Stay
        );
        assert_eq!(host.overrides["system:lock"].pinned, Some(true));
        assert!(matches!(
            host.requests.last(),
            Some(HostRequest::Toast { message, tone: ToastTone::Success })
                if message == "Pinned — boosts search rank"
        ));

        // Alias pushes its input step, commits with trim/clear semantics.
        let ActionFlow::Push(alias_step) = execute_item_action(by_id("alias"), &mut host).unwrap()
        else {
            panic!("expected alias step");
        };
        assert_eq!(alias_step.id, "overrides:alias:system:lock");
        assert_eq!(alias_step.label, "Alias: Lock Screen");
        assert_eq!(
            alias_step.placeholder,
            "Type an alias (leave empty to clear)…"
        );
        assert!(alias_step.kind.is_input_step());
        assert!(alias_step.capabilities().has_commit_query);
        assert_eq!(
            alias_step
                .on_select(&PaletteItem::default(), &mut host)
                .unwrap(),
            ProviderStepResult::Done
        );
        host.requests.clear();
        assert_eq!(
            alias_step.on_commit_query("  mylock  ", &mut host).unwrap(),
            ProviderStepResult::Pop
        );
        assert_eq!(
            host.overrides["system:lock"].alias.as_deref(),
            Some("mylock")
        );
        assert_eq!(
            host.requests,
            vec![
                HostRequest::ReadOverrides,
                HostRequest::WriteOverrides(host.overrides.clone()),
            ]
        );
        host.overrides.clear();
        assert_eq!(
            alias_step.on_commit_query("   ", &mut host).unwrap(),
            ProviderStepResult::Pop
        );
        assert!(host.overrides.is_empty());

        // Hotkey pushes its input step, calls set_command_hotkey then re-reads.
        let ActionFlow::Push(hotkey_step) =
            execute_item_action(by_id("hotkey"), &mut host).unwrap()
        else {
            panic!("expected hotkey step");
        };
        assert_eq!(hotkey_step.id, "overrides:hotkey:system:lock");
        assert_eq!(hotkey_step.label, "Hotkey: Lock Screen");
        assert_eq!(
            hotkey_step.placeholder,
            "e.g. Ctrl+Alt+L (leave empty to clear)…"
        );
        assert_eq!(
            hotkey_step
                .on_select(&PaletteItem::default(), &mut host)
                .unwrap(),
            ProviderStepResult::Done
        );
        host.requests.clear();
        assert_eq!(
            hotkey_step
                .on_commit_query("  Ctrl+Alt+L  ", &mut host)
                .unwrap(),
            ProviderStepResult::Pop
        );
        assert_eq!(
            host.overrides["system:lock"].hotkey.as_deref(),
            Some("Ctrl+Alt+L")
        );
        assert_eq!(
            host.requests,
            vec![
                HostRequest::SetCommandHotkey {
                    command_id: "system:lock".to_string(),
                    hotkey: Some("Ctrl+Alt+L".to_string()),
                },
                HostRequest::ReadOverrides,
            ]
        );
        host.requests.clear();
        assert_eq!(
            hotkey_step.on_commit_query("", &mut host).unwrap(),
            ProviderStepResult::Pop
        );
        assert_eq!(
            host.requests,
            vec![
                HostRequest::SetCommandHotkey {
                    command_id: "system:lock".to_string(),
                    hotkey: None,
                },
                HostRequest::ReadOverrides,
            ]
        );
        assert!(host.overrides.is_empty());
    }

    #[test]
    fn root_extras_preserve_visibility_rules_and_core_action_conversion() {
        // Folder-tagged command toggles show-at-root; root script does not.
        let commands = system_commands();
        let system_item = commands[0].to_palette_item();
        let system_actions =
            build_item_actions(&context(&system_item, Some(&commands[0]), true, None));
        assert!(
            system_actions
                .iter()
                .any(|action| action.id == "show-at-root")
        );

        let script_item = item("script:C:/a.ps1", "A", Some(CommandSource::Script));
        let script_actions = build_item_actions(&context(&script_item, None, true, None));
        assert_eq!(ids(&script_actions), vec!["run", "pin", "alias", "hotkey"]);

        // Dynamic search rows and folder rows: rootCommand lookup controls the
        // extras; folders keep pin/alias/hotkey but never show-at-root.
        let dynamic = commands[0].to_palette_item();
        let dynamic_actions =
            build_item_actions(&context(&dynamic, Some(&commands[0]), false, None));
        assert_eq!(ids(&dynamic_actions), vec!["run"]);

        let mut folder_command = ProviderCommand::new("folder:Tools", "Tools", "folder");
        folder_command.is_folder = true;
        folder_command.root_step = Some(RootStepFactory::ScriptFolder {
            folder_name: "Tools".to_string(),
            scripts: Vec::new(),
        });
        let folder_item = folder_command.to_palette_item();
        let folder_actions =
            build_item_actions(&context(&folder_item, Some(&folder_command), true, None));
        assert_eq!(
            ids(&folder_actions),
            vec!["open", "copy", "pin", "alias", "hotkey"]
        );

        // Core ActionItem conversion maps submenus to has_handler=false leaves.
        let file = PaletteItem {
            data: ItemPayload::Text("C:/a/b.txt".to_string()),
            ..item("file:C:/a/b.txt", "b.txt", Some(CommandSource::File))
        };
        let file_actions = build_item_actions(&context(&file, None, false, None));
        let core_items: Vec<ActionItem> = file_actions
            .iter()
            .map(ItemAction::to_core_action_item)
            .collect();
        assert_eq!(core_items[0].id, "open");
        assert!(core_items[0].has_handler);
        assert!(!core_items[2].has_handler);
        assert_eq!(core_items[2].submenu.len(), 3);
        assert!(core_items[2].submenu.iter().all(|item| item.has_handler));
        assert_eq!(
            find_action(&file_actions, &["copy".to_string()], "copy-path")
                .unwrap()
                .label,
            "Copy Full Path"
        );
        assert!(find_action(&file_actions, &[], "copy-path").is_none());
        assert!(find_action(&file_actions, &["missing".to_string()], "copy-path").is_none());

        // Hidden test note: `ProviderStep` built from root factories stays
        // reachable through the public re-exports.
        let _ = crate::model::RootStepFactory::VolumeMixer.build();
    }

    #[test]
    fn override_queries_trim_with_ecmascript_whitespace_rules() {
        let mut host = MemoryHost::new();
        assert_eq!(
            commit_alias_query("system:lock", "\u{feff}  locker\u{00a0}", &mut host).unwrap(),
            ProviderStepResult::Pop
        );
        assert_eq!(
            host.overrides["system:lock"].alias.as_deref(),
            Some("locker")
        );
        assert_eq!(
            commit_alias_query("system:lock", "\u{feff}\u{3000}", &mut host).unwrap(),
            ProviderStepResult::Pop
        );
        assert!(!host.overrides.contains_key("system:lock"));
        assert_eq!(
            commit_hotkey_query("system:lock", "\u{feff} Ctrl+Alt+L\u{00a0}", &mut host).unwrap(),
            ProviderStepResult::Pop
        );
        assert_eq!(
            host.overrides["system:lock"].hotkey.as_deref(),
            Some("Ctrl+Alt+L")
        );
    }
}

//! Clipboard provider (`src/providers/clipboard.ts`, Windows behavior).
//!
//! History browsing/paste plus the destructive clear command. Clipboard
//! history reads, paste-to-previous and clearing are host requests; the
//! provider never touches the real clipboard or history database.

use chrono::{Datelike, Timelike};
use commandeer_core::palette::{
    CommandSource, ConfirmOptions, ItemPayload, PaletteAccessory, PaletteItem, PaletteMetadata,
};
use commandeer_core::ranking::is_js_whitespace;
use serde::{Deserialize, Serialize};

use crate::host::ProviderHost;
use crate::model::{
    CommandAction, ProviderCommand, ProviderStepResult, RootStepFactory, ToastTone,
};
use crate::util::utf16_slice_lossy;

/// Record matching `ClipboardItem` in `src/lib/tauri.ts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClipboardItem {
    pub id: String,
    pub text: String,
    pub copied_at: String,
}

impl ClipboardItem {
    pub fn new(
        id: impl Into<String>,
        text: impl Into<String>,
        copied_at: impl Into<String>,
    ) -> Self {
        Self {
            id: id.into(),
            text: text.into(),
            copied_at: copied_at.into(),
        }
    }
}

#[cfg(target_os = "windows")]
impl From<commandeer_services::ClipboardItem> for ClipboardItem {
    fn from(item: commandeer_services::ClipboardItem) -> Self {
        Self {
            id: item.id,
            text: item.text,
            copied_at: item.copied_at,
        }
    }
}

/// Port of `clipboardType(text)`: link, email or text.
pub fn clipboard_type(text: &str) -> &'static str {
    let lower = text.to_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        return "link";
    }
    if is_email(text) {
        return "email";
    }
    "text"
}

fn is_email(text: &str) -> bool {
    let mut parts = text.split('@');
    let Some(local) = parts.next() else {
        return false;
    };
    let Some(domain) = parts.next() else {
        return false;
    };
    if parts.next().is_some() || local.is_empty() || domain.is_empty() {
        return false;
    }
    if local.chars().any(is_js_whitespace) || domain.chars().any(is_js_whitespace) {
        return false;
    }
    let Some(dot) = domain.rfind('.') else {
        return false;
    };
    if dot == 0 || dot + 1 >= domain.len() {
        return false;
    }
    // JS `.` excludes line terminators; `[^\s@]` already excludes newlines.
    let after_dot = &domain[dot + 1..];
    !after_dot.is_empty()
        && !domain[..dot].is_empty()
        && !domain[..dot]
            .chars()
            .any(|ch| matches!(ch, '\n' | '\r' | '\u{2028}' | '\u{2029}'))
        && !after_dot
            .chars()
            .any(|ch| matches!(ch, '\n' | '\r' | '\u{2028}' | '\u{2029}'))
}

fn locale_is_day_first(locale: &str) -> bool {
    let lower = locale.to_ascii_lowercase();
    ["en-gb", "en-au", "en-nz", "en-ie", "en-in"]
        .iter()
        .any(|prefix| lower.starts_with(prefix))
        || !lower.starts_with("en")
}

fn format_copied_at_with_locale(iso: &str, locale: &str) -> String {
    let Ok(parsed) = chrono::DateTime::parse_from_rfc3339(iso) else {
        return "Invalid Date".to_string();
    };
    let local = parsed.with_timezone(&chrono::Local);
    let year = local.year();
    let month = local.month();
    let day = local.day();
    let hour = local.hour();
    let minute = local.minute();
    let second = local.second();
    if locale_is_day_first(locale) {
        format!("{day:02}/{month:02}/{year:04}, {hour:02}:{minute:02}:{second:02}")
    } else {
        let hour12 = match hour % 12 {
            0 => 12,
            value => value,
        };
        let meridiem = if hour < 12 { "AM" } else { "PM" };
        format!("{month}/{day}/{year}, {hour12}:{minute:02}:{second:02} {meridiem}")
    }
}

/// `new Date(item.copied_at).toLocaleString()` approximation using the
/// system locale and local timezone (`ToolsContext::system` supplies the
/// locale identifier used by the calculator/timezone port).
pub fn clipboard_copied_label(iso: &str) -> String {
    let context = commandeer_tools::ToolsContext::system();
    format_copied_at_with_locale(iso, &context.locale)
}

/// Port of `clipboardMetadata(item)`.
pub fn clipboard_metadata(item: &ClipboardItem) -> Vec<PaletteMetadata> {
    vec![
        PaletteMetadata {
            label: "Copied".to_string(),
            value: clipboard_copied_label(&item.copied_at),
        },
        PaletteMetadata {
            label: "Length".to_string(),
            value: format!("{} chars", item.text.encode_utf16().count()),
        },
        PaletteMetadata {
            label: "Type".to_string(),
            value: clipboard_type(&item.text).to_string(),
        },
    ]
}

/// Port of `new Date(item.copied_at).toLocaleString()` sublabel + preview row.
pub fn clipboard_item_to_palette(item: &ClipboardItem) -> PaletteItem {
    let preview = utf16_slice_lossy(&item.text, 80).replace('\n', " ");
    PaletteItem {
        id: format!("clipboard:{}", item.id).into(),
        label: preview,
        sublabel: Some(clipboard_copied_label(&item.copied_at)),
        icon: "snippet".to_string(),
        source: Some(CommandSource::Clipboard),
        data: ItemPayload::Clipboard {
            id: item.id.clone(),
            text: item.text.clone(),
            copied_at: item.copied_at.clone(),
        },
        accessories: vec![PaletteAccessory {
            text: Some(clipboard_type(&item.text).to_string()),
            icon: None,
            color: None,
        }],
        metadata: clipboard_metadata(item),
        ..PaletteItem::default()
    }
}

/// Extract the typed clipboard payload carried by history/action items.
pub fn clipboard_item_from_item(item: &PaletteItem) -> Option<ClipboardItem> {
    match &item.data {
        ItemPayload::Clipboard {
            id,
            text,
            copied_at,
        } => Some(ClipboardItem {
            id: id.clone(),
            text: text.clone(),
            copied_at: copied_at.clone(),
        }),
        _ => None,
    }
}

/// Port of `clipboardProvider.getCommands()`.
pub fn clipboard_commands() -> Vec<ProviderCommand> {
    let mut history = ProviderCommand::new("clipboard:history", "Clipboard History", "snippet");
    history.description = Some("View recently copied items".to_string());
    history.source = Some(CommandSource::Clipboard);
    history.folder_name = Some("Tools".to_string());
    history.aliases = vec!["clipboard".to_string(), "history".to_string()];
    history.keywords = ["clipboard", "history", "paste"]
        .into_iter()
        .map(str::to_string)
        .collect();
    history.root_step = Some(RootStepFactory::ClipboardHistory);

    let mut clear = ProviderCommand::new("clipboard:clear", "Clear Clipboard History", "trash");
    clear.description = Some("Remove all clipboard history".to_string());
    clear.source = Some(CommandSource::Clipboard);
    clear.search_only = true;
    clear.action = Some(CommandAction::ClearClipboardHistory);

    vec![history, clear]
}

/// Confirm options for clearing clipboard history (action-panel/destructive
/// parity, including the remembered key).
pub fn clear_clipboard_confirm_options() -> ConfirmOptions {
    ConfirmOptions {
        key: Some("clear-clipboard-history".to_string()),
        message: "Clear all clipboard history?".to_string(),
        detail: Some("This clipboard history cannot be recovered.".to_string()),
        confirm_label: Some("Clear".to_string()),
        cancel_label: None,
        danger: true,
    }
}

pub(crate) fn load_history(host: &mut dyn ProviderHost) -> Result<Vec<PaletteItem>, String> {
    let items = host.read_clipboard_history()?;
    Ok(items.iter().map(clipboard_item_to_palette).collect())
}

pub(crate) fn select_history(
    item: &PaletteItem,
    host: &mut dyn ProviderHost,
) -> Result<ProviderStepResult, String> {
    let clipboard_item = clipboard_item_from_item(item)
        .ok_or_else(|| "clipboard item has no clipboard payload".to_string())?;
    let pasted = host.paste_to_previous(&clipboard_item.text)?;
    if !pasted {
        host.toast("Copied — press Ctrl+V to paste", ToastTone::Success);
    }
    Ok(ProviderStepResult::Done)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::{HostRequest, MemoryHost};
    use crate::model::{ActivationOutcome, ProviderStep, RootActivation};
    use commandeer_core::palette::ItemPayload;

    fn item(id: &str, text: &str, copied_at: &str) -> ClipboardItem {
        ClipboardItem::new(id, text, copied_at)
    }

    #[test]
    fn clipboard_type_matches_reference_regexes() {
        assert_eq!(clipboard_type("https://example.test/a"), "link");
        assert_eq!(clipboard_type("HTTP://EXAMPLE.TEST"), "link");
        assert_eq!(clipboard_type("http://x"), "link");
        assert_eq!(clipboard_type("https://"), "link");
        assert_eq!(clipboard_type("user@example.com"), "email");
        assert_eq!(clipboard_type("USER@EXAMPLE.CO.UK"), "email");
        assert_eq!(clipboard_type("a@b.c"), "email");
        assert_eq!(clipboard_type(" user@example.com"), "text");
        assert_eq!(clipboard_type("user@example.com "), "text");
        assert_eq!(clipboard_type("a@@b.c"), "text");
        assert_eq!(clipboard_type("a@b"), "text");
        assert_eq!(clipboard_type("plain text"), "text");
        // JS \s includes FEFF but excludes U+0085.
        assert_eq!(clipboard_type("user\u{feff}@example.com"), "text");
        assert_eq!(clipboard_type("user\u{0085}@example.com"), "email");
        assert_eq!(clipboard_type(""), "text");
    }

    #[test]
    fn commands_match_reference_order_metadata_and_gates() {
        let commands = clipboard_commands();
        assert_eq!(
            commands
                .iter()
                .map(|command| command.id.as_str())
                .collect::<Vec<_>>(),
            vec!["clipboard:history", "clipboard:clear"]
        );
        let history = &commands[0];
        assert_eq!(history.label, "Clipboard History");
        assert_eq!(
            history.description.as_deref(),
            Some("View recently copied items")
        );
        assert_eq!(history.icon, "snippet");
        assert_eq!(history.source, Some(CommandSource::Clipboard));
        assert_eq!(history.folder_name.as_deref(), Some("Tools"));
        assert_eq!(history.aliases, vec!["clipboard", "history"]);
        assert_eq!(history.keywords, vec!["clipboard", "history", "paste"]);
        assert_eq!(history.action_label, None);
        assert_eq!(history.root_step, Some(RootStepFactory::ClipboardHistory));
        assert_eq!(
            history.activation(),
            RootActivation::PushStep(Box::new(ProviderStep::clipboard_history()))
        );

        let clear = &commands[1];
        assert_eq!(clear.label, "Clear Clipboard History");
        assert_eq!(
            clear.description.as_deref(),
            Some("Remove all clipboard history")
        );
        assert_eq!(clear.icon, "trash");
        assert_eq!(clear.source, Some(CommandSource::Clipboard));
        assert_eq!(clear.folder_name, None);
        assert!(clear.search_only);
        assert!(clear.keywords.is_empty());
        assert!(clear.aliases.is_empty());
        assert_eq!(clear.action_label, None);
        assert_eq!(clear.action, Some(CommandAction::ClearClipboardHistory));
        assert_eq!(clear.root_step, None);
        assert_eq!(
            clear.activation(),
            RootActivation::Action(CommandAction::ClearClipboardHistory)
        );
    }

    #[test]
    fn history_step_loads_rows_with_metadata_preview_and_typed_payload() {
        let step = ProviderStep::clipboard_history();
        assert_eq!(step.id, "clipboard:history");
        assert_eq!(step.label, "Clipboard History");
        assert_eq!(step.placeholder, "Select an item to paste...");
        assert_eq!(step.icon, None);
        assert!(step.capabilities().has_load);

        let mut host = MemoryHost::new();
        let long = format!("line one\n{}", "a".repeat(90));
        host.clipboard_history = vec![
            item("one", "https://example.test/", "2026-08-07T12:34:56Z"),
            item("two", &long, "not a date"),
            item("three", "me@example.com", "2026-08-07T12:34:56Z"),
        ];
        let items = step.load(&mut host).unwrap();
        assert_eq!(host.requests, vec![HostRequest::ReadClipboardHistory]);
        assert_eq!(items.len(), 3);

        let copied = clipboard_copied_label("2026-08-07T12:34:56Z");
        let link = &items[0];
        assert_eq!(link.id.as_str(), "clipboard:one");
        assert_eq!(link.label, "https://example.test/");
        assert_eq!(link.sublabel.as_deref(), Some(copied.as_str()));
        assert_eq!(link.icon, "snippet");
        assert_eq!(link.source, Some(CommandSource::Clipboard));
        assert_eq!(
            link.data,
            ItemPayload::Clipboard {
                id: "one".to_string(),
                text: "https://example.test/".to_string(),
                copied_at: "2026-08-07T12:34:56Z".to_string(),
            }
        );
        assert_eq!(
            link.accessories,
            vec![PaletteAccessory {
                text: Some("link".to_string()),
                icon: None,
                color: None,
            }]
        );
        assert_eq!(
            link.metadata
                .iter()
                .map(|entry| (entry.label.as_str(), entry.value.as_str()))
                .collect::<Vec<_>>(),
            vec![
                ("Copied", copied.as_str()),
                ("Length", "21 chars"),
                ("Type", "link")
            ]
        );

        let preview = &items[1];
        assert_eq!(preview.label, format!("line one {}", "a".repeat(71)));
        assert_eq!(preview.sublabel.as_deref(), Some("Invalid Date"));
        assert_eq!(
            preview.metadata[0],
            PaletteMetadata {
                label: "Copied".to_string(),
                value: "Invalid Date".to_string(),
            }
        );
        assert_eq!(
            preview.metadata[1].value,
            format!("{} chars", long.encode_utf16().count())
        );
        assert_eq!(preview.metadata[2].value, "text");
        assert_eq!(items[2].metadata[2].value, "email");
        assert_eq!(
            items[2].accessories,
            vec![PaletteAccessory {
                text: Some("email".to_string()),
                icon: None,
                color: None,
            }]
        );

        assert_eq!(clipboard_copied_label("not a date"), "Invalid Date");
    }

    #[test]
    fn history_select_pastes_via_host_and_prompts_only_when_not_delivered() {
        let step = ProviderStep::clipboard_history();
        let mut host = MemoryHost::new();
        host.clipboard_history = vec![item("one", "synthetic text", "2026-08-07T12:34:56Z")];
        let items = step.load(&mut host).unwrap();
        host.requests.clear();
        assert_eq!(
            step.on_select(&items[0], &mut host).unwrap(),
            ProviderStepResult::Done
        );
        assert_eq!(
            host.requests,
            vec![HostRequest::PasteToPrevious {
                text: "synthetic text".to_string()
            }]
        );

        let mut copy_only = MemoryHost::new();
        copy_only.clipboard_history = vec![item("one", "synthetic text", "2026-08-07T12:34:56Z")];
        copy_only.paste_succeeds = false;
        let items = step.load(&mut copy_only).unwrap();
        copy_only.requests.clear();
        assert_eq!(
            step.on_select(&items[0], &mut copy_only).unwrap(),
            ProviderStepResult::Done
        );
        assert_eq!(
            copy_only.requests,
            vec![
                HostRequest::PasteToPrevious {
                    text: "synthetic text".to_string()
                },
                HostRequest::Toast {
                    message: "Copied — press Ctrl+V to paste".to_string(),
                    tone: ToastTone::Success,
                },
            ]
        );
    }

    #[test]
    fn clear_command_requires_destructive_confirmation_before_clearing() {
        let commands = clipboard_commands();
        let clear = &commands[1];
        let mut host = MemoryHost::new();
        host.clipboard_history = vec![item("one", "synthetic", "2026-08-07T12:34:56Z")];
        host.queue_confirm(false);
        assert_eq!(clear.activate(&mut host).unwrap(), ActivationOutcome::Done);
        assert_eq!(host.clipboard_history.len(), 1);
        assert_eq!(
            host.requests,
            vec![HostRequest::Confirm(ConfirmOptions {
                key: Some("clear-clipboard-history".to_string()),
                message: "Clear all clipboard history?".to_string(),
                detail: Some("This clipboard history cannot be recovered.".to_string()),
                confirm_label: Some("Clear".to_string()),
                cancel_label: None,
                danger: true,
            })]
        );

        let mut confirmed = MemoryHost::new();
        confirmed.clipboard_history = vec![item("one", "synthetic", "2026-08-07T12:34:56Z")];
        confirmed.queue_confirm(true);
        assert_eq!(
            clear.activate(&mut confirmed).unwrap(),
            ActivationOutcome::Done
        );
        assert!(confirmed.clipboard_history.is_empty());
        assert_eq!(
            confirmed.requests,
            vec![
                HostRequest::Confirm(ConfirmOptions {
                    key: Some("clear-clipboard-history".to_string()),
                    message: "Clear all clipboard history?".to_string(),
                    detail: Some("This clipboard history cannot be recovered.".to_string()),
                    confirm_label: Some("Clear".to_string()),
                    cancel_label: None,
                    danger: true,
                }),
                HostRequest::ClearClipboardHistory,
                HostRequest::Toast {
                    message: "Clipboard history cleared".to_string(),
                    tone: ToastTone::Success,
                },
            ]
        );

        let mut suppressed = MemoryHost::new();
        suppressed.suppress_confirm("clear-clipboard-history");
        assert_eq!(
            clear.activate(&mut suppressed).unwrap(),
            ActivationOutcome::Done
        );
        assert_eq!(suppressed.requests_for("clear_clipboard_history").len(), 1);
    }
}

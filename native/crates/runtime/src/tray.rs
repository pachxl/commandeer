//! Typed tray menu model and event mapping.
//!
//! This module does not create, mutate or click a live tray icon. The GPUI
//! composition root owns the real Windows tray shell adapter and feeds the
//! selected menu item's stable string id back through [`TrayEvent`].

pub const TRAY_ICON_ID: &str = "main";
pub const TRAY_TOOLTIP: &str = "Commandeer";
pub const TRAY_SHOW_MENU_ON_LEFT_CLICK: bool = true;
const _: () = assert!(TRAY_SHOW_MENU_ON_LEFT_CLICK);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayMenuItemId {
    ShowPalette,
    Autostart,
    Quit,
}

impl TrayMenuItemId {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ShowPalette => "show",
            Self::Autostart => "autostart",
            Self::Quit => "quit",
        }
    }

    pub fn parse(id: &str) -> Option<Self> {
        match id {
            "show" => Some(Self::ShowPalette),
            "autostart" => Some(Self::Autostart),
            "quit" => Some(Self::Quit),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayMenuEntryKind {
    Normal,
    Check { checked: bool },
    Separator,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TrayMenuItem {
    pub id: Option<TrayMenuItemId>,
    pub label: &'static str,
    pub kind: TrayMenuEntryKind,
    pub enabled: bool,
}

/// Ordered tray menu matching the reference: Show Palette, checked Start at
/// Login, separator, Quit Commandeer.
pub fn tray_menu(autostart_enabled: bool) -> Vec<TrayMenuItem> {
    vec![
        TrayMenuItem {
            id: Some(TrayMenuItemId::ShowPalette),
            label: "Show Palette",
            kind: TrayMenuEntryKind::Normal,
            enabled: true,
        },
        TrayMenuItem {
            id: Some(TrayMenuItemId::Autostart),
            label: "Start at Login",
            kind: TrayMenuEntryKind::Check {
                checked: autostart_enabled,
            },
            enabled: true,
        },
        TrayMenuItem {
            id: None,
            label: "",
            kind: TrayMenuEntryKind::Separator,
            enabled: false,
        },
        TrayMenuItem {
            id: Some(TrayMenuItemId::Quit),
            label: "Quit Commandeer",
            kind: TrayMenuEntryKind::Normal,
            enabled: true,
        },
    ]
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TrayEvent {
    pub item: TrayMenuItemId,
}

impl TrayEvent {
    pub fn from_menu_id(id: &str) -> Result<Self, TrayError> {
        TrayMenuItemId::parse(id)
            .map(|item| Self { item })
            .ok_or(TrayError::UnknownMenuId)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayIntent {
    /// "Show Palette" uses the reference toggle behavior.
    TogglePalette,
    /// "Start at Login" flips the current autostart state and updates the
    /// check mark from the resulting state.
    SetAutostart(bool),
    Quit,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrayError {
    UnknownMenuId,
}

impl std::fmt::Display for TrayError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnknownMenuId => write!(formatter, "unknown tray menu item id"),
        }
    }
}

impl std::error::Error for TrayError {}

/// Translate a validated tray menu event into a typed resident intent.
/// `autostart_enabled` is the current effective autostart state; the checkable
/// item toggles from it rather than assuming a hard-coded target.
pub fn map_tray_event(event: TrayEvent, autostart_enabled: bool) -> TrayIntent {
    match event.item {
        TrayMenuItemId::ShowPalette => TrayIntent::TogglePalette,
        TrayMenuItemId::Autostart => TrayIntent::SetAutostart(!autostart_enabled),
        TrayMenuItemId::Quit => TrayIntent::Quit,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menu_preserves_reference_order_labels_and_check_state() {
        let unchecked = tray_menu(false);
        assert_eq!(unchecked.len(), 4);
        assert_eq!(unchecked[0].id, Some(TrayMenuItemId::ShowPalette));
        assert_eq!(unchecked[0].label, "Show Palette");
        assert_eq!(unchecked[0].kind, TrayMenuEntryKind::Normal);
        assert_eq!(unchecked[1].id, Some(TrayMenuItemId::Autostart));
        assert_eq!(unchecked[1].label, "Start at Login");
        assert_eq!(
            unchecked[1].kind,
            TrayMenuEntryKind::Check { checked: false }
        );
        assert_eq!(unchecked[2].kind, TrayMenuEntryKind::Separator);
        assert_eq!(unchecked[2].id, None);
        assert_eq!(unchecked[3].id, Some(TrayMenuItemId::Quit));
        assert_eq!(unchecked[3].label, "Quit Commandeer");

        let checked = tray_menu(true);
        assert_eq!(checked[1].kind, TrayMenuEntryKind::Check { checked: true });
        assert_eq!(TRAY_ICON_ID, "main");
        assert_eq!(TRAY_TOOLTIP, "Commandeer");
    }

    #[test]
    fn menu_events_parse_only_known_ids() {
        assert_eq!(
            TrayEvent::from_menu_id("show"),
            Ok(TrayEvent {
                item: TrayMenuItemId::ShowPalette
            })
        );
        assert_eq!(
            TrayEvent::from_menu_id("autostart"),
            Ok(TrayEvent {
                item: TrayMenuItemId::Autostart
            })
        );
        assert_eq!(
            TrayEvent::from_menu_id("quit"),
            Ok(TrayEvent {
                item: TrayMenuItemId::Quit
            })
        );
        assert_eq!(TrayEvent::from_menu_id(""), Err(TrayError::UnknownMenuId));
        assert_eq!(
            TrayEvent::from_menu_id("command-hotkey"),
            Err(TrayError::UnknownMenuId)
        );
        assert_eq!(
            TrayEvent::from_menu_id("SHOW"),
            Err(TrayError::UnknownMenuId)
        );
    }

    #[test]
    fn tray_events_map_to_typed_intents_with_toggle_semantics() {
        let show = TrayEvent {
            item: TrayMenuItemId::ShowPalette,
        };
        let autostart = TrayEvent {
            item: TrayMenuItemId::Autostart,
        };
        let quit = TrayEvent {
            item: TrayMenuItemId::Quit,
        };
        assert_eq!(map_tray_event(show, false), TrayIntent::TogglePalette);
        assert_eq!(map_tray_event(show, true), TrayIntent::TogglePalette);
        assert_eq!(
            map_tray_event(autostart, false),
            TrayIntent::SetAutostart(true)
        );
        assert_eq!(
            map_tray_event(autostart, true),
            TrayIntent::SetAutostart(false)
        );
        assert_eq!(map_tray_event(quit, true), TrayIntent::Quit);
    }
}

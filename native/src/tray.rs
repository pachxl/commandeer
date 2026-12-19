//! Windows system-tray icon adapter.
//!
//! The typed menu model lives in `commandeer_runtime::tray`. This module builds
//! the real `tray-icon`/`muda` icon and menu from that model. Create, mutate and
//! drop `Tray` on the GPUI foreground thread: `tray-icon` requires the thread
//! that pumps Win32 messages, and its icon/menu handles are `Rc`-backed.
//!
//! The menu callback is installed as the process-wide `muda::MenuEvent` handler
//! and runs synchronously on the Win32 message-pump thread while the menu
//! subclass handles `WM_COMMAND`. It must not block. Because `muda` still holds
//! the menu item's borrow during that dispatch, defer calls that mutate the
//! tray menu (for example `Tray::set_autostart_checked`) until after the
//! callback returns.

use std::sync::{Arc, Mutex, OnceLock};

use anyhow::Context as _;
use commandeer_runtime::{
    identity::ProfileIdentity,
    tray::{
        TRAY_ICON_ID, TRAY_SHOW_MENU_ON_LEFT_CLICK, TrayMenuEntryKind, TrayMenuItemId, tray_menu,
    },
};
use tray_icon::{
    Icon, TrayIcon, TrayIconBuilder,
    menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem},
};

type TrayHandler = Arc<dyn Fn(TrayMenuItemId) + Send + Sync + 'static>;

static HANDLER: OnceLock<Mutex<Option<TrayHandler>>> = OnceLock::new();

fn dispatch_menu_event(event: MenuEvent) {
    let Some(item) = TrayMenuItemId::parse(event.id.as_ref()) else {
        return;
    };
    let handler = HANDLER.get().and_then(|slot| {
        slot.lock()
            .unwrap_or_else(|error| error.into_inner())
            .as_ref()
            .map(Arc::clone)
    });
    if let Some(handler) = handler {
        handler(item);
    }
}

fn install_handler(handler: TrayHandler) {
    let slot = HANDLER.get_or_init(|| {
        MenuEvent::set_event_handler(Some(dispatch_menu_event));
        Mutex::new(None)
    });
    *slot.lock().unwrap_or_else(|error| error.into_inner()) = Some(handler);
}

/// Live tray icon and menu for the GPUI foreground thread.
///
/// Dropping removes the icon and clears the menu callback. Never send or drop
/// this value from another thread.
pub struct Tray {
    _icon: TrayIcon,
    autostart_item: CheckMenuItem,
    handler: TrayHandler,
}

impl Tray {
    /// Create the production tray (`Commandeer` tooltip) with the menu
    /// `Show Palette`, checked `Start at Login`, separator, `Quit Commandeer`.
    ///
    /// Must run on the GPUI foreground thread after its Win32 message pump is
    /// active. `on_event` is invoked for each selected menu item and must not
    /// block.
    pub fn new(
        autostart_enabled: bool,
        on_event: impl Fn(TrayMenuItemId) + Send + Sync + 'static,
    ) -> anyhow::Result<Self> {
        Self::new_with_identity(&ProfileIdentity::production(), autostart_enabled, on_event)
    }

    /// Like [`Self::new`], but uses `identity.display_name()` as the tooltip
    /// so preview/isolated profiles are distinguishable from production.
    pub fn new_with_identity(
        identity: &ProfileIdentity,
        autostart_enabled: bool,
        on_event: impl Fn(TrayMenuItemId) + Send + Sync + 'static,
    ) -> anyhow::Result<Self> {
        let menu = Menu::new();
        let mut autostart_item = None;
        for entry in tray_menu(autostart_enabled) {
            match entry.kind {
                TrayMenuEntryKind::Normal => {
                    let id = entry
                        .id
                        .ok_or_else(|| anyhow::anyhow!("tray menu item is missing an id"))?;
                    let item = MenuItem::with_id(id.as_str(), entry.label, entry.enabled, None);
                    menu.append(&item)
                        .context("Could not add a tray menu item")?;
                }
                TrayMenuEntryKind::Check { checked } => {
                    let id = entry
                        .id
                        .ok_or_else(|| anyhow::anyhow!("tray menu item is missing an id"))?;
                    let item = CheckMenuItem::with_id(
                        id.as_str(),
                        entry.label,
                        entry.enabled,
                        checked,
                        None,
                    );
                    menu.append(&item)
                        .context("Could not add the tray autostart item")?;
                    if id == TrayMenuItemId::Autostart {
                        autostart_item = Some(item);
                    }
                }
                TrayMenuEntryKind::Separator => {
                    let item = PredefinedMenuItem::separator();
                    menu.append(&item)
                        .context("Could not add the tray menu separator")?;
                }
            }
        }
        let autostart_item = autostart_item
            .ok_or_else(|| anyhow::anyhow!("tray menu is missing the autostart item"))?;
        let icon = load_icon()?;
        let icon = TrayIconBuilder::new()
            .with_id(TRAY_ICON_ID)
            .with_menu(Box::new(menu))
            .with_icon(icon)
            .with_tooltip(tooltip(identity))
            .with_menu_on_left_click(TRAY_SHOW_MENU_ON_LEFT_CLICK)
            .build()
            .context("Could not create the Commandeer tray icon")?;

        let handler: TrayHandler = Arc::new(on_event);
        install_handler(Arc::clone(&handler));
        Ok(Self {
            _icon: icon,
            autostart_item,
            handler,
        })
    }

    /// Update the `Start at Login` check mark. Call on the GPUI thread, outside
    /// the menu callback.
    pub fn set_autostart_checked(&self, enabled: bool) {
        self.autostart_item.set_checked(enabled);
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        if let Some(slot) = HANDLER.get() {
            let mut guard = slot.lock().unwrap_or_else(|error| error.into_inner());
            if guard
                .as_ref()
                .is_some_and(|current| Arc::ptr_eq(current, &self.handler))
            {
                *guard = None;
            }
        }
    }
}

/// Tooltip text for `identity`: `Commandeer` in production, the identity's
/// display name (`Commandeer Preview`, `Commandeer Test (<label>)`) otherwise.
pub fn tooltip(identity: &ProfileIdentity) -> String {
    identity.display_name()
}

fn load_icon() -> anyhow::Result<Icon> {
    // Prefer the icon embedded in the executable by build.rs (resource ID 1).
    if let Ok(icon) = Icon::from_resource(1, None) {
        return Ok(icon);
    }
    decode_bundled_icon()
}

fn decode_bundled_icon() -> anyhow::Result<Icon> {
    let image = image::load_from_memory(include_bytes!("../assets/tray.png"))
        .context("Could not decode the bundled tray icon")?;
    let rgba = image.to_rgba8();
    let (width, height) = rgba.dimensions();
    Icon::from_rgba(rgba.into_raw(), width, height)
        .map_err(|error| anyhow::anyhow!("Could not create the tray icon: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tooltip_uses_the_identity_display_name() {
        assert_eq!(tooltip(&ProfileIdentity::production()), "Commandeer");
        assert_eq!(tooltip(&ProfileIdentity::preview()), "Commandeer Preview");
        assert_eq!(
            tooltip(&ProfileIdentity::isolated("tray-test").unwrap()),
            "Commandeer Test (tray-test)"
        );
    }

    #[test]
    fn bundled_icon_decodes_to_rgba_pixels() {
        let image = image::load_from_memory(include_bytes!("../assets/tray.png"))
            .expect("bundled tray icon decodes");
        let rgba = image.to_rgba8();
        assert_eq!(rgba.dimensions(), (32, 32));
        assert_eq!(rgba.as_raw().len(), 32 * 32 * 4);
        let _ = decode_bundled_icon().expect("bundled tray icon");
    }
}

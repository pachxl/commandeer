//! GPUI-independent Windows resident lifecycle primitives for Commandeer.
//!
//! This crate owns the portable, testable boundaries of the resident shell:
//!
//! - [`identity`]: production/preview/isolated profile identities, the
//!   production `commandeer://` protocol and installed-path descriptor, and
//!   deterministic named-object names per user/session.
//! - [`intent`]: bounded typed activation intents. External links and forwarded
//!   launches can only request palette toggles/open/navigation or screenshot
//!   capture; they are never deserialized as trusted hotkeys or executables.
//! - [`deep_link`]: exact replay of the reference `commandeer://` routing
//!   syntax, including escaped command IDs and launch-argument scanning.
//! - [`single_instance`]: per-user/session primary-instance lock and
//!   same-user-authenticated local named-pipe forwarding. Windows-only.
//! - [`focus`]: generation-guarded palette/overlay focus-loss boundaries.
//! - [`autostart`]: autostart enable/query/disable through an explicit
//!   injected registry adapter; this crate never opens the real registry.
//! - [`tray`]: typed tray menu model and event mapping for the native tray
//!   adapter; this crate never creates or mutates a live tray icon.
//!
//! The crate is deliberately independent of GPUI, Tauri and any window/event
//! loop. The composition root owns GPUI windows, the tray shell adapter, the
//! real registry adapter, protocol registration and process startup.

pub mod autostart;
pub mod deep_link;
pub mod focus;
pub mod identity;
pub mod intent;

#[cfg(target_os = "windows")]
pub mod single_instance;

pub mod tray;

pub use autostart::{
    AUTOSTART_RUN_KEY, AUTOSTART_STARTUP_APPROVED_KEY, AutostartError, AutostartRegistryAdapter,
    AutostartService, ExecutablePathError, RegistryError, RegistryHive, RegistryValue,
    STARTUP_APPROVED_ENABLED_BYTES, format_autostart_command,
};
pub use deep_link::{DeepLinkError, activation_from_launch_args, parse_deep_link};
pub use focus::{
    AUTOHIDE_DIAGNOSTIC_ENV, AutoHidePolicy, ClickAwayBoundary, ClickAwayDecision, DismissRequest,
    DismissalReason, ResidentSurface, StayReason,
};
pub use identity::{
    IdentityError, InstanceNames, MAX_ISOLATED_NAMESPACE_BYTES, MAX_SCOPE_KEY_BYTES,
    PREVIEW_AUTOSTART_VALUE_NAME, PRODUCTION_AUTOSTART_VALUE_NAME, PRODUCTION_EXECUTABLE_NAME,
    PRODUCTION_IDENTIFIER, PRODUCTION_INSTALL_DIR_NAME, PRODUCTION_PROTOCOL_DESCRIPTION,
    PRODUCTION_PROTOCOL_REGISTRY_KEY, PRODUCTION_PROTOCOL_SCHEME, ProfileIdentity, ProfileKind,
    ProtocolBinding, instance_names, production_installed_executable,
};
pub use intent::{ActivationIntent, IntentError, MAX_COMMAND_ID_BYTES, MAX_DEEP_LINK_BYTES};
pub use tray::{
    TRAY_ICON_ID, TRAY_SHOW_MENU_ON_LEFT_CLICK, TRAY_TOOLTIP, TrayError, TrayEvent, TrayIntent,
    TrayMenuEntryKind, TrayMenuItem, TrayMenuItemId, map_tray_event, tray_menu,
};

#[cfg(target_os = "windows")]
pub use single_instance::{
    IPC_HEADER_BYTES, IPC_MAGIC, InstanceError, InstanceHandle, LaunchError, LaunchOutcome,
    MAX_IPC_FRAME_BYTES, MAX_IPC_PAYLOAD_BYTES, PrimaryInstance, SecondaryInstance, WireError,
    acquire, acquire_for_launch,
};

//! Actionable typed root-command providers for the native Windows palette.
//!
//! This crate is independent of GPUI, Tauri and the parent workspace manifest.
//! It ports the legacy provider/command conversion for the Windows migration
//! families that `native/src/palette.rs` did not yet expose:
//! - scripts (discovery metadata, argument requirements, confirmation, inline
//!   live output) and the feature-gated web search command;
//! - Quick Links (templates, input steps, add/remove flows and URL encoding);
//! - Notes (preview, detail Markdown, copy and add/remove navigation);
//! - Windows System commands (power/session confirmations and appearance);
//! - Settings discovery, sub-steps, forms, path validation, hotkeys, themes,
//!   sliders and feature gates;
//! - provider registry metadata/order and root catalog assembly.
//!
//! All side effects are typed [`host::HostRequest`]s. Nothing in this crate
//! opens a URL/path, runs a script, writes configuration, confirms a dialog,
//! or calls a Windows API directly. Tests inject [`host::MemoryHost`] with
//! synthetic data. The composition root maps requests onto the current
//! `commandeer-services`, `commandeer-windows`, `commandeer-files` and
//! `commandeer-tools` APIs as documented in `README.md`.

pub mod host;
pub mod model;
pub mod notes;
pub mod quicklinks;
pub mod registry;
pub mod scripts;
pub mod settings;
pub mod system;
mod util;

pub use host::{HostRequest, HostResponse, MemoryHost, ProviderHost};
pub use model::{
    ActivationOutcome, CommandAction, CommandData, FeatureFlags, FeatureToggle, FormValues,
    HotkeyKind, ProviderCommand, ProviderStep, ProviderStepResult, RootActivation, RootStepFactory,
    StepBehavior, SystemActionId, ToastTone, execute_action,
};
pub use notes::{note_commands, note_preview};
pub use quicklinks::{
    QUICKLINK_QUERY_PLACEHOLDER, expand_quicklink_template, quicklink_commands,
    quicklink_has_template,
};
pub use registry::{
    ALL_PROVIDERS, APPS_PROVIDER, BOOKMARKS_PROVIDER, CALCULATOR_PROVIDER, CLIPBOARD_PROVIDER,
    MONITOR_INPUT_PROVIDER, NOTES_PROVIDER, PROCESSES_PROVIDER, ProviderBucket, ProviderSpec,
    QUICKLINKS_PROVIDER, SCREENSHOT_PROVIDER, SYSTEM_PROVIDER, TOOLS_PROVIDER, VOLUME_PROVIDER,
    build_root_catalog, load_root_catalog, ordered_providers, validate_provider_order,
};
pub use scripts::{
    InlineScript, ScriptArgumentRequirement, ScriptDiscovery, argument_kind_is_known,
    discover_script_commands, inline_refresh_key, inline_scripts, is_builtin_icon,
    is_inline_script, legacy_root_prefix, script_accessories, script_argument_requirements,
    script_has_arguments, script_icon, script_metadata, script_needs_confirmation,
    script_required_argument_indexes, script_title, scripts_to_commands, web_search_command,
};
pub use settings::{
    BUILTIN_THEME_NAMES, CONFIG_WRITE_DEBOUNCE_MS, DEFAULT_GAME_HOTKEY, DEFAULT_HOTKEY,
    DEFAULT_SCREENSHOT_HOTKEY, DEFAULT_THEME, DebouncedConfigWriter, ParsedPaths, PathPlatform,
    RETIRED_SETTINGS_STYLE_ID, SETTINGS_COMMAND_ID, SETTINGS_ROOT_STEP_ID, change_scale_value,
    change_transparency_value, choose_theme_items, effective_style_name, form_text_value,
    normalize_absolute_path, parse_search_roots, percent_to_scale, percent_to_transparency,
    redirect_retired_target, scale_to_percent, scripts_directory_form_field,
    search_roots_form_field, search_roots_items, settings_command, settings_root_items,
    style_gate_is_supported, theme_catalog_from_store, theme_catalog_names,
    transparency_slider_percent, transparency_to_percent,
};
pub use system::{SYSTEM_ACTION_SPECS, SystemActionSpec, system_action_spec, system_commands};

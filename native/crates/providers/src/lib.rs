//! Actionable typed root-command providers for the native Windows palette.
//!
//! This crate is independent of GPUI, Tauri and the parent workspace manifest.
//! It ports the legacy provider/command conversion for the Windows migration
//! families:
//! - scripts (discovery metadata, argument requirements, confirmation, inline
//!   live output) and the feature-gated web search command;
//! - Quick Links (templates, input steps, add/remove flows and URL encoding);
//! - Notes (preview, detail Markdown, copy and add/remove navigation);
//! - Windows System commands (power/session confirmations and appearance);
//! - Settings discovery, sub-steps, forms, path validation, hotkeys, themes,
//!   sliders and feature gates;
//! - Apps, Screenshot, Volume, Monitor Input, Clipboard, Processes, Tools,
//!   Calculator and Bookmarks;
//! - Ctrl+K item actions (`actions`), provider search and root catalog
//!   assembly.
//!
//! All side effects are typed [`host::HostRequest`]s. Nothing in this crate
//! opens a URL/path, runs a script, writes configuration, confirms a dialog,
//! or calls a Windows API directly. Tests inject [`host::MemoryHost`] with
//! synthetic data. The composition root maps requests onto the current
//! `commandeer-services`, `commandeer-windows`, `commandeer-files` and
//! `commandeer-tools` APIs as documented in `README.md`.

pub mod actions;
pub mod apps;
pub mod bookmarks;
pub mod calculator;
pub mod clipboard;
pub mod host;
pub mod model;
pub mod monitor_input;
pub mod notes;
pub mod processes;
pub mod quicklinks;
pub mod registry;
pub mod screenshot;
pub mod scripts;
pub mod settings;
pub mod system;
pub mod tools;
mod util;
pub mod volume;

pub use actions::{
    ActionContext, ActionFlow, ItemAction, ItemActionKind, build_item_actions, execute_item_action,
    find_action,
};
pub use apps::{AppInfo, app_command, app_commands, load_app_commands};
pub use bookmarks::{
    PreparedBookmark, PreparedBookmarks, bookmark_command, bookmark_commands, bookmark_search,
    bookmark_search_from, load_bookmark_commands,
};
pub use calculator::{
    calculator_search_commands, calculator_search_commands_with_context,
    calculator_search_commands_with_rates,
};
pub use clipboard::{
    ClipboardItem, clear_clipboard_confirm_options, clipboard_commands, clipboard_copied_label,
    clipboard_item_from_item, clipboard_item_to_palette, clipboard_metadata, clipboard_type,
};
pub use host::{HostRequest, HostResponse, MemoryHost, ProviderHost};
pub use model::{
    ActivationOutcome, CommandAction, CommandData, FeatureFlags, FeatureToggle, FormValues,
    HotkeyKind, ProviderCommand, ProviderStep, ProviderStepResult, RootActivation, RootStepFactory,
    StepBehavior, SystemActionId, ToastTone, execute_action,
};
pub use monitor_input::{
    MONITOR_INPUT_COMMAND_ID, MonitorInput, MonitorInputs, load_monitor_input_commands,
    monitor_input_commands, monitor_names,
};
pub use notes::{note_commands, note_preview};
pub use processes::{
    ProcessGroup, ProcessInfo, format_memory, group_sublabel, kill_all, kill_all_verified,
    kill_process_command, load_process_groups, load_process_groups_from, parse_kill_query,
    process_commands, process_group_from_item, process_group_to_item, process_search,
    process_search_from_groups,
};
pub use quicklinks::{
    QUICKLINK_QUERY_PLACEHOLDER, expand_quicklink_template, quicklink_commands,
    quicklink_has_template,
};
pub use registry::{
    ALL_PROVIDERS, APPS_PROVIDER, BOOKMARKS_PROVIDER, CALCULATOR_PROVIDER, CLIPBOARD_PROVIDER,
    MONITOR_INPUT_PROVIDER, NOTES_PROVIDER, PROCESSES_PROVIDER, PreparedProviderSearchSnapshot,
    ProviderBucket, ProviderSearchCost, ProviderSearchRow, ProviderSearchSnapshot, ProviderSpec,
    QUICKLINKS_PROVIDER, SCREENSHOT_PROVIDER, SYSTEM_PROVIDER, TOOLS_PROVIDER, VOLUME_PROVIDER,
    build_root_catalog, load_root_catalog, ordered_providers,
    search_provider_rows_from_prepared_snapshot, search_providers, search_providers_from_snapshot,
    validate_provider_order,
};
pub use screenshot::{screenshot_command, screenshot_commands};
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
pub use tools::{
    calculator_live_preview, commit_calculator_query, commit_calculator_query_with_context,
    commit_timezones_query, commit_timezones_query_with_context, timezones_live_preview,
    tools_commands,
};
pub use volume::{AudioDevice, VOLUME_MIXER_COMMAND_ID, volume_commands};

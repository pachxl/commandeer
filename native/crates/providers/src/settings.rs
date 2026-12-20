//! Settings discovery, feature gates, forms, hotkeys, themes and sliders.
//!
//! Ported from `src/commands/settings.ts`, `src/lib/configPaths.ts` and the
//! Windows branches of `src/lib/themes.ts` at reference commit `91a4244`.
//! Onix / Choose Style is retired by the migration plan: its legacy target id
//! is preserved only as a safe redirect to Settings. macOS permissions and
//! Linux-only gates are omitted on the Windows target.

use commandeer_core::palette::{FormField, FormFieldType, FormValue, PaletteItem};
use commandeer_core::ranking::js_trim;
use commandeer_services::{AppConfig, Theme};

use crate::host::ProviderHost;
use crate::model::{
    FeatureFlags, FeatureToggle, FormValues, HotkeyKind, ProviderCommand, ProviderStep,
    ProviderStepResult, RootStepFactory, ToastTone,
};
use crate::util::{js_round, non_empty_or};

pub const SETTINGS_ROOT_STEP_ID: &str = "settings:root";
pub const RETIRED_SETTINGS_STYLE_ID: &str = "settings:choose-style";
pub const DEFAULT_THEME: &str = "Tokyo Night";
pub const DEFAULT_HOTKEY: &str = "Ctrl+Space";
pub const DEFAULT_GAME_HOTKEY: &str = "Alt+Space";
pub const DEFAULT_SCREENSHOT_HOTKEY: &str = "Insert";
/// Reference slider persistence debounce (`CONFIG_WRITE_DEBOUNCE_MS`).
pub const CONFIG_WRITE_DEBOUNCE_MS: u32 = 300;

/// Ordered built-in theme names from `BUILTIN_THEMES` in `src/lib/themes.ts`.
pub const BUILTIN_THEME_NAMES: [&str; 27] = [
    "Tokyo Night",
    "Light",
    "Catppuccin Mocha",
    "Nord",
    "Dracula",
    "One Dark",
    "Monokai",
    "Gruvbox Dark",
    "Gruvbox Light",
    "Solarized Dark",
    "Solarized Light",
    "GitHub Dark",
    "GitHub Light",
    "Rosé Pine",
    "Everforest",
    "Ayu Mirage",
    "Kanagawa",
    "Night Owl",
    "Synthwave '84",
    "Crimson",
    "Matrix",
    "Ember",
    "Midnight Ocean",
    "Ultraviolet",
    "Sakura",
    "Sakura Night",
    "Beacon",
];

/// Port of `getAllThemes` name merging: built-ins first, then non-empty user
/// names whose lowercased name does not collide with a built-in (user order is
/// preserved; `StoreService::read_themes` supplies sorted user themes).
pub fn theme_catalog_names(user_theme_names: &[String]) -> Vec<String> {
    let builtin_lower: std::collections::HashSet<String> = BUILTIN_THEME_NAMES
        .iter()
        .map(|name| name.to_lowercase())
        .collect();
    let mut names: Vec<String> = BUILTIN_THEME_NAMES
        .iter()
        .map(|name| (*name).to_string())
        .collect();
    for name in user_theme_names {
        if name.is_empty() {
            continue;
        }
        let lower = name.to_lowercase();
        if !builtin_lower.contains(&lower) {
            names.push(name.clone());
        }
    }
    names
}

/// Same merge over `commandeer-services::Theme` records returned by
/// `StoreService::read_themes`.
pub fn theme_catalog_from_store(user_themes: &[Theme]) -> Vec<String> {
    let names: Vec<String> = user_themes.iter().map(|theme| theme.name.clone()).collect();
    theme_catalog_names(&names)
}

/// Safe mapping for a retired style navigation target. Never reused for any
/// other action; callers redirect it to the Settings command/root.
pub fn redirect_retired_target(command_id: &str) -> Option<&'static str> {
    (command_id == RETIRED_SETTINGS_STYLE_ID).then_some(crate::settings::SETTINGS_COMMAND_ID)
}

pub const SETTINGS_COMMAND_ID: &str = commandeer_core::palette::SETTINGS_COMMAND_ID;

/// `settingsCommand()` metadata with the typed Settings root step.
pub fn settings_command() -> ProviderCommand {
    let mut command = ProviderCommand::new(SETTINGS_COMMAND_ID, "Settings", "settings");
    command.description = Some("Configure Commandeer".to_string());
    command.keywords = [
        "settings",
        "config",
        "preferences",
        "theme",
        "transparency",
        "scripts",
        "directory",
        "search roots",
    ]
    .into_iter()
    .map(str::to_string)
    .collect();
    command.action_label = Some("Open Settings".to_string());
    command.root_step = Some(RootStepFactory::Settings);
    command
}

// ── Configured absolute paths (src/lib/configPaths.ts) ──────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PathPlatform {
    Unix,
    Windows,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedPaths {
    pub paths: Vec<String>,
    pub invalid: Vec<String>,
}

fn unquote(value: &str) -> String {
    let bytes = value.as_bytes();
    if bytes.len() >= 2 {
        let first = bytes[0] as char;
        let last = bytes[bytes.len() - 1] as char;
        if (first == '"' && last == '"') || (first == '\'' && last == '\'') {
            return js_trim(&value[1..value.len() - 1]).to_string();
        }
    }
    value.to_string()
}

fn is_windows_absolute(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'\\' | b'/')
    {
        return true;
    }
    let rest = if let Some(rest) = value.strip_prefix("\\\\") {
        rest
    } else if let Some(rest) = value.strip_prefix("//") {
        rest
    } else {
        return false;
    };
    let Some(separator) = rest.find(['\\', '/']) else {
        return false;
    };
    if separator == 0 {
        return false;
    }
    let after = &rest[separator + 1..];
    !after.is_empty() && !after.starts_with(['\\', '/'])
}

/// Port of `normalizeAbsolutePath`: strips one matching quote pair, rejects
/// empty/NUL/relative paths, and preserves separators and case.
pub fn normalize_absolute_path(raw: &str, platform: PathPlatform) -> Option<String> {
    let value = unquote(js_trim(raw));
    if value.is_empty() || value.contains('\0') {
        return None;
    }
    let absolute = match platform {
        PathPlatform::Windows => is_windows_absolute(&value),
        PathPlatform::Unix => value.starts_with('/'),
    };
    absolute.then_some(value)
}

/// Port of `parseSearchRoots`: one absolute root per line, blank lines and
/// duplicates removed, invalid lines returned trimmed in source order.
pub fn parse_search_roots(raw: &str, platform: PathPlatform) -> ParsedPaths {
    let mut paths = Vec::new();
    let mut invalid = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for line in raw.split('\n') {
        let line = line.strip_suffix('\r').unwrap_or(line);
        if js_trim(line).is_empty() {
            continue;
        }
        let Some(path) = normalize_absolute_path(line, platform) else {
            invalid.push(js_trim(line).to_string());
            continue;
        };
        let key = match platform {
            PathPlatform::Windows => path.to_lowercase(),
            PathPlatform::Unix => path.clone(),
        };
        if seen.insert(key) {
            paths.push(path);
        }
    }
    ParsedPaths { paths, invalid }
}

// ── Feature flags and root settings discovery ────────────────────────────────

/// Pure builder for the Windows settings root items in reference order.
/// `settings:choose-style` (Onix retired) and macOS permissions are omitted.
pub fn settings_root_items(
    config: &AppConfig,
    features: &FeatureFlags,
    autostart: bool,
) -> Vec<PaletteItem> {
    let transparency_percent = transparency_to_percent(config.transparency.unwrap_or(0.0));
    let scale_percent = scale_to_percent(config.palette_scale.unwrap_or(1.0));
    let theme_name = config.theme.as_deref().unwrap_or(DEFAULT_THEME);
    let global_hotkey = non_empty_or(config.global_hotkey.as_deref(), DEFAULT_HOTKEY);
    let game_hotkey = non_empty_or(config.global_hotkey_game.as_deref(), DEFAULT_GAME_HOTKEY);
    let screenshot_hotkey = non_empty_or(
        config.screenshot_hotkey.as_deref(),
        DEFAULT_SCREENSHOT_HOTKEY,
    );
    let scripts_dir = if config.scripts_dir.is_empty() {
        "Not configured".to_string()
    } else {
        config.scripts_dir.clone()
    };
    let search_roots_sublabel = match config.search_paths.as_ref() {
        Some(paths) if !paths.is_empty() => format!(
            "{} custom {} — restart after changing",
            paths.len(),
            if paths.len() == 1 { "root" } else { "roots" }
        ),
        _ => "Platform defaults — Desktop, Documents, Downloads".to_string(),
    };
    let auto_update_on = config.auto_update.unwrap_or(true);
    let per_monitor_alt_tab_on = config.per_monitor_alt_tab.unwrap_or(false);
    let window_drag_on = config.window_drag.unwrap_or(false);

    let item = |id: &str,
                label: &str,
                sublabel: String,
                icon: &str,
                is_folder: bool,
                action_label: &str|
     -> PaletteItem {
        PaletteItem {
            id: id.into(),
            label: label.to_string(),
            sublabel: Some(sublabel),
            icon: icon.to_string(),
            is_folder,
            action_label: Some(action_label.to_string()),
            ..PaletteItem::default()
        }
    };

    let mut items = vec![
        item(
            "settings:choose-theme",
            "Choose Theme…",
            format!("Current: {theme_name}"),
            "moon",
            true,
            "Open",
        ),
        item(
            "settings:transparency",
            "Window Transparency",
            format!("Current: {transparency_percent}% - Use slider to adjust"),
            "eye",
            true,
            "Open",
        ),
        item(
            "settings:scale",
            "Scale",
            format!("Current: {scale_percent}% - Use slider to adjust"),
            "scale",
            true,
            "Open",
        ),
        item(
            "settings:autostart",
            "Start at Login",
            if autostart { "On" } else { "Off" }.to_string(),
            "power",
            false,
            "Toggle",
        ),
        item(
            "settings:auto-update",
            "Automatic Updates",
            if auto_update_on {
                "On — installs new releases in the background".to_string()
            } else {
                "Off — never updates itself".to_string()
            },
            "refresh",
            false,
            "Toggle",
        ),
    ];

    let mut game_mode = item(
        "settings:toggle-game-mode",
        "Game Mode",
        format!(
            "{} — uses the game hotkey (Ctrl+G)",
            if features.game_mode { "On" } else { "Off" }
        ),
        "gamepad",
        false,
        "Toggle",
    );
    game_mode.icon_color = Some("#39ff14".to_string());
    items.push(game_mode);

    items.extend([
        item(
            "settings:toggle-hotkey",
            "Toggle Hotkey",
            format!("Current: {global_hotkey} — opens the palette"),
            "keyboard",
            true,
            "Change",
        ),
        item(
            "settings:game-hotkey",
            "Game Mode Hotkey",
            format!("Current: {game_hotkey} — used when Game Mode is on"),
            "gamepad",
            true,
            "Change",
        ),
        item(
            "settings:screenshot-hotkey",
            "Screenshot Hotkey",
            format!("Current: {screenshot_hotkey} — starts region capture"),
            "camera",
            true,
            "Change",
        ),
        item(
            "settings:per-monitor-alt-tab",
            "Per-Monitor Alt+Tab",
            if per_monitor_alt_tab_on {
                "On — local windows + top maximized windows from other displays; Ctrl+Alt+1/2 focuses displays"
                    .to_string()
            } else {
                "Off — use the standard Windows switcher".to_string()
            },
            "window",
            false,
            "Toggle",
        ),
        item(
            "settings:window-drag",
            "Alt-Drag Windows",
            format!(
                "{} — hold Alt to move, Alt + right-drag to resize any window",
                if window_drag_on { "On" } else { "Off" }
            ),
            "window",
            false,
            "Toggle",
        ),
    ]);

    let mut claude = item(
        "settings:toggle-claude-usage",
        "Claude Usage Panel",
        if features.claude_usage { "On" } else { "Off" }.to_string(),
        "chart",
        false,
        "Toggle",
    );
    claude.icon_color = Some("#D97757".to_string());
    items.push(claude);

    let mut codex = item(
        "settings:toggle-codex-usage",
        "Codex Usage Panel",
        if features.codex_usage { "On" } else { "Off" }.to_string(),
        "chart",
        false,
        "Toggle",
    );
    codex.icon_color = Some("#10A37F".to_string());
    items.push(codex);

    let mut antigravity = item(
        "settings:toggle-antigravity-usage",
        "Antigravity Usage Panel",
        if features.antigravity_usage {
            "On — reads quota from the agy CLI".to_string()
        } else {
            "Off".to_string()
        },
        "chart",
        false,
        "Toggle",
    );
    antigravity.icon_color = Some("#4285F4".to_string());
    items.push(antigravity);

    items.extend([
        item(
            "settings:toggle-system-stats",
            "System Stats Panel",
            if features.system_stats {
                "On — CPU, RAM, GPU".to_string()
            } else {
                "Off".to_string()
            },
            "cpu",
            false,
            "Toggle",
        ),
        item(
            "settings:toggle-web-search",
            "Web Search Command",
            if features.web_search { "On" } else { "Off" }.to_string(),
            "search",
            false,
            "Toggle",
        ),
        item(
            "settings:scripts-directory",
            "Scripts Directory…",
            scripts_dir.clone(),
            "folder",
            true,
            "Change",
        ),
        item(
            "settings:open-scripts",
            "Open Scripts Folder",
            scripts_dir,
            "folder",
            false,
            "Open Folder",
        ),
        item(
            "settings:search-roots",
            "File Search Roots…",
            search_roots_sublabel,
            "search",
            true,
            "Configure",
        ),
        item(
            "settings:open-data",
            "Open Data Folder",
            "Notes, themes, config".to_string(),
            "folder",
            false,
            "Open Folder",
        ),
    ]);

    items
}

pub(crate) fn load_settings_root(host: &mut dyn ProviderHost) -> Result<Vec<PaletteItem>, String> {
    let config = host.read_config()?;
    let features = host.read_features()?;
    let autostart = host.get_autostart().unwrap_or(false);
    Ok(settings_root_items(&config, &features, autostart))
}

fn toggle_feature(
    host: &mut dyn ProviderHost,
    feature: FeatureToggle,
) -> Result<ProviderStepResult, String> {
    let features = host.read_features()?;
    let enabled = !features.get(feature);
    host.set_feature(feature, enabled)?;
    if matches!(feature, FeatureToggle::WebSearch) {
        host.refresh_commands();
    }
    Ok(ProviderStepResult::Replace(ProviderStep::settings_root()))
}

pub(crate) fn select_settings_root(
    item: &PaletteItem,
    host: &mut dyn ProviderHost,
) -> Result<ProviderStepResult, String> {
    match item.id.as_str() {
        // Retired style target: stay safely on the Settings root; never reuse
        // the id for another action.
        RETIRED_SETTINGS_STYLE_ID => Ok(ProviderStepResult::Replace(ProviderStep::settings_root())),
        "settings:choose-theme" => Ok(ProviderStepResult::Push(
            ProviderStep::settings_choose_theme(),
        )),
        "settings:transparency" => {
            let config = host.read_config()?;
            Ok(ProviderStepResult::Push(
                ProviderStep::settings_transparency(transparency_to_percent(
                    config.transparency.unwrap_or(0.0),
                )),
            ))
        }
        "settings:scale" => {
            let config = host.read_config()?;
            Ok(ProviderStepResult::Push(ProviderStep::settings_scale(
                scale_to_percent(config.palette_scale.unwrap_or(1.0)),
            )))
        }
        "settings:screenshot-hotkey" => {
            let config = host.read_config()?;
            let current = non_empty_or(
                config.screenshot_hotkey.as_deref(),
                DEFAULT_SCREENSHOT_HOTKEY,
            );
            Ok(ProviderStepResult::Push(
                ProviderStep::settings_screenshot_hotkey(current.to_string()),
            ))
        }
        "settings:toggle-hotkey" => {
            let config = host.read_config()?;
            let current = non_empty_or(config.global_hotkey.as_deref(), DEFAULT_HOTKEY);
            Ok(ProviderStepResult::Push(ProviderStep::settings_hotkey(
                HotkeyKind::Toggle,
                current.to_string(),
            )))
        }
        "settings:game-hotkey" => {
            let config = host.read_config()?;
            let current = non_empty_or(config.global_hotkey_game.as_deref(), DEFAULT_GAME_HOTKEY);
            Ok(ProviderStepResult::Push(ProviderStep::settings_hotkey(
                HotkeyKind::Game,
                current.to_string(),
            )))
        }
        "settings:per-monitor-alt-tab" => {
            let config = host.read_config()?;
            let next = !config.per_monitor_alt_tab.unwrap_or(false);
            let outcome = (|| -> Result<(), String> {
                host.set_per_monitor_alt_tab(next)?;
                let mut next_config = config.clone();
                next_config.per_monitor_alt_tab = Some(next);
                host.write_config(next_config)
            })();
            match outcome {
                Ok(()) => host.toast(
                    if next {
                        "Per-monitor Alt+Tab enabled"
                    } else {
                        "Windows Alt+Tab restored"
                    },
                    ToastTone::Success,
                ),
                Err(error) => host.toast(
                    &format!("Couldn't toggle per-monitor Alt+Tab: {error}"),
                    ToastTone::Error,
                ),
            }
            Ok(ProviderStepResult::Replace(ProviderStep::settings_root()))
        }
        "settings:window-drag" => {
            let config = host.read_config()?;
            let next = !config.window_drag.unwrap_or(false);
            let outcome = (|| -> Result<(), String> {
                host.set_window_drag(next)?;
                let mut next_config = config.clone();
                next_config.window_drag = Some(next);
                host.write_config(next_config)
            })();
            match outcome {
                Ok(()) => host.toast(
                    if next {
                        "Alt-drag windows enabled"
                    } else {
                        "Alt-drag windows disabled"
                    },
                    ToastTone::Success,
                ),
                Err(error) => host.toast(
                    &format!("Couldn't toggle Alt-drag: {error}"),
                    ToastTone::Error,
                ),
            }
            Ok(ProviderStepResult::Replace(ProviderStep::settings_root()))
        }
        "settings:autostart" => {
            let current = host.get_autostart().unwrap_or(false);
            host.set_autostart(!current)?;
            Ok(ProviderStepResult::Replace(ProviderStep::settings_root()))
        }
        "settings:auto-update" => {
            let config = host.read_config()?;
            let next = !config.auto_update.unwrap_or(true);
            let mut next_config = config;
            next_config.auto_update = Some(next);
            match host.write_config(next_config) {
                Ok(()) => host.toast(
                    if next {
                        "Automatic updates enabled"
                    } else {
                        "Automatic updates disabled"
                    },
                    ToastTone::Success,
                ),
                Err(error) => {
                    host.toast(&format!("Couldn't save setting: {error}"), ToastTone::Error);
                }
            }
            Ok(ProviderStepResult::Replace(ProviderStep::settings_root()))
        }
        "settings:toggle-game-mode" => toggle_feature(host, FeatureToggle::GameMode),
        "settings:toggle-claude-usage" => toggle_feature(host, FeatureToggle::ClaudeUsage),
        "settings:toggle-codex-usage" => toggle_feature(host, FeatureToggle::CodexUsage),
        "settings:toggle-antigravity-usage" => {
            toggle_feature(host, FeatureToggle::AntigravityUsage)
        }
        "settings:toggle-system-stats" => toggle_feature(host, FeatureToggle::SystemStats),
        "settings:toggle-web-search" => toggle_feature(host, FeatureToggle::WebSearch),
        "settings:scripts-directory" => {
            let config = host.read_config()?;
            Ok(ProviderStepResult::Push(
                ProviderStep::settings_scripts_directory_form(config.scripts_dir),
            ))
        }
        "settings:open-scripts" => {
            let config = host.read_config()?;
            if !config.scripts_dir.is_empty() {
                host.open_path(&config.scripts_dir)?;
            }
            Ok(ProviderStepResult::Done)
        }
        "settings:search-roots" => Ok(ProviderStepResult::Push(
            ProviderStep::settings_search_roots(),
        )),
        "settings:open-data" => {
            let dir = host.data_dir()?;
            host.open_path(&dir)?;
            Ok(ProviderStepResult::Done)
        }
        _ => Ok(ProviderStepResult::Done),
    }
}

// ── Theme selection ─────────────────────────────────────────────────────────

pub fn choose_theme_items(theme_names: &[String], current: Option<&str>) -> Vec<PaletteItem> {
    let current = current.unwrap_or(DEFAULT_THEME);
    theme_names
        .iter()
        .map(|name| PaletteItem {
            id: format!("theme:{name}").into(),
            label: name.clone(),
            sublabel: (name.to_lowercase() == current.to_lowercase())
                .then(|| "Current".to_string()),
            icon: "moon".to_string(),
            data: commandeer_core::palette::ItemPayload::Text(name.clone()),
            action_label: Some("Apply Theme".to_string()),
            ..PaletteItem::default()
        })
        .collect()
}

pub(crate) fn load_choose_theme(host: &mut dyn ProviderHost) -> Result<Vec<PaletteItem>, String> {
    // Reference `getAllThemes` catches `readThemes` failures and falls back to
    // the built-in themes.
    let names = host
        .read_themes()
        .unwrap_or_else(|_| theme_catalog_names(&[]));
    let config = host.read_config()?;
    Ok(choose_theme_items(&names, config.theme.as_deref()))
}

fn theme_name_from_item(item: &PaletteItem) -> Option<String> {
    crate::util::item_text_data(item)
        .map(str::to_owned)
        .or_else(|| item.id.as_str().strip_prefix("theme:").map(str::to_owned))
}

pub(crate) fn highlight_theme(item: &PaletteItem, host: &mut dyn ProviderHost) {
    let Some(name) = theme_name_from_item(item) else {
        return;
    };
    let _ = host.preview_theme(&name);
    if let Ok(config) = host.read_config() {
        let _ = host.apply_style(config.ui_style.as_deref());
    }
}

pub(crate) fn exit_choose_theme(host: &mut dyn ProviderHost) {
    if let Ok(config) = host.read_config() {
        let _ = host.apply_theme_by_name(config.theme.as_deref());
        let _ = host.apply_style(config.ui_style.as_deref());
    }
}

pub(crate) fn select_choose_theme(
    item: &PaletteItem,
    host: &mut dyn ProviderHost,
) -> Result<ProviderStepResult, String> {
    let Some(name) = theme_name_from_item(item) else {
        return Ok(ProviderStepResult::Stay);
    };
    host.apply_theme(&name)?;
    let mut config = host.read_config()?;
    config.theme = Some(name);
    host.write_config(config.clone())?;
    host.apply_style(config.ui_style.as_deref())?;
    Ok(ProviderStepResult::Replace(
        ProviderStep::settings_choose_theme(),
    ))
}

// ── Sliders and config persistence ──────────────────────────────────────────

/// Reference root/placeholder percentage for transparency: linear
/// `Math.round((config.transparency ?? 0) * 100)`.
pub fn transparency_to_percent(transparency: f64) -> i32 {
    js_round(transparency * 100.0) as i32
}

/// Slider seed percentage: `Math.round(Math.cbrt(transparency) * 100)`.
pub fn transparency_slider_percent(transparency: f64) -> i32 {
    js_round(transparency.cbrt() * 100.0) as i32
}

/// `Math.pow(percent / 100, 3)` as applied to an already-rounded tick.
pub fn percent_to_transparency(percent: i32) -> f64 {
    (f64::from(percent) / 100.0).powi(3)
}

pub fn change_transparency_value(value: f64) -> f64 {
    percent_to_transparency(js_round(value) as i32)
}

pub fn scale_to_percent(scale: f64) -> i32 {
    js_round((scale - 0.5) * 100.0) as i32
}

pub fn percent_to_scale(percent: i32) -> f64 {
    0.5 + f64::from(percent) / 100.0
}

pub fn change_scale_value(value: f64) -> f64 {
    percent_to_scale(js_round(value) as i32)
}

pub(crate) fn load_transparency_slider(host: &mut dyn ProviderHost) -> Result<f64, String> {
    let config = host.read_config()?;
    Ok(f64::from(transparency_slider_percent(
        config.transparency.unwrap_or(0.0),
    )))
}

pub(crate) fn change_transparency_slider(
    value: f64,
    host: &mut dyn ProviderHost,
) -> Result<(), String> {
    let transparency = change_transparency_value(value);
    let mut snapshot = host.read_config()?;
    snapshot.transparency = Some(transparency);
    host.schedule_config_write(snapshot, CONFIG_WRITE_DEBOUNCE_MS)?;
    // Live application failure is logged by the host's latest-value applier in
    // the reference and does not reject the slider tick.
    let _ = host.set_window_transparency(transparency);
    Ok(())
}

pub(crate) fn load_scale_slider(host: &mut dyn ProviderHost) -> Result<f64, String> {
    let config = host.read_config()?;
    Ok(f64::from(scale_to_percent(
        config.palette_scale.unwrap_or(1.0),
    )))
}

pub(crate) fn change_scale_slider(value: f64, host: &mut dyn ProviderHost) -> Result<(), String> {
    let scale = change_scale_value(value);
    let _ = host.set_palette_scale(scale);
    let mut snapshot = host.read_config()?;
    snapshot.palette_scale = Some(scale);
    host.schedule_config_write(snapshot, CONFIG_WRITE_DEBOUNCE_MS)?;
    Ok(())
}

pub(crate) fn flush_slider_writes(host: &mut dyn ProviderHost) {
    let _ = host.flush_config_writes();
}

/// Pure trailing-write state machine for slider persistence. The host must
/// update shared config immediately on `schedule` and serialize actual disk
/// writes, invoking `take_ready(now_ms)`/`flush()` as its timer fires.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DebouncedConfigWriter {
    pending: Option<AppConfig>,
    due_at_ms: Option<u64>,
}

impl DebouncedConfigWriter {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn has_pending(&self) -> bool {
        self.pending.is_some()
    }

    pub fn pending(&self) -> Option<&AppConfig> {
        self.pending.as_ref()
    }

    pub fn due_at_ms(&self) -> Option<u64> {
        self.due_at_ms
    }

    pub fn schedule(&mut self, snapshot: AppConfig, now_ms: u64) {
        self.pending = Some(snapshot);
        self.due_at_ms = Some(now_ms.saturating_add(u64::from(CONFIG_WRITE_DEBOUNCE_MS)));
    }

    pub fn take_ready(&mut self, now_ms: u64) -> Option<AppConfig> {
        if self.due_at_ms.is_some_and(|due| now_ms >= due) {
            self.due_at_ms = None;
            self.pending.take()
        } else {
            None
        }
    }

    pub fn flush(&mut self) -> Option<AppConfig> {
        self.due_at_ms = None;
        self.pending.take()
    }
}

// ── Scripts directory and search roots forms ─────────────────────────────────

pub fn scripts_directory_form_field(config: &AppConfig) -> FormField {
    FormField {
        id: "scripts_dir".to_string(),
        label: "Absolute directory path".to_string(),
        field_type: FormFieldType::Text,
        placeholder: Some("C:\\Users\\you\\commandeer\\scripts".to_string()),
        description: Some(
            "Use a full path rather than ~. Script commands reload immediately after saving."
                .to_string(),
        ),
        default_value: Some(FormValue::Text(config.scripts_dir.clone())),
        options: Vec::new(),
    }
}

pub fn search_roots_form_field(config: &AppConfig) -> FormField {
    FormField {
        id: "search_paths".to_string(),
        label: "Absolute directory paths".to_string(),
        field_type: FormFieldType::Textarea,
        placeholder: Some("C:\\Users\\you\\Desktop\nD:\\Projects".to_string()),
        description: Some(
            "Blank lines and duplicates are ignored. Restart Commandeer after saving so the background index can watch the new roots. Ctrl/Cmd+Enter saves."
                .to_string(),
        ),
        default_value: Some(FormValue::Text(
            config.search_paths.as_deref().unwrap_or(&[]).join("\n"),
        )),
        options: Vec::new(),
    }
}

pub fn form_text_value(values: &FormValues, key: &str) -> String {
    match values.get(key) {
        Some(FormValue::Text(value)) => value.clone(),
        Some(FormValue::Bool(value)) => value.to_string(),
        Some(FormValue::Null) | None => String::new(),
    }
}

pub(crate) fn submit_scripts_directory_form(
    values: &FormValues,
    host: &mut dyn ProviderHost,
) -> Result<ProviderStepResult, String> {
    let raw = form_text_value(values, "scripts_dir");
    let Some(path) = normalize_absolute_path(&raw, PathPlatform::Windows) else {
        host.toast(
            "Enter a full absolute directory path (do not use ~)",
            ToastTone::Error,
        );
        return Ok(ProviderStepResult::Stay);
    };
    let mut config = host.read_config()?;
    config.scripts_dir = path;
    match host.write_config(config) {
        Ok(()) => {
            host.refresh_commands();
            host.toast(
                "Scripts directory saved and commands reloaded",
                ToastTone::Success,
            );
            Ok(ProviderStepResult::Done)
        }
        Err(error) => {
            host.toast(
                &format!("Couldn't save scripts directory: {error}"),
                ToastTone::Error,
            );
            Ok(ProviderStepResult::Stay)
        }
    }
}

/// Pure builder for `searchRootsStep(config).load()`.
pub fn search_roots_items(config: &AppConfig) -> Vec<PaletteItem> {
    let configured = config.search_paths.as_deref().unwrap_or(&[]);
    let mut items = vec![PaletteItem {
        id: "search-roots:edit".into(),
        label: if configured.is_empty() {
            "Set Custom Search Roots…".to_string()
        } else {
            "Edit Search Roots…".to_string()
        },
        sublabel: Some(
            "One absolute directory per line; restart required after saving".to_string(),
        ),
        icon: "settings".to_string(),
        is_folder: true,
        action_label: Some("Edit".to_string()),
        ..PaletteItem::default()
    }];
    if configured.is_empty() {
        items.push(PaletteItem {
            id: "search-roots:defaults".into(),
            label: "Using Platform Defaults".to_string(),
            sublabel: Some("Desktop, Documents, and Downloads".to_string()),
            icon: "search".to_string(),
            action_label: Some("Current".to_string()),
            ..PaletteItem::default()
        });
    } else {
        items.push(PaletteItem {
            id: "search-roots:reset".into(),
            label: "Reset to Platform Defaults".to_string(),
            sublabel: Some("Use Desktop, Documents, and Downloads after restart".to_string()),
            icon: "refresh".to_string(),
            action_label: Some("Reset".to_string()),
            ..PaletteItem::default()
        });
        items.extend(
            configured
                .iter()
                .enumerate()
                .map(|(index, path)| PaletteItem {
                    id: format!("search-roots:open:{index}").into(),
                    label: path.clone(),
                    sublabel: Some("Open in the system file manager".to_string()),
                    icon: "folder".to_string(),
                    data: commandeer_core::palette::ItemPayload::Text(path.clone()),
                    action_label: Some("Open Folder".to_string()),
                    ..PaletteItem::default()
                }),
        );
    }
    items
}

pub(crate) fn load_search_roots(host: &mut dyn ProviderHost) -> Result<Vec<PaletteItem>, String> {
    let config = host.read_config()?;
    Ok(search_roots_items(&config))
}

pub(crate) fn select_search_roots(
    item: &PaletteItem,
    host: &mut dyn ProviderHost,
) -> Result<ProviderStepResult, String> {
    match item.id.as_str() {
        "search-roots:edit" => {
            let config = host.read_config()?;
            let default_paths = config.search_paths.unwrap_or_default().join("\n");
            Ok(ProviderStepResult::Push(
                ProviderStep::settings_search_roots_form(default_paths),
            ))
        }
        "search-roots:reset" => {
            let mut config = host.read_config()?;
            config.search_paths = None;
            match host.write_config(config) {
                Ok(()) => {
                    host.toast(
                        "Search roots reset — restart Commandeer to rebuild the index",
                        ToastTone::Success,
                    );
                    Ok(ProviderStepResult::Replace(
                        ProviderStep::settings_search_roots(),
                    ))
                }
                Err(error) => {
                    host.toast(
                        &format!("Couldn't reset search roots: {error}"),
                        ToastTone::Error,
                    );
                    Ok(ProviderStepResult::Stay)
                }
            }
        }
        id if id.starts_with("search-roots:open:") => {
            let Some(path) = crate::util::item_text_data(item) else {
                return Ok(ProviderStepResult::Stay);
            };
            host.open_path(path)?;
            Ok(ProviderStepResult::Done)
        }
        _ => Ok(ProviderStepResult::Stay),
    }
}

pub(crate) fn submit_search_roots_form(
    values: &FormValues,
    host: &mut dyn ProviderHost,
) -> Result<ProviderStepResult, String> {
    let raw = form_text_value(values, "search_paths");
    let parsed = parse_search_roots(&raw, PathPlatform::Windows);
    if let Some(invalid) = parsed.invalid.first() {
        host.toast(
            &format!("Every root must be an absolute path. Invalid: {invalid}"),
            ToastTone::Error,
        );
        return Ok(ProviderStepResult::Stay);
    }
    if parsed.paths.is_empty() {
        host.toast(
            "Enter at least one root, or use Reset to Platform Defaults",
            ToastTone::Error,
        );
        return Ok(ProviderStepResult::Stay);
    }
    let mut config = host.read_config()?;
    config.search_paths = Some(parsed.paths);
    match host.write_config(config) {
        Ok(()) => {
            host.toast(
                "Search roots saved — restart Commandeer to rebuild the index",
                ToastTone::Success,
            );
            Ok(ProviderStepResult::Done)
        }
        Err(error) => {
            host.toast(
                &format!("Couldn't save search roots: {error}"),
                ToastTone::Error,
            );
            Ok(ProviderStepResult::Stay)
        }
    }
}

// ── Hotkey input steps ───────────────────────────────────────────────────────

pub(crate) fn commit_hotkey_query(
    which: HotkeyKind,
    query: &str,
    host: &mut dyn ProviderHost,
) -> Result<ProviderStepResult, String> {
    let binding = js_trim(query);
    if binding.is_empty() {
        return Ok(ProviderStepResult::Pop);
    }
    let game_mode = host.read_features()?.game_mode;
    let config = host.read_config()?;
    let (label, current_other, is_game) = match which {
        HotkeyKind::Toggle => (
            "Toggle Hotkey",
            non_empty_or(config.global_hotkey_game.as_deref(), DEFAULT_GAME_HOTKEY),
            false,
        ),
        HotkeyKind::Game => (
            "Game Mode Hotkey",
            non_empty_or(config.global_hotkey.as_deref(), DEFAULT_HOTKEY),
            true,
        ),
    };
    let result = if is_game {
        host.set_global_hotkey(current_other, binding, game_mode)
    } else {
        host.set_global_hotkey(binding, current_other, game_mode)
    };
    match result {
        Ok(()) => {
            host.toast(&format!("{label} set to {binding}"), ToastTone::Success);
            Ok(ProviderStepResult::Pop)
        }
        Err(error) => {
            host.toast(&format!("Couldn't set hotkey: {error}"), ToastTone::Error);
            Ok(ProviderStepResult::Stay)
        }
    }
}

pub(crate) fn commit_screenshot_hotkey_query(
    query: &str,
    host: &mut dyn ProviderHost,
) -> Result<ProviderStepResult, String> {
    let binding = js_trim(query);
    if binding.is_empty() {
        return Ok(ProviderStepResult::Pop);
    }
    match host.set_screenshot_hotkey(binding) {
        Ok(()) => {
            host.toast(
                &format!("Screenshot hotkey set to {binding}"),
                ToastTone::Success,
            );
            Ok(ProviderStepResult::Pop)
        }
        Err(error) => {
            host.toast(&format!("Couldn't set hotkey: {error}"), ToastTone::Error);
            Ok(ProviderStepResult::Stay)
        }
    }
}

/// Legacy `ui_style` is retained on disk for rollback; the Windows migration
/// treats missing, Default, Onix and unknown values as Default.
pub fn effective_style_name(_style: Option<&str>) -> &'static str {
    "Default"
}

/// Convert a persisted config's optional style gate to the provider's root
/// visibility model; currently only Default is rendered.
pub fn style_gate_is_supported(style: Option<&str>) -> bool {
    effective_style_name(style) == "Default"
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::{HostRequest, MemoryHost};
    use crate::model::{ActivationOutcome, FeatureToggle, StepBehavior};
    use commandeer_core::palette::ItemPayload;

    fn ids(items: &[PaletteItem]) -> Vec<&str> {
        items.iter().map(|item| item.id.as_str()).collect()
    }

    #[test]
    fn theme_catalog_builds_builtin_order_then_unique_nonempty_user_names() {
        let user = vec![
            "Tokyo Night".to_string(),
            "".to_string(),
            "Zeta".to_string(),
            "zeta".to_string(),
            "Alpha".to_string(),
            "light".to_string(),
        ];
        let names = theme_catalog_names(&user);
        assert_eq!(names.len(), BUILTIN_THEME_NAMES.len() + 3);
        assert_eq!(names[0], "Tokyo Night");
        assert_eq!(names[BUILTIN_THEME_NAMES.len()], "Zeta");
        assert_eq!(names[BUILTIN_THEME_NAMES.len() + 1], "zeta");
        assert_eq!(names[BUILTIN_THEME_NAMES.len() + 2], "Alpha");

        let store_themes = vec![Theme {
            name: "Custom".to_string(),
            variables: Default::default(),
        }];
        assert_eq!(
            theme_catalog_from_store(&store_themes)
                .last()
                .map(String::as_str),
            Some("Custom")
        );
    }

    #[test]
    fn settings_command_and_retired_style_target_are_safe() {
        let command = settings_command();
        assert_eq!(command.id, "builtin:settings");
        assert_eq!(command.label, "Settings");
        assert_eq!(command.description.as_deref(), Some("Configure Commandeer"));
        assert_eq!(command.icon, "settings");
        assert_eq!(command.source, None);
        assert_eq!(command.action_label.as_deref(), Some("Open Settings"));
        assert_eq!(
            command.keywords,
            vec![
                "settings",
                "config",
                "preferences",
                "theme",
                "transparency",
                "scripts",
                "directory",
                "search roots",
            ]
        );
        assert_eq!(command.root_step, Some(RootStepFactory::Settings));
        assert_eq!(
            redirect_retired_target("settings:choose-style"),
            Some("builtin:settings")
        );
        assert_eq!(redirect_retired_target("builtin:settings"), None);
        assert_eq!(effective_style_name(Some("Onix")), "Default");
        assert_eq!(effective_style_name(None), "Default");
    }

    #[test]
    fn root_items_match_windows_order_copy_and_gates() {
        let mut config = AppConfig {
            scripts_dir: "C:\\Scripts".to_string(),
            theme: None,
            transparency: Some(0.125),
            palette_scale: Some(1.25),
            global_hotkey: Some(String::new()),
            global_hotkey_game: None,
            screenshot_hotkey: None,
            window_drag: Some(true),
            per_monitor_alt_tab: Some(true),
            auto_update: Some(false),
            search_paths: Some(vec!["C:\\A".to_string(), "D:\\B".to_string()]),
            ..AppConfig::default()
        };
        config.ui_style = Some("Onix".to_string());
        let features = FeatureFlags {
            game_mode: true,
            claude_usage: true,
            codex_usage: false,
            antigravity_usage: true,
            web_search: false,
            system_stats: true,
        };
        let items = settings_root_items(&config, &features, true);
        assert_eq!(
            ids(&items),
            vec![
                "settings:choose-theme",
                "settings:transparency",
                "settings:scale",
                "settings:autostart",
                "settings:auto-update",
                "settings:toggle-game-mode",
                "settings:toggle-hotkey",
                "settings:game-hotkey",
                "settings:screenshot-hotkey",
                "settings:per-monitor-alt-tab",
                "settings:window-drag",
                "settings:toggle-claude-usage",
                "settings:toggle-codex-usage",
                "settings:toggle-antigravity-usage",
                "settings:toggle-system-stats",
                "settings:toggle-web-search",
                "settings:scripts-directory",
                "settings:open-scripts",
                "settings:search-roots",
                "settings:open-data",
            ]
        );
        assert!(
            !items
                .iter()
                .any(|item| item.id.as_str() == "settings:choose-style")
        );
        assert!(
            !items
                .iter()
                .any(|item| item.id.as_str() == "settings:permissions")
        );

        assert_eq!(items[0].label, "Choose Theme…");
        assert_eq!(items[0].sublabel.as_deref(), Some("Current: Tokyo Night"));
        assert_eq!(items[0].icon, "moon");
        assert!(items[0].is_folder);
        assert_eq!(items[0].action_label.as_deref(), Some("Open"));

        // Root transparency display is linear 12.5% -> 13%, not the cbrt slider seed.
        assert_eq!(
            items[1].sublabel.as_deref(),
            Some("Current: 13% - Use slider to adjust")
        );
        assert_eq!(
            items[2].sublabel.as_deref(),
            Some("Current: 75% - Use slider to adjust")
        );
        assert_eq!(items[3].sublabel.as_deref(), Some("On"));
        assert_eq!(
            items[4].sublabel.as_deref(),
            Some("Off — never updates itself")
        );
        assert_eq!(
            items[5].sublabel.as_deref(),
            Some("On — uses the game hotkey (Ctrl+G)")
        );
        assert_eq!(items[5].icon_color.as_deref(), Some("#39ff14"));
        assert_eq!(
            items[6].sublabel.as_deref(),
            Some("Current: Ctrl+Space — opens the palette")
        );
        assert_eq!(
            items[7].sublabel.as_deref(),
            Some("Current: Alt+Space — used when Game Mode is on")
        );
        assert_eq!(
            items[8].sublabel.as_deref(),
            Some("Current: Insert — starts region capture")
        );
        assert_eq!(
            items[9].sublabel.as_deref(),
            Some(
                "On — local windows + top maximized windows from other displays; Ctrl+Alt+1/2 focuses displays"
            )
        );
        assert_eq!(
            items[10].sublabel.as_deref(),
            Some("On — hold Alt to move, Alt + right-drag to resize any window")
        );
        assert_eq!(items[11].sublabel.as_deref(), Some("On"));
        assert_eq!(items[11].icon_color.as_deref(), Some("#D97757"));
        assert_eq!(items[12].sublabel.as_deref(), Some("Off"));
        assert_eq!(items[12].icon_color.as_deref(), Some("#10A37F"));
        assert_eq!(
            items[13].sublabel.as_deref(),
            Some("On — reads quota from the agy CLI")
        );
        assert_eq!(items[13].icon_color.as_deref(), Some("#4285F4"));
        assert_eq!(items[14].sublabel.as_deref(), Some("On — CPU, RAM, GPU"));
        assert_eq!(items[15].sublabel.as_deref(), Some("Off"));
        assert_eq!(items[16].label, "Scripts Directory…");
        assert_eq!(items[16].sublabel.as_deref(), Some("C:\\Scripts"));
        assert_eq!(items[17].label, "Open Scripts Folder");
        assert_eq!(
            items[18].sublabel.as_deref(),
            Some("2 custom roots — restart after changing")
        );
        assert_eq!(items[19].label, "Open Data Folder");
        assert_eq!(items[19].sublabel.as_deref(), Some("Notes, themes, config"));

        let defaults = settings_root_items(&AppConfig::default(), &FeatureFlags::default(), false);
        assert_eq!(
            defaults[0].sublabel.as_deref(),
            Some("Current: Tokyo Night")
        );
        assert_eq!(
            defaults[1].sublabel.as_deref(),
            Some("Current: 0% - Use slider to adjust")
        );
        assert_eq!(
            defaults[2].sublabel.as_deref(),
            Some("Current: 50% - Use slider to adjust")
        );
        assert_eq!(defaults[3].sublabel.as_deref(), Some("Off"));
        assert_eq!(
            defaults[4].sublabel.as_deref(),
            Some("On — installs new releases in the background")
        );
        assert_eq!(defaults[16].sublabel.as_deref(), Some("Not configured"));
        assert_eq!(
            defaults[18].sublabel.as_deref(),
            Some("Platform defaults — Desktop, Documents, Downloads")
        );
    }

    #[test]
    fn settings_root_load_and_feature_toggles_use_injected_host() {
        let mut host = MemoryHost::new();
        host.config.auto_update = Some(false);
        host.autostart = true;
        host.features.web_search = false;
        let step = ProviderStep::settings_root();
        assert_eq!(step.id, SETTINGS_ROOT_STEP_ID);
        assert_eq!(step.label, "Settings");
        assert_eq!(step.placeholder, "Select a setting...");
        assert!(step.capabilities().has_load);

        let items = step.load(&mut host).unwrap();
        assert_eq!(items[3].sublabel.as_deref(), Some("On"));
        assert_eq!(items[15].sublabel.as_deref(), Some("Off"));

        // Feature toggle flips host state and web search also refreshes roots.
        let web_search_item = items
            .iter()
            .find(|item| item.id.as_str() == "settings:toggle-web-search")
            .unwrap();
        let before = host.requests.len();
        let result = step.on_select(web_search_item, &mut host).unwrap();
        assert!(result.is_replace());
        assert!(host.features.web_search);
        assert_eq!(
            &host.requests[before..],
            &[
                HostRequest::ReadFeatures,
                HostRequest::SetFeature {
                    feature: FeatureToggle::WebSearch,
                    enabled: true,
                },
                HostRequest::RefreshCommands,
            ]
        );

        // Autostart toggles after reading current state.
        let autostart_item = items
            .iter()
            .find(|item| item.id.as_str() == "settings:autostart")
            .unwrap();
        let before = host.requests.len();
        let result = step.on_select(autostart_item, &mut host).unwrap();
        assert!(result.is_replace());
        assert!(!host.autostart);
        assert_eq!(
            &host.requests[before..],
            &[HostRequest::GetAutostart, HostRequest::SetAutostart(false)]
        );

        // Game mode toggle goes through FeatureFlags, not config.
        let game_item = items
            .iter()
            .find(|item| item.id.as_str() == "settings:toggle-game-mode")
            .unwrap();
        let result = step.on_select(game_item, &mut host).unwrap();
        assert!(result.is_replace());
        assert!(host.features.game_mode);

        // Loading root again reflects toggles.
        let items = step.load(&mut host).unwrap();
        assert_eq!(
            items
                .iter()
                .find(|item| item.id.as_str() == "settings:toggle-game-mode")
                .unwrap()
                .sublabel
                .as_deref(),
            Some("On — uses the game hotkey (Ctrl+G)")
        );
        assert_eq!(
            items
                .iter()
                .find(|item| item.id.as_str() == "settings:toggle-web-search")
                .unwrap()
                .sublabel
                .as_deref(),
            Some("On")
        );
    }

    #[test]
    fn root_actions_emit_config_os_and_navigation_requests() {
        let mut host = MemoryHost::new();
        host.config.window_drag = None;
        host.config.per_monitor_alt_tab = Some(false);
        host.config.auto_update = None;
        host.config.global_hotkey = Some("Ctrl+Alt+K".to_string());
        let step = ProviderStep::settings_root();
        let items = step.load(&mut host).unwrap();

        // Window drag: OS hook first, then persist; success toast + replace.
        let window_drag = items
            .iter()
            .find(|item| item.id.as_str() == "settings:window-drag")
            .unwrap();
        let before = host.requests.len();
        assert!(step.on_select(window_drag, &mut host).unwrap().is_replace());
        assert_eq!(host.config.window_drag, Some(true));
        assert_eq!(
            host.requests[before..],
            [
                HostRequest::ReadConfig,
                HostRequest::SetWindowDrag(true),
                HostRequest::WriteConfig(host.config.clone()),
                HostRequest::Toast {
                    message: "Alt-drag windows enabled".to_string(),
                    tone: ToastTone::Success,
                },
            ]
        );

        // If OS hook fails, config is untouched and the error toast is shown.
        host.fail(&HostRequest::SetWindowDrag(false), "hook denied");
        let before = host.requests.len();
        assert!(step.on_select(window_drag, &mut host).unwrap().is_replace());
        assert_eq!(host.config.window_drag, Some(true));
        assert!(matches!(
            host.requests.last(),
            Some(HostRequest::Toast { message, tone: ToastTone::Error })
                if message == "Couldn't toggle Alt-drag: hook denied"
        ));
        assert_eq!(
            &host.requests[before..before + 3],
            &[
                HostRequest::ReadConfig,
                HostRequest::SetWindowDrag(false),
                HostRequest::Toast {
                    message: "Couldn't toggle Alt-drag: hook denied".to_string(),
                    tone: ToastTone::Error,
                },
            ]
        );

        // Per-monitor Alt+Tab persists both fields.
        let alt_tab = items
            .iter()
            .find(|item| item.id.as_str() == "settings:per-monitor-alt-tab")
            .unwrap();
        let before = host.requests.len();
        assert!(step.on_select(alt_tab, &mut host).unwrap().is_replace());
        assert_eq!(host.config.per_monitor_alt_tab, Some(true));
        assert_eq!(
            &host.requests[before..],
            &[
                HostRequest::ReadConfig,
                HostRequest::SetPerMonitorAltTab(true),
                HostRequest::WriteConfig(host.config.clone()),
                HostRequest::Toast {
                    message: "Per-monitor Alt+Tab enabled".to_string(),
                    tone: ToastTone::Success,
                },
            ]
        );

        // Auto-update toggles from default true -> false and saves config.
        let auto_update = items
            .iter()
            .find(|item| item.id.as_str() == "settings:auto-update")
            .unwrap();
        let before = host.requests.len();
        assert!(step.on_select(auto_update, &mut host).unwrap().is_replace());
        assert_eq!(host.config.auto_update, Some(false));
        assert_eq!(
            &host.requests[before..],
            &[
                HostRequest::ReadConfig,
                HostRequest::WriteConfig(host.config.clone()),
                HostRequest::Toast {
                    message: "Automatic updates disabled".to_string(),
                    tone: ToastTone::Success,
                },
            ]
        );

        // Open scripts opens the configured folder.
        let open_scripts = items
            .iter()
            .find(|item| item.id.as_str() == "settings:open-scripts")
            .unwrap();
        let before = host.requests.len();
        assert_eq!(
            step.on_select(open_scripts, &mut host).unwrap(),
            ProviderStepResult::Done
        );
        assert_eq!(
            &host.requests[before..],
            &[
                HostRequest::ReadConfig,
                HostRequest::OpenPath {
                    path: "C:/synthetic/scripts".to_string()
                },
            ]
        );

        // Open data resolves data dir first, then opens it.
        let open_data = items
            .iter()
            .find(|item| item.id.as_str() == "settings:open-data")
            .unwrap();
        let before = host.requests.len();
        assert_eq!(
            step.on_select(open_data, &mut host).unwrap(),
            ProviderStepResult::Done
        );
        assert_eq!(
            &host.requests[before..],
            &[
                HostRequest::DataDir,
                HostRequest::OpenPath {
                    path: "C:/synthetic/dev.commandeer".to_string()
                },
            ]
        );

        // Push steps carry config-dependent placeholders/current values.
        let transparency = items
            .iter()
            .find(|item| item.id.as_str() == "settings:transparency")
            .unwrap();
        let ProviderStepResult::Push(transparency_step) =
            step.on_select(transparency, &mut host).unwrap()
        else {
            panic!("expected transparency slider");
        };
        assert_eq!(
            transparency_step.placeholder,
            "Adjust window transparency (Current: 0%)"
        );
        let hotkey = items
            .iter()
            .find(|item| item.id.as_str() == "settings:toggle-hotkey")
            .unwrap();
        let ProviderStepResult::Push(hotkey_step) = step.on_select(hotkey, &mut host).unwrap()
        else {
            panic!("expected hotkey input");
        };
        assert_eq!(
            hotkey_step.placeholder,
            "Type a hotkey (e.g. Ctrl+Space, Alt+Shift+P). Current: Ctrl+Alt+K"
        );
        assert_eq!(
            hotkey_step.behavior,
            StepBehavior::SettingsHotkey {
                which: HotkeyKind::Toggle,
                current: "Ctrl+Alt+K".to_string()
            }
        );

        // Legacy style item if presented stays safely on Settings root.
        let retired = PaletteItem {
            id: "settings:choose-style".into(),
            label: "Choose Style…".to_string(),
            icon: "layout".to_string(),
            ..PaletteItem::default()
        };
        let result = step.on_select(&retired, &mut host).unwrap();
        assert!(
            matches!(result, ProviderStepResult::Replace(step) if step.id == SETTINGS_ROOT_STEP_ID)
        );
    }

    #[test]
    fn path_validation_matches_config_paths_rules() {
        assert_eq!(
            normalize_absolute_path("  \"C:\\New Scripts\"  ", PathPlatform::Windows).as_deref(),
            Some("C:\\New Scripts")
        );
        assert_eq!(
            normalize_absolute_path("'C:/Slashes/Keep'", PathPlatform::Windows).as_deref(),
            Some("C:/Slashes/Keep")
        );
        assert_eq!(
            normalize_absolute_path("\\\\server\\share\\dir", PathPlatform::Windows).as_deref(),
            Some("\\\\server\\share\\dir")
        );
        assert_eq!(
            normalize_absolute_path("//server/share", PathPlatform::Windows).as_deref(),
            Some("//server/share")
        );
        assert_eq!(
            normalize_absolute_path("relative\\folder", PathPlatform::Windows),
            None
        );
        assert_eq!(normalize_absolute_path("C:", PathPlatform::Windows), None);
        assert_eq!(
            normalize_absolute_path("\\\\server\\", PathPlatform::Windows),
            None
        );
        assert_eq!(
            normalize_absolute_path("~/scripts", PathPlatform::Windows),
            None
        );
        assert_eq!(
            normalize_absolute_path("C:\\bad\0path", PathPlatform::Windows),
            None
        );
        assert_eq!(normalize_absolute_path("", PathPlatform::Windows), None);
        assert_eq!(
            normalize_absolute_path("/tmp/scripts", PathPlatform::Unix).as_deref(),
            Some("/tmp/scripts")
        );
        assert_eq!(
            normalize_absolute_path("tmp/scripts", PathPlatform::Unix),
            None
        );

        let parsed = parse_search_roots(
            "C:\\Projects\n\n  C:\\Projects  \nD:\\Work\r\nrelative\\nope\n",
            PathPlatform::Windows,
        );
        assert_eq!(parsed.paths, vec!["C:\\Projects", "D:\\Work"]);
        assert_eq!(parsed.invalid, vec!["relative\\nope"]);

        // ECMAScript trim: FEFF is whitespace, U+0085 is not.
        let parsed = parse_search_roots(
            "\u{feff}C:\\Projects\u{00a0}\n\u{feff}\n\u{0085}",
            PathPlatform::Windows,
        );
        assert_eq!(parsed.paths, vec!["C:\\Projects"]);
        assert_eq!(parsed.invalid, vec!["\u{0085}"]);
        assert_eq!(
            normalize_absolute_path("\u{feff}\"C:\\Quoted\"\u{3000}", PathPlatform::Windows)
                .as_deref(),
            Some("C:\\Quoted")
        );
    }

    #[test]
    fn scripts_directory_form_validates_saves_refreshes_and_handles_failure() {
        let mut host = MemoryHost::new();
        let step = ProviderStep::settings_scripts_directory_form(host.config.scripts_dir.clone());
        assert_eq!(step.id, "settings:scripts-directory");
        assert_eq!(step.label, "Scripts Directory");
        assert_eq!(
            step.placeholder,
            "Set the directory Commandeer scans for scripts"
        );
        let commandeer_core::palette::StepKind::Form {
            fields,
            submit_label,
            can_submit,
        } = &step.kind
        else {
            panic!("expected form step");
        };
        assert_eq!(fields.len(), 1);
        assert_eq!(fields[0].id, "scripts_dir");
        assert_eq!(fields[0].label, "Absolute directory path");
        assert_eq!(
            fields[0].placeholder.as_deref(),
            Some("C:\\Users\\you\\commandeer\\scripts")
        );
        assert_eq!(
            fields[0].default_value,
            Some(FormValue::Text("C:/synthetic/scripts".to_string()))
        );
        assert_eq!(submit_label.as_deref(), Some("Save Directory"));
        assert!(*can_submit);
        assert_eq!(
            step.on_select(&PaletteItem::default(), &mut host).unwrap(),
            ProviderStepResult::Stay
        );

        let mut values = FormValues::new();
        values.insert(
            "scripts_dir".to_string(),
            FormValue::Text("  relative  ".to_string()),
        );
        assert_eq!(
            step.on_submit(&values, &mut host).unwrap(),
            ProviderStepResult::Stay
        );
        assert!(matches!(
            host.requests.last(),
            Some(HostRequest::Toast { message, tone: ToastTone::Error })
                if message == "Enter a full absolute directory path (do not use ~)"
        ));

        host.requests.clear();
        values.insert(
            "scripts_dir".to_string(),
            FormValue::Text("  \"C:\\New Scripts\"  ".to_string()),
        );
        assert_eq!(
            step.on_submit(&values, &mut host).unwrap(),
            ProviderStepResult::Done
        );
        assert_eq!(host.config.scripts_dir, "C:\\New Scripts");
        assert_eq!(
            host.requests,
            vec![
                HostRequest::ReadConfig,
                HostRequest::WriteConfig(host.config.clone()),
                HostRequest::RefreshCommands,
                HostRequest::Toast {
                    message: "Scripts directory saved and commands reloaded".to_string(),
                    tone: ToastTone::Success,
                },
            ]
        );

        let mut failing = MemoryHost::new();
        failing.fail(&HostRequest::WriteConfig(AppConfig::default()), "read only");
        let step = ProviderStep::settings_scripts_directory_form(String::new());
        let mut values = FormValues::new();
        values.insert(
            "scripts_dir".to_string(),
            FormValue::Text("C:\\Other".to_string()),
        );
        assert_eq!(
            step.on_submit(&values, &mut failing).unwrap(),
            ProviderStepResult::Stay
        );
        assert_eq!(failing.config.scripts_dir, "C:/synthetic/scripts");
        assert!(matches!(
            failing.requests.last(),
            Some(HostRequest::Toast { message, tone: ToastTone::Error })
                if message == "Couldn't save scripts directory: read only"
        ));
    }

    #[test]
    fn search_roots_step_lists_edits_resets_and_opens_roots() {
        let mut host = MemoryHost::new();
        host.config.search_paths = None;
        let step = ProviderStep::settings_search_roots();
        assert_eq!(step.id, "settings:search-roots");
        assert_eq!(step.label, "File Search Roots");
        assert_eq!(
            step.placeholder,
            "Edit, reset, or open a configured root..."
        );
        let items = step.load(&mut host).unwrap();
        assert_eq!(
            ids(&items),
            vec!["search-roots:edit", "search-roots:defaults"]
        );
        assert_eq!(items[0].label, "Set Custom Search Roots…");
        assert_eq!(
            items[0].sublabel.as_deref(),
            Some("One absolute directory per line; restart required after saving")
        );
        assert_eq!(items[1].label, "Using Platform Defaults");
        assert_eq!(
            items[1].sublabel.as_deref(),
            Some("Desktop, Documents, and Downloads")
        );

        // Edit pushes form with defaults.
        let ProviderStepResult::Push(form) = step.on_select(&items[0], &mut host).unwrap() else {
            panic!("expected search roots form");
        };
        assert_eq!(form.id, "settings:search-roots:edit");
        assert_eq!(form.label, "Edit File Search Roots");
        assert_eq!(form.placeholder, "Enter one absolute directory per line");
        let commandeer_core::palette::StepKind::Form {
            fields,
            submit_label,
            ..
        } = &form.kind
        else {
            panic!("expected form kind");
        };
        assert_eq!(fields.len(), 1);
        assert_eq!(fields[0].id, "search_paths");
        assert_eq!(fields[0].label, "Absolute directory paths");
        assert_eq!(
            fields[0].placeholder.as_deref(),
            Some("C:\\Users\\you\\Desktop\nD:\\Projects")
        );
        assert_eq!(submit_label.as_deref(), Some("Save Search Roots"));

        host.config.search_paths = Some(vec!["C:\\Projects".to_string(), "D:\\Work".to_string()]);
        let items = step.load(&mut host).unwrap();
        assert_eq!(
            ids(&items),
            vec![
                "search-roots:edit",
                "search-roots:reset",
                "search-roots:open:0",
                "search-roots:open:1",
            ]
        );
        assert_eq!(items[0].label, "Edit Search Roots…");
        assert_eq!(items[1].label, "Reset to Platform Defaults");
        assert_eq!(items[2].label, "C:\\Projects");
        assert_eq!(
            items[2].sublabel.as_deref(),
            Some("Open in the system file manager")
        );
        assert_eq!(items[2].action_label.as_deref(), Some("Open Folder"));
        assert_eq!(items[2].data, ItemPayload::Text("C:\\Projects".to_string()));

        // Open sends OpenPath and finishes.
        let before = host.requests.len();
        assert_eq!(
            step.on_select(&items[3], &mut host).unwrap(),
            ProviderStepResult::Done
        );
        assert_eq!(
            &host.requests[before..],
            &[HostRequest::OpenPath {
                path: "D:\\Work".to_string()
            }]
        );

        // Reset clears search_paths, writes config, toasts and replaces itself.
        let before = host.requests.len();
        let result = step.on_select(&items[1], &mut host).unwrap();
        assert!(result.is_replace());
        assert_eq!(host.config.search_paths, None);
        assert_eq!(
            &host.requests[before..],
            &[
                HostRequest::ReadConfig,
                HostRequest::WriteConfig(host.config.clone()),
                HostRequest::Toast {
                    message: "Search roots reset — restart Commandeer to rebuild the index"
                        .to_string(),
                    tone: ToastTone::Success,
                },
            ]
        );
    }

    #[test]
    fn search_roots_form_validates_dedupes_saves_and_handles_failure() {
        let mut host = MemoryHost::new();
        let step = ProviderStep::settings_search_roots_form(String::new());
        let mut values = FormValues::new();
        values.insert(
            "search_paths".to_string(),
            FormValue::Text("relative\\folder".to_string()),
        );
        assert_eq!(
            step.on_submit(&values, &mut host).unwrap(),
            ProviderStepResult::Stay
        );
        assert!(matches!(
            host.requests.last(),
            Some(HostRequest::Toast { message, tone: ToastTone::Error })
                if message == "Every root must be an absolute path. Invalid: relative\\folder"
        ));

        values.insert(
            "search_paths".to_string(),
            FormValue::Text("\n  \n".to_string()),
        );
        assert_eq!(
            step.on_submit(&values, &mut host).unwrap(),
            ProviderStepResult::Stay
        );
        assert!(matches!(
            host.requests.last(),
            Some(HostRequest::Toast { message, tone: ToastTone::Error })
                if message == "Enter at least one root, or use Reset to Platform Defaults"
        ));

        host.requests.clear();
        values.insert(
            "search_paths".to_string(),
            FormValue::Text("C:\\Projects\nC:\\Projects\nD:\\Work".to_string()),
        );
        assert_eq!(
            step.on_submit(&values, &mut host).unwrap(),
            ProviderStepResult::Done
        );
        assert_eq!(
            host.config.search_paths,
            Some(vec!["C:\\Projects".to_string(), "D:\\Work".to_string()])
        );
        assert_eq!(
            host.requests,
            vec![
                HostRequest::ReadConfig,
                HostRequest::WriteConfig(host.config.clone()),
                HostRequest::Toast {
                    message: "Search roots saved — restart Commandeer to rebuild the index"
                        .to_string(),
                    tone: ToastTone::Success,
                },
            ]
        );

        let mut failing = MemoryHost::new();
        failing.fail(&HostRequest::WriteConfig(AppConfig::default()), "disk full");
        let step = ProviderStep::settings_search_roots_form(String::new());
        let mut values = FormValues::new();
        values.insert(
            "search_paths".to_string(),
            FormValue::Text("C:\\One".to_string()),
        );
        assert_eq!(
            step.on_submit(&values, &mut failing).unwrap(),
            ProviderStepResult::Stay
        );
        assert_eq!(failing.config.search_paths, None);
        assert!(matches!(
            failing.requests.last(),
            Some(HostRequest::Toast { message, tone: ToastTone::Error })
                if message == "Couldn't save search roots: disk full"
        ));
    }

    #[test]
    fn theme_step_loads_marks_current_previews_restores_and_commits() {
        let mut host = MemoryHost::new();
        host.config.theme = Some("nord".to_string());
        let step = ProviderStep::settings_choose_theme();
        assert_eq!(step.id, "settings:choose-theme");
        assert_eq!(step.label, "Choose Theme");
        assert_eq!(step.placeholder, "Select a theme...");
        let capabilities = step.capabilities();
        assert!(capabilities.has_load);
        assert!(capabilities.has_on_highlight);
        assert!(capabilities.has_on_exit);

        let items = step.load(&mut host).unwrap();
        assert_eq!(items[0].id.as_str(), "theme:Tokyo Night");
        assert_eq!(items[0].label, "Tokyo Night");
        assert_eq!(items[0].sublabel, None);
        assert_eq!(items[0].icon, "moon");
        assert_eq!(items[0].action_label.as_deref(), Some("Apply Theme"));
        let nord = items
            .iter()
            .find(|item| item.id.as_str() == "theme:Nord")
            .unwrap();
        assert_eq!(nord.sublabel.as_deref(), Some("Current"));

        host.requests.clear();
        step.on_highlight(nord, &mut host);
        assert_eq!(
            host.requests,
            vec![
                HostRequest::PreviewTheme {
                    name: "Nord".to_string()
                },
                HostRequest::ReadConfig,
                HostRequest::ApplyStyle { style: None },
            ]
        );

        host.requests.clear();
        step.on_exit(&mut host);
        assert_eq!(
            host.requests,
            vec![
                HostRequest::ReadConfig,
                HostRequest::ApplyThemeByName {
                    name: Some("nord".to_string())
                },
                HostRequest::ApplyStyle { style: None },
            ]
        );

        host.requests.clear();
        let result = step.on_select(nord, &mut host).unwrap();
        assert!(result.is_replace());
        assert_eq!(host.config.theme.as_deref(), Some("Nord"));
        assert_eq!(
            host.requests,
            vec![
                HostRequest::ApplyTheme {
                    name: "Nord".to_string()
                },
                HostRequest::ReadConfig,
                HostRequest::WriteConfig(host.config.clone()),
                HostRequest::ApplyStyle { style: None },
            ]
        );
    }

    #[test]
    fn transparency_and_scale_sliders_match_reference_conversions_and_requests() {
        assert_eq!(transparency_to_percent(0.5), 50);
        assert_eq!(transparency_slider_percent(0.125), 50);
        assert_eq!(transparency_slider_percent(0.0), 0);
        assert_eq!(percent_to_transparency(50), 0.125);
        assert_eq!(change_transparency_value(50.0), 0.125);
        assert_eq!(change_transparency_value(49.6), percent_to_transparency(50));
        assert_eq!(scale_to_percent(1.0), 50);
        assert_eq!(scale_to_percent(1.25), 75);
        assert_eq!(percent_to_scale(50), 1.0);
        assert_eq!(change_scale_value(75.0), 1.25);

        let mut host = MemoryHost::new();
        host.config.transparency = Some(0.125);
        host.config.palette_scale = Some(1.0);
        let transparency = ProviderStep::settings_transparency(transparency_to_percent(0.125));
        assert_eq!(transparency.id, "settings:transparency");
        assert_eq!(
            transparency.placeholder,
            "Adjust window transparency (Current: 13%)"
        );
        assert!(transparency.capabilities().has_load_slider_value);
        assert!(transparency.capabilities().has_on_slider_change);
        assert!(transparency.capabilities().has_on_exit);
        assert_eq!(transparency.load_slider_value(&mut host).unwrap(), 50.0);
        host.requests.clear();
        transparency.on_slider_change(50.0, &mut host).unwrap();
        assert_eq!(host.config.transparency, Some(0.125));
        assert_eq!(
            host.requests,
            vec![
                HostRequest::ReadConfig,
                HostRequest::ScheduleConfigWrite {
                    snapshot: host.config.clone(),
                    delay_ms: CONFIG_WRITE_DEBOUNCE_MS,
                },
                HostRequest::SetWindowTransparency {
                    transparency: 0.125
                },
            ]
        );
        assert_eq!(
            transparency
                .on_select(&PaletteItem::default(), &mut host)
                .unwrap(),
            ProviderStepResult::Pop
        );
        host.requests.clear();
        transparency.on_exit(&mut host);
        assert_eq!(host.requests, vec![HostRequest::FlushConfigWrites]);

        let scale = ProviderStep::settings_scale(scale_to_percent(1.0));
        assert_eq!(scale.id, "settings:scale");
        assert_eq!(scale.placeholder, "Adjust palette scale (Current: 50%)");
        assert_eq!(scale.load_slider_value(&mut host).unwrap(), 50.0);
        host.requests.clear();
        scale.on_slider_change(75.0, &mut host).unwrap();
        assert_eq!(host.config.palette_scale, Some(1.25));
        assert_eq!(
            host.requests,
            vec![
                HostRequest::SetPaletteScale { scale: 1.25 },
                HostRequest::ReadConfig,
                HostRequest::ScheduleConfigWrite {
                    snapshot: host.config.clone(),
                    delay_ms: CONFIG_WRITE_DEBOUNCE_MS,
                },
            ]
        );
        scale.on_slider_change(25.0, &mut host).unwrap();
        assert_eq!(host.config.palette_scale, Some(0.75));
    }

    #[test]
    fn debounced_writer_keeps_only_trailing_snapshot_and_flushes() {
        let mut writer = DebouncedConfigWriter::new();
        assert!(!writer.has_pending());
        let a = AppConfig {
            scripts_dir: "A".to_string(),
            ..AppConfig::default()
        };
        let b = AppConfig {
            scripts_dir: "B".to_string(),
            ..AppConfig::default()
        };
        writer.schedule(a.clone(), 1_000);
        assert_eq!(writer.due_at_ms(), Some(1_300));
        writer.schedule(b.clone(), 1_100);
        assert_eq!(writer.due_at_ms(), Some(1_400));
        assert_eq!(writer.take_ready(1_399), None);
        assert_eq!(writer.pending(), Some(&b));
        // Flush returns the newest trailing snapshot regardless of timer.
        assert_eq!(writer.flush(), Some(b.clone()));
        assert!(!writer.has_pending());
        assert_eq!(writer.flush(), None);

        writer.schedule(a.clone(), 100);
        assert_eq!(writer.take_ready(400), Some(a));
        assert_eq!(writer.take_ready(500), None);
    }

    #[test]
    fn hotkey_and_screenshot_hotkey_steps_validate_success_and_failure() {
        let mut host = MemoryHost::new();
        host.config.global_hotkey = Some("Ctrl+Alt+K".to_string());
        host.config.global_hotkey_game = Some("Alt+Shift+P".to_string());
        host.features.game_mode = true;

        let toggle = ProviderStep::settings_hotkey(
            HotkeyKind::Toggle,
            host.config.global_hotkey.clone().unwrap(),
        );
        assert_eq!(toggle.id, "settings:toggle-hotkey");
        assert_eq!(toggle.label, "Toggle Hotkey");
        assert!(toggle.capabilities().has_commit_query);
        assert_eq!(toggle.load(&mut host).unwrap(), vec![]);
        assert_eq!(
            toggle.on_commit_query("   ", &mut host).unwrap(),
            ProviderStepResult::Pop
        );

        host.requests.clear();
        assert_eq!(
            toggle
                .on_commit_query("  Ctrl+Shift+Space  ", &mut host)
                .unwrap(),
            ProviderStepResult::Pop
        );
        assert_eq!(
            host.config.global_hotkey.as_deref(),
            Some("Ctrl+Shift+Space")
        );
        assert_eq!(
            host.requests,
            vec![
                HostRequest::ReadFeatures,
                HostRequest::ReadConfig,
                HostRequest::SetGlobalHotkey {
                    hotkey: "Ctrl+Shift+Space".to_string(),
                    game_hotkey: "Alt+Shift+P".to_string(),
                    game_mode: true,
                },
                HostRequest::Toast {
                    message: "Toggle Hotkey set to Ctrl+Shift+Space".to_string(),
                    tone: ToastTone::Success,
                },
            ]
        );

        let game = ProviderStep::settings_hotkey(HotkeyKind::Game, "Alt+Shift+P".to_string());
        assert_eq!(game.id, "settings:game-hotkey");
        assert_eq!(game.label, "Game Mode Hotkey");
        assert_eq!(
            game.placeholder,
            "Type a hotkey (e.g. Ctrl+Space, Alt+Shift+P). Current: Alt+Shift+P"
        );

        host.requests.clear();
        assert_eq!(
            game.on_commit_query("Alt+Space", &mut host).unwrap(),
            ProviderStepResult::Pop
        );
        assert_eq!(host.config.global_hotkey_game.as_deref(), Some("Alt+Space"));
        assert_eq!(
            host.requests,
            vec![
                HostRequest::ReadFeatures,
                HostRequest::ReadConfig,
                HostRequest::SetGlobalHotkey {
                    hotkey: "Ctrl+Shift+Space".to_string(),
                    game_hotkey: "Alt+Space".to_string(),
                    game_mode: true,
                },
                HostRequest::Toast {
                    message: "Game Mode Hotkey set to Alt+Space".to_string(),
                    tone: ToastTone::Success,
                },
            ]
        );

        host.fail(
            &HostRequest::SetGlobalHotkey {
                hotkey: String::new(),
                game_hotkey: String::new(),
                game_mode: false,
            },
            "collision",
        );
        assert_eq!(
            toggle.on_commit_query("Ctrl+Space", &mut host).unwrap(),
            ProviderStepResult::Stay
        );
        assert!(matches!(
            host.requests.last(),
            Some(HostRequest::Toast { message, tone: ToastTone::Error })
                if message == "Couldn't set hotkey: collision"
        ));
        assert_eq!(
            host.config.global_hotkey.as_deref(),
            Some("Ctrl+Shift+Space")
        );

        let screenshot = ProviderStep::settings_screenshot_hotkey("Insert".to_string());
        assert_eq!(screenshot.id, "settings:screenshot-hotkey");
        assert_eq!(screenshot.label, "Screenshot Hotkey");
        assert_eq!(
            screenshot.placeholder,
            "Type a hotkey (e.g. Insert, Ctrl+Shift+S). Current: Insert"
        );
        host.config.screenshot_hotkey = Some("Insert".to_string());
        host.requests.clear();
        assert_eq!(
            screenshot
                .on_commit_query(" Ctrl+Shift+S ", &mut host)
                .unwrap(),
            ProviderStepResult::Pop
        );
        assert_eq!(
            host.config.screenshot_hotkey.as_deref(),
            Some("Ctrl+Shift+S")
        );
        assert_eq!(
            host.requests,
            vec![
                HostRequest::SetScreenshotHotkey {
                    hotkey: "Ctrl+Shift+S".to_string()
                },
                HostRequest::Toast {
                    message: "Screenshot hotkey set to Ctrl+Shift+S".to_string(),
                    tone: ToastTone::Success,
                },
            ]
        );
        host.fail(
            &HostRequest::SetScreenshotHotkey {
                hotkey: String::new(),
            },
            "bad key",
        );
        assert_eq!(
            screenshot.on_commit_query("bogus", &mut host).unwrap(),
            ProviderStepResult::Stay
        );
        assert!(matches!(
            host.requests.last(),
            Some(HostRequest::Toast { message, tone: ToastTone::Error })
                if message == "Couldn't set hotkey: bad key"
        ));
    }

    #[test]
    fn settings_command_activation_pushes_root_and_deep_link_uses_root_step() {
        let command = settings_command();
        let mut host = MemoryHost::new();
        let ActivationOutcome::Push(step) = command.activate(&mut host).unwrap() else {
            panic!("expected settings root step");
        };
        assert_eq!(step.id, "settings:root");
        assert!(host.requests.is_empty());
        let deep = command.deep_link_step().unwrap();
        assert_eq!(deep.id, "settings:root");
    }
}

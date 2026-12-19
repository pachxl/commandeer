//! Color tokens for the Default palette, retaining the reference theme names.

use std::collections::HashSet;

use commandeer_services::Theme;
use gpui::{Rgba, rgb, rgba};

/// Reference `--font` stack (Default UI style).
#[allow(dead_code)]
pub const FONT_UI_STACK: &str = "'Segoe UI Variable', 'Segoe UI', system-ui, sans-serif";
/// Reference `--font-ui` / `--font-mono` stack (Default UI style).
#[allow(dead_code)]
pub const FONT_MONO_STACK: &str = "'JetBrains Mono', 'Fira Code', Consolas, monospace";
/// First family from `--font` that GPUI resolves on the supported host.
pub const FONT_FAMILY: &str = "Segoe UI";
/// First installed family from `--font-ui` / `--font-mono`.
pub const FONT_FAMILY_MONO: &str = "Consolas";

/// Every colour token the Default reference components consume. The first six
/// fields are the original migration tokens; the remaining fields mirror the
/// Default style CSS variables (and the few hard-coded semantic colours).
#[derive(Clone, Copy, Debug)]
pub struct PaletteTheme {
    pub background: Rgba,
    pub foreground: Rgba,
    pub muted: Rgba,
    pub accent: Rgba,
    pub divider: Rgba,
    pub border: Rgba,

    // Theme variables.
    pub background_tab: Rgba,
    pub background_hover: Rgba,
    pub background_select: Rgba,
    pub background_select_hover: Rgba,
    pub background_elevated: Rgba,

    // Default structural style tokens.
    pub row_selected_bg: Rgba,
    pub row_selected_fg: Rgba,
    pub row_selected_sublabel_fg: Rgba,
    #[allow(dead_code)]
    pub row_hover_bg: Rgba,
    pub row_active_indicator_bg: Rgba,
    pub accessory_bg: Rgba,
    pub accessory_border: Rgba,
    pub footer_bg: Rgba,
    pub footer_hover_bg: Rgba,
    pub footer_primary_fg: Rgba,
    pub kbd_bg: Rgba,
    pub kbd_border: Rgba,
    pub kbd_fg: Rgba,
    pub action_row_selected_bg: Rgba,
    pub action_row_selected_fg: Rgba,
    pub action_kbd_bg: Rgba,
    pub action_kbd_selected_bg: Rgba,
    pub grid_cell_bg: Rgba,
    pub grid_cell_selected_bg: Rgba,
    pub grid_cell_border: Rgba,
    pub grid_cell_selected_border: Rgba,
    pub grid_cell_selected_fg: Rgba,
    pub form_field_bg: Rgba,
    pub detail_bg: Rgba,
    pub surface_muted: Rgba,

    // Hard-coded semantic colours in the reference components.
    pub danger: Rgba,
    pub success: Rgba,
}

impl Default for PaletteTheme {
    fn default() -> Self {
        let background = rgba(0x1a1b26d9);
        let foreground = rgb(0xc0caf5);
        let muted = rgb(0x565f89);
        let accent = rgb(0x7aa2f7);
        let divider = rgba(0x565f8940);
        let border = rgba(0x565f8973);
        let background_hover = rgba(0x7aa2f714);
        let background_elevated = rgba(0x1e2030f2);
        Self {
            background,
            foreground,
            muted,
            accent,
            divider,
            border,
            background_tab: rgba(0x24283be6),
            background_hover,
            background_select: rgba(0x7aa2f724),
            background_select_hover: rgba(0x7aa2f733),
            background_elevated,
            row_selected_bg: accent,
            row_selected_fg: rgb(0xffffff),
            row_selected_sublabel_fg: rgba(0xffffffc7),
            row_hover_bg: background_hover,
            row_active_indicator_bg: rgb(0x30d158),
            accessory_bg: rgba(0xffffff0f),
            accessory_border: rgba(0xffffff00),
            footer_bg: rgba(0xffffff00),
            footer_hover_bg: rgba(0xffffff0f),
            footer_primary_fg: muted,
            kbd_bg: rgba(0xffffff0f),
            kbd_border: divider,
            kbd_fg: muted,
            action_row_selected_bg: accent,
            action_row_selected_fg: rgb(0xffffff),
            action_kbd_bg: rgba(0xffffff0f),
            action_kbd_selected_bg: rgba(0xffffff2e),
            grid_cell_bg: rgba(0xffffff00),
            grid_cell_selected_bg: accent,
            grid_cell_border: rgba(0xffffff00),
            grid_cell_selected_border: accent,
            grid_cell_selected_fg: rgb(0xffffff),
            form_field_bg: background_elevated,
            detail_bg: rgba(0xffffff00),
            surface_muted: rgba(0xffffff00),
            danger: rgb(0xf7768e),
            success: rgb(0x9ece6a),
        }
    }
}

impl PaletteTheme {
    pub fn from_theme(theme: &Theme) -> Self {
        let defaults = Self::default();
        let color = |name: &str, fallback: Rgba| {
            theme
                .variables
                .get(name)
                .and_then(|value| parse_color(value))
                .unwrap_or(fallback)
        };
        let background = color("--bg", defaults.background);
        let background_tab = color("--bg-tab", defaults.background_tab);
        let background_hover = color("--bg-hover", defaults.background_hover);
        let background_select = color("--bg-select", defaults.background_select);
        let background_select_hover = color("--bg-select-hover", defaults.background_select_hover);
        let background_elevated = color("--bg-elevated", defaults.background_elevated);
        let foreground = color("--text", defaults.foreground);
        let muted = color("--text-dim", defaults.muted);
        let accent = color("--accent", defaults.accent);
        let divider = color("--border", defaults.divider);
        let border = color("--border-strong", defaults.border);
        Self {
            background,
            foreground,
            muted,
            accent,
            divider,
            border,
            background_tab,
            background_hover,
            background_select,
            background_select_hover,
            background_elevated,
            row_selected_bg: color("--row-selected-bg", accent),
            row_selected_fg: color("--row-selected-fg", defaults.row_selected_fg),
            row_selected_sublabel_fg: color(
                "--row-selected-sublabel-fg",
                defaults.row_selected_sublabel_fg,
            ),
            row_hover_bg: color("--row-hover-bg", background_hover),
            row_active_indicator_bg: color(
                "--row-active-indicator-bg",
                defaults.row_active_indicator_bg,
            ),
            accessory_bg: color("--accessory-bg", defaults.accessory_bg),
            accessory_border: color("--accessory-border", defaults.accessory_border),
            footer_bg: color("--footer-bg", defaults.footer_bg),
            footer_hover_bg: color("--footer-hover-bg", defaults.footer_hover_bg),
            footer_primary_fg: color("--footer-primary-fg", muted),
            kbd_bg: color("--kbd-bg", defaults.kbd_bg),
            kbd_border: color("--kbd-border", divider),
            kbd_fg: color("--kbd-fg", muted),
            action_row_selected_bg: color("--action-row-selected-bg", accent),
            action_row_selected_fg: color(
                "--action-row-selected-fg",
                defaults.action_row_selected_fg,
            ),
            action_kbd_bg: color("--action-kbd-bg", defaults.action_kbd_bg),
            action_kbd_selected_bg: color(
                "--action-kbd-selected-bg",
                defaults.action_kbd_selected_bg,
            ),
            grid_cell_bg: color("--grid-cell-bg", defaults.grid_cell_bg),
            grid_cell_selected_bg: color("--grid-cell-selected-bg", accent),
            grid_cell_border: color("--grid-cell-border", defaults.grid_cell_border),
            grid_cell_selected_border: color("--grid-cell-selected-border", accent),
            grid_cell_selected_fg: color("--grid-cell-selected-fg", defaults.grid_cell_selected_fg),
            form_field_bg: color("--form-field-bg", background_elevated),
            detail_bg: color("--detail-bg", defaults.detail_bg),
            surface_muted: color("--surface-muted", defaults.surface_muted),
            danger: color("--danger", defaults.danger),
            success: color("--success", defaults.success),
        }
    }

    /// Opaque version of a colour for floating panels drawn over the blurred
    /// window backdrop. Without per-element backdrop blur a translucent panel
    /// would let body text bleed through, so floating surfaces use the solid
    /// colour value.
    pub const fn opaque(color: Rgba) -> Rgba {
        Rgba {
            r: color.r,
            g: color.g,
            b: color.b,
            a: 1.,
        }
    }

    #[allow(dead_code)]
    pub const fn opaque_background(&self) -> Rgba {
        Self::opaque(self.background)
    }

    pub const fn opaque_elevated(&self) -> Rgba {
        Self::opaque(self.background_elevated)
    }

    pub const fn overlay_backdrop(&self) -> Rgba {
        Self::opaque(self.background)
    }
}

pub type ThemeChoices = Vec<(String, PaletteTheme)>;

pub fn choices(custom: Vec<Theme>) -> ThemeChoices {
    let builtins: Vec<Theme> = serde_json::from_str(include_str!("../assets/themes.json"))
        .expect("checked-in built-in themes are valid JSON");
    let mut seen = HashSet::new();
    builtins
        .into_iter()
        .chain(custom)
        .filter(|theme| !theme.name.is_empty() && seen.insert(theme.name.to_lowercase()))
        .map(|theme| {
            let colors = PaletteTheme::from_theme(&theme);
            (theme.name, colors)
        })
        .collect()
}

pub fn current_name(name: Option<&str>) -> &str {
    match name {
        None => "Tokyo Night",
        Some(name) if name.eq_ignore_ascii_case("dark") => "Tokyo Night",
        Some(name) => name,
    }
}

pub fn resolve(name: Option<&str>, themes: &ThemeChoices) -> PaletteTheme {
    let name = current_name(name).to_lowercase();
    themes
        .iter()
        .find(|(label, _)| label.to_lowercase() == name)
        .map(|(_, colors)| *colors)
        .unwrap_or_default()
}

pub fn parse_color(value: &str) -> Option<Rgba> {
    let value = value.trim();
    if value.starts_with('#') {
        return Rgba::try_from(value).ok();
    }
    let (function, arguments) = value.split_once('(')?;
    let alpha = function.eq_ignore_ascii_case("rgba");
    if !alpha && !function.eq_ignore_ascii_case("rgb") {
        return None;
    }
    let mut components = arguments.strip_suffix(')')?.split(',').map(str::trim);
    let channel = |component: &str| {
        component
            .parse::<u8>()
            .ok()
            .map(|value| value as f32 / 255.)
    };
    let r = channel(components.next()?)?;
    let g = channel(components.next()?)?;
    let b = channel(components.next()?)?;
    let a = if alpha {
        components.next()?.parse::<f32>().ok()?
    } else {
        1.
    };
    (components.next().is_none() && a.is_finite()).then_some(Rgba {
        r,
        g,
        b,
        a: a.clamp(0., 1.),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn built_in_and_custom_names_resolve_case_insensitively() {
        let light = resolve(Some("light"), &choices(Vec::new()));
        assert_eq!(light.foreground, rgb(0x2e3440));
        let custom = Theme {
            name: "Fixture".into(),
            variables: [("--accent".into(), "#123456".into())].into(),
        };
        assert_eq!(
            resolve(Some("fixture"), &choices(vec![custom])).accent,
            rgb(0x123456)
        );
    }

    #[test]
    fn invalid_colors_do_not_override_defaults() {
        assert!(parse_color("rgba(255, 0, 0, NaN)").is_none());
        assert!(parse_color("rgb(1, 2, 3, 4)").is_none());
        assert!(parse_color("#bad-css").is_none());
    }

    #[test]
    fn theme_variables_feed_structural_tokens_with_reference_fallbacks() {
        let theme = Theme {
            name: "Fixture".into(),
            variables: [
                ("--bg-elevated".into(), "rgba(10, 20, 30, 0.5)".into()),
                ("--accent".into(), "#123456".into()),
                ("--row-selected-bg".into(), "rgba(1, 2, 3, 0.9)".into()),
            ]
            .into(),
        };
        let colors = PaletteTheme::from_theme(&theme);
        assert_eq!(colors.background_elevated.r, 10. / 255.);
        assert_eq!(colors.background_elevated.g, 20. / 255.);
        assert_eq!(colors.background_elevated.b, 30. / 255.);
        assert!((colors.background_elevated.a - 0.5).abs() < 1e-6);
        assert_eq!(colors.form_field_bg, colors.background_elevated);
        // `var(--accent)` in the reference CSS resolves through the theme.
        assert_eq!(colors.action_row_selected_bg, rgb(0x123456));
        assert_eq!(colors.row_selected_bg.r, 1. / 255.);
        assert_eq!(colors.row_selected_bg.g, 2. / 255.);
        assert_eq!(colors.row_selected_bg.b, 3. / 255.);
        assert!((colors.row_selected_bg.a - 0.9).abs() < 1e-6);
        assert_eq!(colors.danger, rgb(0xf7768e));
        assert_eq!(colors.success, rgb(0x9ece6a));
        // Floating panels stay opaque over the blurred window.
        assert_eq!(colors.opaque_elevated().a, 1.);
        assert_eq!(colors.opaque_background().a, 1.);
    }
}

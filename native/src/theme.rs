//! Color tokens for the Default palette, retaining the reference theme names.

use std::collections::HashSet;

use commandeer_services::Theme;
use gpui::{Rgba, rgb, rgba};

#[derive(Clone, Copy)]
pub struct PaletteTheme {
    pub background: Rgba,
    pub foreground: Rgba,
    pub muted: Rgba,
    pub accent: Rgba,
    pub divider: Rgba,
    pub border: Rgba,
}

impl Default for PaletteTheme {
    fn default() -> Self {
        Self {
            background: rgba(0x1a1b26d9),
            foreground: rgb(0xc0caf5),
            muted: rgb(0x565f89),
            accent: rgb(0x7aa2f7),
            divider: rgba(0x565f8940),
            border: rgba(0x565f8973),
        }
    }
}

impl PaletteTheme {
    fn from_theme(theme: &Theme) -> Self {
        let defaults = Self::default();
        let color = |name: &str, fallback| {
            theme
                .variables
                .get(name)
                .and_then(|value| parse_color(value))
                .unwrap_or(fallback)
        };
        Self {
            background: color("--bg", defaults.background),
            foreground: color("--text", defaults.foreground),
            muted: color("--text-dim", defaults.muted),
            accent: color("--accent", defaults.accent),
            divider: color("--border", defaults.divider),
            border: color("--border-strong", defaults.border),
        }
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

fn parse_color(value: &str) -> Option<Rgba> {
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
}

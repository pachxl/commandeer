//! Color tokens for the Default palette, retaining the reference theme names.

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
    pub fn resolve(name: Option<&str>, custom: Vec<Theme>) -> Self {
        let name = name.unwrap_or("Tokyo Night");
        let name = if name.eq_ignore_ascii_case("dark") {
            "Tokyo Night"
        } else {
            name
        };
        let builtins: Vec<Theme> = serde_json::from_str(include_str!("../assets/themes.json"))
            .expect("checked-in built-in themes are valid JSON");
        let Some(theme) = builtins
            .into_iter()
            .chain(custom)
            .find(|theme| theme.name.eq_ignore_ascii_case(name))
        else {
            return Self::default();
        };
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
        let light = PaletteTheme::resolve(Some("light"), Vec::new());
        assert_eq!(light.foreground, rgb(0x2e3440));
        let custom = Theme {
            name: "Fixture".into(),
            variables: [("--accent".into(), "#123456".into())].into(),
        };
        assert_eq!(
            PaletteTheme::resolve(Some("fixture"), vec![custom]).accent,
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

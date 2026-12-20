//! Reference `Icon.tsx` library rendered as embedded, tintable GPUI SVG sprites.

use std::{borrow::Cow, time::Duration};

use crate::views::layout::scaled_px as px;
use gpui::{
    Animation, AnimationExt, AnyElement, AssetSource, Result, Rgba, SharedString,
    TimedTransformation, Transformation, div, prelude::*, svg,
};

const VIEW_BOX: &str = "0 0 24 24";

/// Spinner animation is capped well below high-refresh display rates: a small
/// 12–18px glyph moving ~12–18° per frame at 30fps reads as smooth while
/// halving animation presents compared with 60fps. GPUI skips the timed
/// transformation entirely under reduced motion.
pub const SPINNER_MAX_FPS: f32 = 30.0;

/// Wait this long before showing a spinner so fast operations never flash one.
pub const SPINNER_SHOW_DELAY: Duration = Duration::from_millis(120);

/// Reserve the spinner's box immediately and only swap in the animated glyph
/// once loading has lasted `SPINNER_SHOW_DELAY`. The first step has no
/// intermediate frames, so the delay adds no animation wakeups; dropping the
/// loading state cancels the pending wake with the element state.
pub(crate) fn delayed_spinner(
    id: &'static str,
    debug_selector: &'static str,
    size: f32,
    fallback: impl Fn() -> AnyElement + 'static,
    spinner: impl Fn() -> AnyElement + 'static,
) -> AnyElement {
    div()
        .size(px(size))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .with_animation(
            id,
            Animation::new(SPINNER_SHOW_DELAY).with_steps(1),
            move |slot, progress| {
                if progress > 0.5 {
                    slot.child(
                        div()
                            .debug_selector(move || debug_selector.to_owned())
                            .child(spinner()),
                    )
                } else {
                    slot.child(fallback())
                }
            },
        )
        .into_any_element()
}

/// Inner SVG content copied verbatim from `src/components/Icon.tsx`.
const ICONS: &[(&str, &str)] = &[
    (
        "search",
        r#"<circle cx="11" cy="11" r="8"/><path d="m21 21-4.3-4.3"/>"#,
    ),
    (
        "file",
        r#"<path d="M20 20a2 2 0 0 0 2-2V8a2 2 0 0 0-2-2h-7.9a2 2 0 0 1-1.69-.9L9.6 3.9A2 2 0 0 0 7.93 3H4a2 2 0 0 0-2 2v13a2 2 0 0 0 2 2Z"/><path d="M14 2v4a2 2 0 0 0 2 2h4"/>"#,
    ),
    (
        "app",
        r#"<rect x="2" y="3" width="20" height="14" rx="2"/><line x1="8" x2="16" y1="21" y2="21"/><line x1="12" x2="12" y1="17" y2="21"/>"#,
    ),
    (
        "window",
        r#"<rect x="3" y="3" width="18" height="18" rx="2"/><line x1="3" x2="21" y1="9" y2="9"/>"#,
    ),
    (
        "calculator",
        r#"<rect x="4" y="2" width="16" height="20" rx="2"/><line x1="8" x2="16" y1="6" y2="6"/><line x1="7" x2="7" y1="12" y2="12"/><line x1="12" x2="12" y1="12" y2="12"/><line x1="17" x2="17" y1="12" y2="12"/><line x1="7" x2="7" y1="17" y2="17"/><line x1="12" x2="12" y1="17" y2="17"/><line x1="17" x2="17" y1="17" y2="17"/>"#,
    ),
    (
        "system",
        r#"<path d="M12.22 2h-.44a2 2 0 0 0-2 2v.18a2 2 0 0 1-1 1.73l-.43.25a2 2 0 0 1-2 0l-.15-.08a2 2 0 0 0-2.73.73l-.22.38a2 2 0 0 0 .73 2.73l.15.1a2 2 0 0 1 1 1.72v.51a2 2 0 0 1-1 1.74l-.15.09a2 2 0 0 0-.73 2.73l.22.38a2 2 0 0 0 2.73.73l.15-.08a2 2 0 0 1 2 0l.43.25a2 2 0 0 1 1 1.73V20a2 2 0 0 0 2 2h.44a2 2 0 0 0 2-2v-.18a2 2 0 0 1 1-1.73l.43-.25a2 2 0 0 1 2 0l.15.08a2 2 0 0 0 2.73-.73l.22-.39a2 2 0 0 0-.73-2.73l-.15-.08a2 2 0 0 1-1-1.74v-.5a2 2 0 0 1 1-1.74l.15-.09a2 2 0 0 0 .73-2.73l-.22-.38a2 2 0 0 0-2.73-.73l-.15.08a2 2 0 0 1-2 0l-.43-.25a2 2 0 0 1-1-1.73V4a2 2 0 0 0-2-2z"/><circle cx="12" cy="12" r="3"/>"#,
    ),
    (
        "settings",
        r#"<path d="M12.22 2h-.44a2 2 0 0 0-2 2v.18a2 2 0 0 1-1 1.73l-.43.25a2 2 0 0 1-2 0l-.15-.08a2 2 0 0 0-2.73.73l-.22.38a2 2 0 0 0 .73 2.73l.15.1a2 2 0 0 1 1 1.72v.51a2 2 0 0 1-1 1.74l-.15.09a2 2 0 0 0-.73 2.73l.22.38a2 2 0 0 0 2.73.73l.15-.08a2 2 0 0 1 2 0l.43.25a2 2 0 0 1 1 1.73V20a2 2 0 0 0 2 2h.44a2 2 0 0 0 2-2v-.18a2 2 0 0 1 1-1.73l.43-.25a2 2 0 0 1 2 0l.15.08a2 2 0 0 0 2.73-.73l.22-.39a2 2 0 0 0-.73-2.73l-.15-.08a2 2 0 0 1-1-1.74v-.5a2 2 0 0 1 1-1.74l.15-.09a2 2 0 0 0 .73-2.73l-.22-.38a2 2 0 0 0-2.73-.73l-.15.08a2 2 0 0 1-2 0l-.43-.25a2 2 0 0 1-1-1.73V4a2 2 0 0 0-2-2z"/><circle cx="12" cy="12" r="3"/>"#,
    ),
    (
        "quicklink",
        r#"<path d="M10 13a5 5 0 0 0 7.54.54l3-3a5 5 0 0 0-7.07-7.07l-1.72 1.71"/><path d="M14 11a5 5 0 0 0-7.54-.54l-3 3a5 5 0 0 0 7.07 7.07l1.71-1.71"/>"#,
    ),
    (
        "note",
        r#"<path d="M14 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V8z"/><polyline points="14 2 14 8 20 8"/><line x1="16" x2="8" y1="13" y2="13"/><line x1="16" x2="8" y1="17" y2="17"/><line x1="10" x2="8" y1="9" y2="9"/>"#,
    ),
    (
        "snippet",
        r#"<rect width="8" height="4" x="8" y="2" rx="1" ry="1"/><path d="M16 4h2a2 2 0 0 1 2 2v14a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2V6a2 2 0 0 1 2-2h2"/>"#,
    ),
    ("script", r#"<path d="m8 3 4 8 5-5-5 5 8 4"/>"#),
    (
        "folder",
        r#"<path d="M20 20a2 2 0 0 0 2-2V8a2 2 0 0 0-2-2h-7.9a2 2 0 0 1-1.69-.9L9.6 3.9A2 2 0 0 0 7.93 3H4a2 2 0 0 0-2 2v13a2 2 0 0 0 2 2Z"/>"#,
    ),
    (
        "lock",
        r#"<rect width="18" height="11" x="3" y="11" rx="2" ry="2"/><path d="M7 11V7a5 5 0 0 1 10 0v4"/>"#,
    ),
    ("moon", r#"<path d="M12 3a6 6 0 0 0 9 9 9 9 0 1 1-9-9Z"/>"#),
    (
        "sun",
        r#"<circle cx="12" cy="12" r="4"/><path d="M12 2v2"/><path d="M12 20v2"/><path d="m4.93 4.93 1.41 1.41"/><path d="m17.66 17.66 1.41 1.41"/><path d="M2 12h2"/><path d="M20 12h2"/><path d="m6.34 17.66-1.41 1.41"/><path d="m19.07 4.93-1.41 1.41"/>"#,
    ),
    (
        "snowflake",
        r#"<line x1="2" x2="22" y1="12" y2="12"/><line x1="12" x2="12" y1="2" y2="22"/><path d="m20 16-4-4 4-4"/><path d="m4 8 4 4-4 4"/><path d="m16 4-4 4-4-4"/><path d="m8 20 4-4 4 4"/>"#,
    ),
    (
        "refresh",
        r#"<path d="M3 12a9 9 0 0 1 9-9 9.75 9.75 0 0 1 6.74 2.74L21 8"/><path d="M21 3v5h-5"/><path d="M21 12a9 9 0 0 1-9 9 9.75 9.75 0 0 1-6.74-2.74L3 16"/><path d="M8 16H3v5"/>"#,
    ),
    (
        "power",
        r#"<path d="M18.36 6.64a9 9 0 1 1-12.73 0"/><line x1="12" x2="12" y1="2" y2="12"/>"#,
    ),
    (
        "logout",
        r#"<path d="M9 21H5a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h4"/><polyline points="16 17 21 12 16 7"/><line x1="21" x2="9" y1="12" y2="12"/>"#,
    ),
    (
        "trash",
        r#"<path d="M3 6h18"/><path d="M19 6v14c0 1-1 2-2 2H7c-1 0-2-1-2-2V6"/><path d="M8 6V4c0-1 1-2 2-2h4c1 0 2 1 2 2v2"/>"#,
    ),
    ("plus", r#"<path d="M5 12h14"/><path d="M12 5v14"/>"#),
    (
        "edit",
        r#"<path d="M17 3a2.85 2.83 0 1 1 4 4L7.5 20.5 2 22l1.5-5.5Z"/>"#,
    ),
    (
        "save",
        r#"<path d="M19 21H5a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h11l5 5v11a2 2 0 0 1-2 2z"/><polyline points="17 21 17 13 7 13 7 21"/><polyline points="7 3 7 8 15 8"/>"#,
    ),
    (
        "chart",
        r#"<line x1="12" x2="12" y1="20" y2="10"/><line x1="18" x2="18" y1="20" y2="4"/><line x1="6" x2="6" y1="20" y2="16"/>"#,
    ),
    (
        "gamepad",
        r#"<line x1="6" x2="10" y1="12" y2="12"/><line x1="8" x2="8" y1="10" y2="14"/><line x1="15" x2="15.01" y1="13" y2="13"/><line x1="18" x2="18.01" y1="11" y2="11"/><rect width="20" height="12" x="2" y="6" rx="2"/>"#,
    ),
    (
        "copy",
        r#"<rect width="14" height="14" x="8" y="8" rx="2" ry="2"/><path d="M4 16c-1.1 0-2-.9-2-2V4c0-1.1.9-2 2-2h10c1.1 0 2 .9 2 2"/>"#,
    ),
    (
        "bookmark",
        r#"<path d="m19 21-7-4-7 4V5a2 2 0 0 1 2-2h10a2 2 0 0 1 2 2v16z"/>"#,
    ),
    (
        "pin",
        r#"<path d="M12 17v5"/><path d="M9 10.76a2 2 0 0 1-1.11 1.79l-1.78.9A2 2 0 0 0 5 15.24V16a1 1 0 0 0 1 1h12a1 1 0 0 0 1-1v-.76a2 2 0 0 0-1.11-1.79l-1.78-.9A2 2 0 0 1 15 10.76V7h1a2 2 0 0 0 0-4H8a2 2 0 0 0 0 4h1z"/>"#,
    ),
    (
        "eye",
        r#"<path d="M2 12s3.5-7 10-7 10 7 10 7-3.5 7-10 7-10-7-10-7Z"/><circle cx="12" cy="12" r="3"/>"#,
    ),
    (
        "cpu",
        r#"<rect width="16" height="16" x="4" y="4" rx="2"/><rect width="6" height="6" x="9" y="9"/><path d="M15 2v2"/><path d="M15 20v2"/><path d="M2 15h2"/><path d="M2 9h2"/><path d="M20 15h2"/><path d="M20 9h2"/><path d="M9 2v2"/><path d="M9 20v2"/>"#,
    ),
    (
        "keyboard",
        r#"<rect width="20" height="16" x="2" y="4" rx="2"/><path d="M6 8h.01"/><path d="M10 8h.01"/><path d="M14 8h.01"/><path d="M18 8h.01"/><path d="M8 12h.01"/><path d="M12 12h.01"/><path d="M16 12h.01"/><path d="M7 16h10"/>"#,
    ),
    (
        "clock",
        r#"<circle cx="12" cy="12" r="10"/><polyline points="12 6 12 12 16 14"/>"#,
    ),
    (
        "camera",
        r#"<path d="M14.5 4h-5L7 7H4a2 2 0 0 0-2 2v9a2 2 0 0 0 2 2h16a2 2 0 0 0 2-2V9a2 2 0 0 0-2-2h-3l-2.5-3z"/><circle cx="12" cy="13" r="3"/>"#,
    ),
    (
        "volume",
        r#"<polygon points="11 5 6 9 2 9 2 15 6 15 11 19 11 5"/><path d="M15.54 8.46a5 5 0 0 1 0 7.07"/><path d="M19.07 4.93a10 10 0 0 1 0 14.14"/>"#,
    ),
    (
        "volume-off",
        r#"<polygon points="11 5 6 9 2 9 2 15 6 15 11 19 11 5"/><line x1="22" x2="16" y1="9" y2="15"/><line x1="16" x2="22" y1="9" y2="15"/>"#,
    ),
    (
        "monitor",
        r#"<rect width="20" height="14" x="2" y="3" rx="2"/><line x1="8" x2="16" y1="21" y2="21"/><line x1="12" x2="12" y1="17" y2="21"/>"#,
    ),
    ("x", r#"<path d="M18 6 6 18"/><path d="m6 6 12 12"/>"#),
    (
        "scale",
        r#"<path d="M8 3H5a2 2 0 0 0-2 2v3"/><path d="M21 8V5a2 2 0 0 0-2-2h-3"/><path d="M3 16v3a2 2 0 0 0 2 2h3"/><path d="M16 21h3a2 2 0 0 0 2-2v-3"/>"#,
    ),
    (
        "layout",
        r#"<rect x="3" y="3" width="18" height="18" rx="2" ry="2"/><line x1="3" x2="21" y1="9" y2="9"/><line x1="9" x2="9" y1="21" y2="9"/>"#,
    ),
];

pub fn has_icon(name: &str) -> bool {
    ICONS.iter().any(|(key, _)| *key == name)
}

#[cfg_attr(not(test), allow(dead_code))]
pub fn icon_names() -> impl Iterator<Item = &'static str> {
    ICONS.iter().map(|(name, _)| *name)
}

fn svg_document(view_box: &str, content: &str, extra: &str) -> Vec<u8> {
    format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="{view_box}" fill="none" stroke="#000000" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"{extra}>{content}</svg>"##
    )
    .into_bytes()
}

pub fn icon_svg_bytes(name: &str) -> Option<Vec<u8>> {
    ICONS
        .iter()
        .find(|(key, _)| *key == name)
        .map(|(_, content)| svg_document(VIEW_BOX, content, ""))
}

/// Render a named `Icon.tsx` icon. Unknown names render nothing (the
/// reference `Icon` component returns `null`).
pub fn icon(name: &str, size: f32, color: Rgba) -> AnyElement {
    match icon_svg_bytes(name) {
        Some(data) => svg()
            .data(&data)
            .size(px(size))
            .flex_shrink_0()
            .text_color(color)
            .into_any_element(),
        None => div().size(px(size)).flex_shrink_0().into_any_element(),
    }
}

/// Rotating named icon (PaletteStatePanel loading uses `refresh` at 0.8s).
pub fn spinning_icon(name: &str, size: f32, color: Rgba, period: Duration) -> AnyElement {
    let Some(data) = icon_svg_bytes(name) else {
        return div().size(px(size)).flex_shrink_0().into_any_element();
    };
    let fallback_data = data.clone();
    delayed_spinner(
        "state-panel-spinner",
        "state-spinner",
        size,
        move || {
            svg()
                .data(&fallback_data)
                .size(px(size))
                .flex_shrink_0()
                .text_color(color)
                .into_any_element()
        },
        move || {
            svg()
                .data(&data)
                .size(px(size))
                .flex_shrink_0()
                .text_color(color)
                .with_timed_transformation(
                    TimedTransformation::rotation(period, Transformation::default())
                        .with_max_fps(SPINNER_MAX_FPS),
                )
                .into_any_element()
        },
    )
}

/// The SearchInput leading glyph (distinct from `Icon.tsx`'s `search`).
pub fn search_leading_icon(size: f32, color: Rgba) -> AnyElement {
    let data = svg_document(
        VIEW_BOX,
        r##"<circle cx="10.5" cy="10.5" r="6.5" stroke="#000000" stroke-width="2"/><path d="M15.5 15.5L20 20" stroke="#000000" stroke-width="2" stroke-linecap="round"/>"##,
        "",
    );
    svg()
        .data(&data)
        .size(px(size))
        .flex_shrink_0()
        .text_color(color)
        .into_any_element()
}

/// SearchInput loading spinner (14x14 viewBox, 0.7s linear spin).
pub fn search_spinner(size: f32, color: Rgba) -> AnyElement {
    const SPINNER_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" width="14" height="14" viewBox="0 0 14 14" fill="none"><circle cx="7" cy="7" r="5" stroke="#000000" stroke-width="1.5" stroke-dasharray="16" stroke-linecap="round"/></svg>"##;
    delayed_spinner(
        "search-spinner",
        "search-spinner",
        size,
        move || search_leading_icon(size, color),
        move || {
            svg()
                .data(SPINNER_SVG)
                .size(px(size))
                .flex_shrink_0()
                .text_color(color)
                .with_timed_transformation(
                    TimedTransformation::rotation(
                        Duration::from_millis(700),
                        Transformation::default(),
                    )
                    .with_max_fps(SPINNER_MAX_FPS),
                )
                .into_any_element()
        },
    )
}

/// Embedded vector assets for the view library. `icon()` renders embedded SVG
/// bytes directly, while this source also exposes the same documents to
/// `svg().path("icons/<name>.svg")` callers and the bundled brand mark.
#[cfg_attr(not(test), allow(dead_code))]
pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        if let Some(name) = path
            .strip_prefix("icons/")
            .and_then(|name| name.strip_suffix(".svg"))
        {
            return Ok(icon_svg_bytes(name).map(Cow::Owned));
        }
        if path == "favicon.svg" {
            return Ok(Some(Cow::Borrowed(
                include_bytes!("../../../favicon.svg").as_slice(),
            )));
        }
        Ok(None)
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        if path == "icons" {
            return Ok(icon_names().map(SharedString::from).collect());
        }
        Ok(Vec::new())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        cell::Cell,
        rc::Rc,
        sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        },
    };

    use commandeer_core::perf::{self, Mark};
    use gpui::{Context, Render, TestAppContext, VisualTestContext, Window};

    use crate::{
        theme::PaletteTheme,
        views::{StateKind, state_panel},
    };

    struct SpinnerView {
        loading: Arc<AtomicBool>,
    }

    impl Render for SpinnerView {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            perf::mark(Mark::RenderStart, 0, 0);
            let body = if self.loading.load(Ordering::SeqCst) {
                div()
                    .flex()
                    .child(state_panel(
                        &PaletteTheme::default(),
                        StateKind::Loading,
                        "Loading",
                        None,
                        false,
                        true,
                    ))
                    .child(search_spinner(
                        14.0,
                        Rgba {
                            r: 1.0,
                            g: 1.0,
                            b: 1.0,
                            a: 1.0,
                        },
                    ))
            } else {
                div()
            };
            div().size_full().child(body)
        }
    }

    fn draw(cx: &mut VisualTestContext) {
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
        });
        cx.run_until_parked();
    }

    #[gpui::test]
    fn short_load_never_shows_a_spinner_or_wakes_again(cx: &mut TestAppContext) {
        let loading = Arc::new(AtomicBool::new(true));
        let flag = loading.clone();
        let (view, cx) = cx.add_window_view(move |_, _| SpinnerView { loading: flag });
        let notifies = Rc::new(Cell::new(0));
        let counter = notifies.clone();
        cx.update(|_, cx| {
            cx.observe(&view, move |_, _| counter.set(counter.get() + 1))
                .detach();
        });
        draw(cx);
        assert!(cx.debug_bounds("state-spinner").is_none());
        assert!(cx.debug_bounds("search-spinner").is_none());

        loading.store(false, Ordering::SeqCst);
        cx.update(|window, cx| {
            view.update(cx, |_, cx| cx.notify());
            window.draw(cx).clear(cx);
        });
        cx.run_until_parked();
        draw(cx);
        assert!(cx.debug_bounds("state-spinner").is_none());
        assert!(cx.debug_bounds("search-spinner").is_none());
        notifies.set(0);

        cx.executor().advance_clock(Duration::from_millis(500));
        cx.run_until_parked();
        assert_eq!(
            notifies.get(),
            0,
            "short load must cancel the delayed spinner"
        );
        draw(cx);
        assert!(cx.debug_bounds("state-spinner").is_none());
    }

    #[gpui::test]
    fn long_load_shows_spinners_only_after_the_delay(cx: &mut TestAppContext) {
        let loading = Arc::new(AtomicBool::new(true));
        let flag = loading.clone();
        let (_, cx) = cx.add_window_view(move |_, _| SpinnerView { loading: flag });
        draw(cx);
        assert!(cx.debug_bounds("state-spinner").is_none());
        assert!(cx.debug_bounds("search-spinner").is_none());

        cx.executor().advance_clock(Duration::from_millis(100));
        cx.run_until_parked();
        draw(cx);
        assert!(cx.debug_bounds("state-spinner").is_none());
        assert!(cx.debug_bounds("search-spinner").is_none());

        cx.executor().advance_clock(Duration::from_millis(25));
        cx.run_until_parked();
        draw(cx);
        assert!(cx.debug_bounds("state-spinner").is_some());
        assert!(cx.debug_bounds("search-spinner").is_some());
    }

    #[test]
    fn covers_every_reference_icon_name() {
        let expected = [
            "search",
            "file",
            "app",
            "window",
            "calculator",
            "system",
            "settings",
            "quicklink",
            "note",
            "snippet",
            "script",
            "folder",
            "lock",
            "moon",
            "sun",
            "snowflake",
            "refresh",
            "power",
            "logout",
            "trash",
            "plus",
            "edit",
            "save",
            "chart",
            "gamepad",
            "copy",
            "bookmark",
            "pin",
            "eye",
            "cpu",
            "keyboard",
            "clock",
            "camera",
            "volume",
            "volume-off",
            "monitor",
            "x",
            "scale",
            "layout",
        ];
        for name in expected {
            assert!(has_icon(name), "missing icon {name}");
            assert!(icon_svg_bytes(name).is_some());
        }
        assert_eq!(icon_names().count(), expected.len());
        assert!(!has_icon("does-not-exist"));
        assert!(icon_svg_bytes("does-not-exist").is_none());
    }

    #[test]
    fn contains_reference_path_data_and_assets_serve_it() {
        let file = String::from_utf8(icon_svg_bytes("file").unwrap()).unwrap();
        assert!(file.contains(r#"viewBox="0 0 24 24""#));
        assert!(file.contains(r#"M20 20a2 2 0 0 0 2-2V8"#));
        let asset = Assets.load("icons/file.svg").unwrap().unwrap();
        assert_eq!(asset.as_ref(), icon_svg_bytes("file").unwrap().as_slice());
        assert!(Assets.load("icons/unknown.svg").unwrap().is_none());
        assert!(Assets.load("favicon.svg").unwrap().is_some());
    }
}

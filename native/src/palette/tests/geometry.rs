//! GPUI test-window coverage for the geometry snapshot and resize policy.

use std::{sync::Arc, time::Duration};

use commandeer_core::{
    palette::{CacheKey, PaletteAction},
    perf::{self, Mark},
};
use commandeer_engine::EngineEvent;
use commandeer_providers::{FeatureFlags, FeatureToggle};
use commandeer_usage::{
    AntigravityGroup, AntigravityLimit, AntigravityUsage, ClaudeLimit, ClaudeUsage, CodexCredits,
    CodexRateLimit, CodexRateLimitWindow, CodexUsage,
};
use commandeer_windows::stats::SystemStats;
use gpui::{TestAppContext, VisualTestContext, px};

use super::support::*;
use crate::views::layout::FOOTER_HEIGHT;

const PANEL_SELECTORS: [&str; 4] = [
    "claude-usage-panel",
    "codex-usage-panel",
    "antigravity-usage-panel",
    "system-stats",
];

fn synthetic_stats() -> SystemStats {
    SystemStats {
        cpu: 12.5,
        mem_used: 8 * 1024 * 1024 * 1024,
        mem_total: 16 * 1024 * 1024 * 1024,
        mem_percent: 50.0,
        gpu: Some(4.0),
    }
}

fn all_usage_panels_prefs(prefs: &TestPrefs) {
    *prefs.features.lock().unwrap() = FeatureFlags {
        game_mode: false,
        claude_usage: true,
        codex_usage: true,
        antigravity_usage: true,
        web_search: true,
        system_stats: true,
    };
}

fn fill_synthetic_usage(init: &mut crate::palette::PaletteInit) {
    init.usage_session.complete_claude(Ok(ClaudeUsage {
        limits: vec![
            ClaudeLimit {
                kind: "session".into(),
                percent: 42.0,
                severity: "ok".into(),
                resets_at: "2099-01-01T00:00:00Z".into(),
                scope: None,
            },
            ClaudeLimit {
                kind: "weekly_all".into(),
                percent: 65.0,
                severity: "warning".into(),
                resets_at: "2099-01-08T00:00:00Z".into(),
                scope: None,
            },
        ],
    }));
    init.usage_session.complete_codex(Ok(CodexUsage {
        plan_type: Some("plus".into()),
        rate_limit: Some(CodexRateLimit {
            allowed: true,
            limit_reached: false,
            primary_window: Some(CodexRateLimitWindow {
                used_percent: 30,
                limit_window_seconds: Some(18_000),
                reset_at: Some(4_102_444_800),
            }),
            secondary_window: Some(CodexRateLimitWindow {
                used_percent: 55,
                limit_window_seconds: Some(604_800),
                reset_at: Some(4_103_049_600),
            }),
        }),
        additional_rate_limits: Vec::new(),
        credits: Some(CodexCredits {
            has_credits: true,
            unlimited: false,
            balance: Some("12.50".into()),
        }),
    }));
    init.usage_session
        .complete_antigravity(Ok(AntigravityUsage {
            groups: vec![AntigravityGroup {
                name: "Gemini".into(),
                models: "gemini-2.5-pro".into(),
                limits: vec![
                    AntigravityLimit {
                        id: "5h".into(),
                        window: "5h".into(),
                        percent_used: 25.0,
                        resets_at: "2099-01-01T00:00:00Z".into(),
                    },
                    AntigravityLimit {
                        id: "weekly".into(),
                        window: "weekly".into(),
                        percent_used: 60.0,
                        resets_at: "2099-01-08T00:00:00Z".into(),
                    },
                ],
            }],
        }));
    init.stats_source = Some(Arc::new(synthetic_stats));
}

fn set_features(world: &World, cx: &mut VisualTestContext, flags: FeatureFlags) {
    cx.update(|window, cx| {
        world.palette.update(cx, |palette, cx| {
            palette.on_engine_event(EngineEvent::FeaturesChanged(flags), window, cx);
        });
    });
}

fn panel_feature(index: usize) -> FeatureToggle {
    match index {
        0 => FeatureToggle::ClaudeUsage,
        1 => FeatureToggle::CodexUsage,
        2 => FeatureToggle::AntigravityUsage,
        3 => FeatureToggle::SystemStats,
        _ => unreachable!(),
    }
}

fn confirmed_height(palette: &crate::palette::Palette) -> Option<i32> {
    let bounds = palette.resize.confirmed_bounds()?;
    Some(bounds.height)
}

fn physical_height(palette: &crate::palette::Palette, logical: i32) -> Option<i32> {
    Some(crate::palette::resize::logical_to_physical(
        logical,
        palette.resize.dpi(),
    ))
}

#[gpui::test]
fn repainting_does_not_compute_layout_or_request_resize(cx: &mut TestAppContext) {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let (world, cx) = open_world(cx, vec![script("Alpha", "C:/synthetic/alpha.ps1")]);
    world.show(cx);
    world.wait_until(cx, |palette| !palette.vm.rows.is_empty());
    world.draw(cx);
    cx.run_until_parked();
    let layout_before = perf::count(Mark::Layout);
    let request_before = perf::count(Mark::ResizeRequest);
    let render_before = perf::count(Mark::RenderStart);
    for _ in 0..24 {
        cx.update(|_, cx| {
            world.palette.update(cx, |_, cx| cx.notify());
        });
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
        });
    }
    assert!(perf::count(Mark::RenderStart) > render_before);
    assert_eq!(perf::count(Mark::Layout), layout_before);
    assert_eq!(perf::count(Mark::ResizeRequest), request_before);
}

#[gpui::test]
fn late_detail_load_updates_the_layout_target(cx: &mut TestAppContext) {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let (world, cx) = open_world(cx, Vec::new());
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("note.txt");
    std::fs::write(&path, "line one\nline two\nline three\n").unwrap();
    let path = path.to_string_lossy().into_owned();
    world.show(cx);
    apply(
        &world,
        cx,
        PaletteAction::SetQuery {
            query: "@find note".into(),
        },
    );
    world.wait_until(cx, |palette| !palette.state.loading);
    apply(
        &world,
        cx,
        PaletteAction::SetItems {
            target: CacheKey::Global,
            items: vec![file_item(&path)],
            preserve_selection: false,
        },
    );
    let (before_height, had_content) = world.view(cx, |palette| {
        assert!(palette.vm.detail_visible);
        (palette.geometry.window_height, palette.detail.has_content())
    });
    assert!(!had_content);
    world.wait_until(cx, |palette| {
        palette.detail.preview_text.is_some() && palette.geometry.window_height > before_height
    });
    assert!(world.view(cx, |palette| palette.geometry.window_height) > before_height);
}

#[gpui::test]
fn usage_panel_change_updates_the_layout_target(cx: &mut TestAppContext) {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let (world, cx) = open_world(cx, vec![script("Alpha", "C:/synthetic/alpha.ps1")]);
    world.show(cx);
    world.wait_until(cx, |palette| !palette.vm.rows.is_empty());
    world.draw(cx);
    let before = world.view(cx, |palette| palette.geometry.window_height);
    cx.update(|_, cx| {
        world.palette.update(cx, |palette, cx| {
            palette.usage_panels.update(cx, |panels, cx| {
                panels.set_test_system_stats(
                    SystemStats {
                        cpu: 32.0,
                        mem_used: 8 * 1024 * 1024 * 1024,
                        mem_total: 16 * 1024 * 1024 * 1024,
                        mem_percent: 50.0,
                        gpu: Some(22.0),
                    },
                    cx,
                );
                panels.set_test_claude_limit(cx);
            });
        });
    });
    cx.run_until_parked();
    let after = world.view(cx, |palette| palette.geometry.window_height);
    assert!(after > before, "before={before} after={after}");
    world.draw(cx);
}

#[gpui::test]
fn shrink_hold_keeps_content_height_and_blank_background_below_footer(cx: &mut TestAppContext) {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let names = [
        "Alpha", "Bravo", "Charlie", "Delta", "Echo", "Foxtrot", "Golf", "Hotel", "India", "Juliet",
    ];
    let scripts = names
        .iter()
        .map(|name| script(name, &format!("C:/synthetic/{name}.ps1")))
        .collect();
    let (world, cx) = open_world(cx, scripts);
    world.show(cx);
    world.wait_until(cx, |palette| palette.vm.rows.len() >= names.len());
    world.draw(cx);
    let tall_height = world.view(cx, |palette| palette.geometry.window_height);
    cx.simulate_resize(gpui::size(px(669.), px(tall_height as f32)));
    cx.run_until_parked();
    world.draw(cx);
    let panels_before = cx.debug_bounds("usage-panels").expect("usage panels paint");

    apply(
        &world,
        cx,
        PaletteAction::SetQuery {
            query: "Alpha".into(),
        },
    );
    let filtered_rows = world.view(cx, |palette| palette.vm.rows.len());
    assert!(filtered_rows < names.len());
    let desired_height = world.view(cx, |palette| palette.geometry.window_height);
    assert!(desired_height < tall_height);
    assert!(world.view(cx, |palette| palette.resize.is_holding()));
    assert_eq!(
        world.view(cx, confirmed_height),
        world.view(cx, |palette| physical_height(palette, tall_height))
    );
    world.draw(cx);

    let usage = cx.debug_bounds("usage-panels").expect("usage panels paint");
    let viewport_height = cx.update(|window, _| window.viewport_size().height);
    assert!(cx.debug_bounds("palette-footer-spacer").is_none());
    assert!(
        (usage.size.height - panels_before.size.height)
            .as_f32()
            .abs()
            < 0.5,
        "the hold must not stretch the usage panels"
    );
    assert!(usage.top() < panels_before.top());
    assert!(
        usage.bottom() + px(FOOTER_HEIGHT) < viewport_height - px(1.),
        "the footer stays after content with plain background below it during the hold"
    );

    cx.executor().advance_clock(Duration::from_millis(100));
    cx.run_until_parked();
    assert!(!world.view(cx, |palette| palette.resize.is_holding()));
    assert!(cx.debug_bounds("palette-footer-spacer").is_none());
    let usage_settled = cx
        .debug_bounds("usage-panels")
        .expect("usage panels paint after settling");
    assert!((usage_settled.top() - usage.top()).as_f32().abs() < 0.5);
    assert_eq!(
        world.view(cx, confirmed_height),
        world.view(cx, |palette| physical_height(palette, desired_height))
    );
    assert_eq!(
        world.view(cx, |palette| palette.geometry.window_height),
        desired_height
    );
}

#[gpui::test]
fn rendered_height_matches_computed_layout_and_footer_follows_panels(cx: &mut TestAppContext) {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let (world, cx) = open_world_with_prefs(
        cx,
        vec![script("Alpha", "C:/synthetic/alpha.ps1")],
        all_usage_panels_prefs,
        fill_synthetic_usage,
    );
    world.show(cx);
    world.wait_until(cx, |palette| !palette.vm.rows.is_empty());
    world.settle(cx);
    world.draw(cx);
    let height = world.view(cx, |palette| palette.geometry.window_height);
    cx.simulate_resize(gpui::size(px(669.), px(height as f32)));
    cx.run_until_parked();
    world.draw(cx);

    let search = cx
        .debug_bounds("palette-search-bar")
        .expect("search bar paints");
    let panels = cx.debug_bounds("usage-panels").expect("usage panels paint");
    let footer = cx.debug_bounds("palette-footer").expect("footer paints");
    assert!(
        (search.size.height - px(crate::views::layout::SEARCH_HEIGHT))
            .as_f32()
            .abs()
            < 0.5,
        "divider suppression must not change the fixed search-bar height"
    );
    assert!(
        (footer.top() - panels.bottom()).as_f32().abs() < 0.5,
        "footer follows the usage panels with one divider between them"
    );
    assert!(
        (footer.bottom() - px(height as f32)).as_f32().abs() <= 1.0,
        "rendered content height must match the computed window height"
    );
}

#[gpui::test]
fn panel_visibility_changes_resize_immediately_without_stretching(cx: &mut TestAppContext) {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let (world, cx) = open_world_with_prefs(
        cx,
        vec![script("Alpha", "C:/synthetic/alpha.ps1")],
        all_usage_panels_prefs,
        fill_synthetic_usage,
    );
    world.show(cx);
    world.wait_until(cx, |palette| !palette.vm.rows.is_empty());
    world.settle(cx);
    let mut flags = FeatureFlags {
        game_mode: false,
        claude_usage: true,
        codex_usage: true,
        antigravity_usage: true,
        web_search: true,
        system_stats: true,
    };
    set_features(&world, cx, flags);
    cx.run_until_parked();
    world.draw(cx);
    let all_height = world.view(cx, |palette| palette.geometry.window_height);
    // Match the real viewport to the window height so a shrink hold would
    // visibly move or stretch the bottom sections.
    cx.simulate_resize(gpui::size(px(669.), px(all_height as f32)));
    cx.run_until_parked();
    world.draw(cx);

    for (index, selector) in PANEL_SELECTORS.iter().copied().enumerate() {
        let feature = panel_feature(index);
        let panel_before = cx
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("{selector} must paint while enabled"));
        let panels_before = cx.debug_bounds("usage-panels").expect("usage panels paint");
        let before_height = world.view(cx, |palette| palette.geometry.window_height);
        let mut panel_heights_before = Vec::new();
        for sel in PANEL_SELECTORS {
            if let Some(bounds) = cx.debug_bounds(sel) {
                panel_heights_before.push((sel, bounds.size.height));
            }
        }

        // Turning a panel off is an explicit layout change: the smaller size
        // applies in the same update, not after the 100 ms shrink hold.
        flags.set(feature, false);
        let requests_before = perf::count(Mark::ResizeRequest);
        set_features(&world, cx, flags);
        cx.run_until_parked();
        let expected_height = before_height - panel_before.size.height.as_f32().round() as i32;
        assert_eq!(
            world.view(cx, |palette| palette.geometry.window_height),
            expected_height,
            "{selector} off must apply the smaller height immediately"
        );
        assert_eq!(
            world.view(cx, confirmed_height),
            world.view(cx, |palette| physical_height(palette, expected_height)),
            "{selector} off must resize the window before waiting for any deadline"
        );
        assert!(
            !world.view(cx, |palette| palette.resize.is_holding()),
            "{selector} off must not enter a shrink hold"
        );
        assert_eq!(
            perf::count(Mark::ResizeRequest) - requests_before,
            1,
            "{selector} off must request exactly one immediate resize"
        );
        world.draw(cx);
        assert!(
            cx.debug_bounds("palette-footer-spacer").is_none(),
            "no growing spacer may appear when a panel is hidden"
        );
        let panels_after = cx.debug_bounds("usage-panels").expect("usage panels paint");
        assert!(
            (panels_after.top() - panels_before.top()).as_f32().abs() < 0.5,
            "{selector} off must not push the panels down"
        );
        assert!(
            panels_after.size.height < panels_before.size.height,
            "{selector} off must reduce the panel section height"
        );
        assert!(cx.debug_bounds(selector).is_none());
        for (sel, height_before) in &panel_heights_before {
            if let Some(bounds) = cx.debug_bounds(sel) {
                assert!(
                    bounds.size.height <= *height_before,
                    "{sel} grew after hiding {selector}: {} > {}",
                    bounds.size.height.as_f32(),
                    height_before.as_f32()
                );
            }
        }
        for _ in 0..15 {
            cx.executor().advance_clock(Duration::from_millis(8));
            cx.run_until_parked();
            world.draw(cx);
            assert_eq!(
                world.view(cx, |palette| palette.geometry.window_height),
                expected_height,
                "{selector} off must not schedule a later shrink"
            );
            assert_eq!(
                perf::count(Mark::ResizeRequest) - requests_before,
                1,
                "{selector} off must not request a delayed resize"
            );
            assert!(cx.debug_bounds("palette-footer-spacer").is_none());
            let panels = cx.debug_bounds("usage-panels").expect("usage panels paint");
            assert!(
                (panels.top() - panels_before.top()).as_f32().abs() < 0.5,
                "a later frame moved the panels after hiding {selector}"
            );
            assert!(panels.size.height <= panels_before.size.height);
        }

        // Turning it back on grows immediately as well.
        flags.set(feature, true);
        let grow_requests = perf::count(Mark::ResizeRequest);
        set_features(&world, cx, flags);
        cx.run_until_parked();
        assert_eq!(
            world.view(cx, |palette| palette.geometry.window_height),
            before_height,
            "{selector} on must grow immediately"
        );
        assert_eq!(
            world.view(cx, confirmed_height),
            world.view(cx, |palette| physical_height(palette, before_height)),
            "{selector} on must resize the window immediately"
        );
        assert_eq!(
            perf::count(Mark::ResizeRequest) - grow_requests,
            1,
            "{selector} on must request one immediate resize"
        );
        assert!(!world.view(cx, |palette| palette.resize.is_holding()));
        world.draw(cx);
        assert!(cx.debug_bounds("palette-footer-spacer").is_none());
        let panel_on = cx.debug_bounds(selector).expect("panel paints again");
        assert!(
            (panel_on.size.height - panel_before.size.height)
                .as_f32()
                .abs()
                < 0.5,
            "{selector} on must restore its own height"
        );
        let panels_on = cx.debug_bounds("usage-panels").expect("usage panels paint");
        assert!(
            (panels_on.top() - panels_before.top()).as_f32().abs() < 0.5,
            "{selector} on must not move the panel section"
        );
        assert!(
            (panels_on.size.height - panels_before.size.height)
                .as_f32()
                .abs()
                < 0.5
        );
    }
}

#[gpui::test]
fn typing_shrink_holds_without_stretching_content(cx: &mut TestAppContext) {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let names = [
        "Alpha", "Bravo", "Charlie", "Delta", "Echo", "Foxtrot", "Golf", "Hotel", "India", "Juliet",
    ];
    let scripts = names
        .iter()
        .map(|name| script(name, &format!("C:/synthetic/{name}.ps1")))
        .collect();
    let (world, cx) =
        open_world_with_prefs(cx, scripts, all_usage_panels_prefs, fill_synthetic_usage);
    world.show(cx);
    world.wait_until(cx, |palette| palette.vm.rows.len() >= names.len());
    world.settle(cx);
    world.draw(cx);
    let tall_height = world.view(cx, |palette| palette.geometry.window_height);
    cx.simulate_resize(gpui::size(px(669.), px(tall_height as f32)));
    cx.run_until_parked();
    world.draw(cx);
    let panels_before = cx.debug_bounds("usage-panels").expect("usage panels paint");

    let requests_before = perf::count(Mark::ResizeRequest);
    apply(
        &world,
        cx,
        PaletteAction::SetQuery {
            query: "Alpha".into(),
        },
    );
    cx.run_until_parked();
    let filtered_rows = world.view(cx, |palette| palette.vm.rows.len());
    assert!(filtered_rows < names.len());
    let desired_height = world.view(cx, |palette| palette.geometry.window_height);
    assert!(desired_height < tall_height);
    assert!(
        world.view(cx, |palette| palette.resize.is_holding()),
        "typing-driven shrink keeps the 100 ms hold"
    );
    assert_eq!(
        world.view(cx, confirmed_height),
        world.view(cx, |palette| physical_height(palette, tall_height)),
        "the window must stay at the held height until the deadline"
    );
    assert_eq!(perf::count(Mark::ResizeRequest), requests_before);
    world.draw(cx);

    assert!(cx.debug_bounds("palette-footer-spacer").is_none());
    let panels_hold = cx.debug_bounds("usage-panels").expect("usage panels paint");
    let viewport_height = cx.update(|window, _| window.viewport_size().height);
    assert!(
        (panels_hold.size.height - panels_before.size.height)
            .as_f32()
            .abs()
            < 0.5,
        "the hold must not stretch the panels"
    );
    assert!(
        panels_hold.top() < panels_before.top(),
        "content keeps its own height and moves up with the shorter results"
    );
    assert!(
        panels_hold.bottom() + px(FOOTER_HEIGHT) < viewport_height - px(1.),
        "the footer stays after content with plain background below it during a hold"
    );

    cx.executor().advance_clock(Duration::from_millis(100));
    cx.run_until_parked();
    assert!(!world.view(cx, |palette| palette.resize.is_holding()));
    assert_eq!(
        world.view(cx, confirmed_height),
        world.view(cx, |palette| physical_height(palette, desired_height))
    );
    assert_eq!(perf::count(Mark::ResizeRequest) - requests_before, 1);
    world.draw(cx);
    assert!(cx.debug_bounds("palette-footer-spacer").is_none());
    let panels_settled = cx.debug_bounds("usage-panels").expect("usage panels paint");
    assert!((panels_settled.top() - panels_hold.top()).as_f32().abs() < 0.5);
    assert!(
        (panels_settled.size.height - panels_before.size.height)
            .as_f32()
            .abs()
            < 0.5
    );
}

//! GPUI test-window coverage for the geometry snapshot and resize policy.

use std::time::Duration;

use commandeer_core::{
    palette::{CacheKey, PaletteAction},
    perf::{self, Mark},
};
use commandeer_windows::stats::SystemStats;
use gpui::{TestAppContext, px};

use super::support::*;
use crate::views::layout::FOOTER_HEIGHT;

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
fn footer_stays_at_bottom_during_a_shrink_hold(cx: &mut TestAppContext) {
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

    apply(
        &world,
        cx,
        PaletteAction::SetQuery {
            query: "Alpha".into(),
        },
    );
    let filtered_rows = world.view(cx, |palette| palette.vm.rows.len());
    assert!(filtered_rows < names.len());
    assert!(world.view(cx, |palette| palette.geometry.holding));
    world.draw(cx);

    let spacer = cx
        .debug_bounds("palette-footer-spacer")
        .expect("spacer paints during a hold");
    let usage = cx.debug_bounds("usage-panels").expect("usage panels paint");
    let viewport_height = cx.update(|window, _| window.viewport_size().height);
    assert!(spacer.size.height > px(0.));
    assert!((spacer.bottom() - usage.top()).as_f32().abs() < 1.0);
    assert!(spacer.bottom() > viewport_height - px(FOOTER_HEIGHT + 2.0));
    assert!(spacer.bottom() <= viewport_height - px(FOOTER_HEIGHT - 1.0));

    cx.executor().advance_clock(Duration::from_millis(100));
    cx.run_until_parked();
    world.draw(cx);
    assert!(!world.view(cx, |palette| palette.geometry.holding));
    assert!(cx.debug_bounds("palette-footer-spacer").is_none());
    let usage_settled = cx
        .debug_bounds("usage-panels")
        .expect("usage panels paint after settling");
    assert!(usage_settled.top() < usage.top());
    assert!(world.view(cx, |palette| palette.geometry.window_height) < tall_height);
}

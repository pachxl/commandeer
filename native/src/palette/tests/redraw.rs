//! Redraw-cost, icon-cache, scroll/hover gating and input-order regressions.

use std::{collections::HashSet, rc::Rc, sync::Arc};

use commandeer_core::{
    palette::{CacheKey, CommandSource, ItemPayload, PaletteAction, PaletteItem, Step, StepKind},
    perf::{self, Mark},
    ranking::HighlightSegment,
};
use commandeer_engine::{EngineEvent, ViewModel, ViewModelRow};
use commandeer_providers::{CommandAction, ProcessInfo};
use gpui::{
    Bounds, EntityInputHandler, InputPreference, Keystroke, KeystrokeEvent, Modifiers, Pixels,
    ScrollDelta, ScrollEvent, ScrollSource, TestAppContext, TouchPhase, VisualTestContext, point,
    px,
};

use super::support::*;
use crate::palette::{PaletteIntent, icons};

fn count(mark: Mark) -> u64 {
    perf::count(mark)
}

fn bounds(cx: &mut VisualTestContext, selector: &'static str) -> Bounds<Pixels> {
    cx.debug_bounds(selector)
        .unwrap_or_else(|| panic!("missing debug bounds for {selector}"))
}

fn icon_key(index: usize) -> String {
    format!("c:/synthetic/icon-{index}.exe")
}

fn icon_item(index: usize) -> PaletteItem {
    let path = icon_key(index);
    PaletteItem {
        id: format!("file:{path}").into(),
        label: format!("Icon Item {index}"),
        icon: "app".into(),
        icon_path: Some(path.clone()),
        data: ItemPayload::Text(path),
        source: Some(CommandSource::File),
        ..Default::default()
    }
}

fn icon_batch(indices: impl Iterator<Item = usize>) -> Vec<(String, Option<icons::Icon>)> {
    indices
        .map(|index| (icon_key(index), Some(icons::test_icon())))
        .collect()
}

fn process(pid: u32, name: &str) -> ProcessInfo {
    ProcessInfo {
        pid,
        name: name.to_string(),
        memory_bytes: 1024 * 1024,
        exe_path: None,
    }
}

fn process_kill_pids(vm: &ViewModel) -> Option<Vec<u32>> {
    vm.provider_results
        .iter()
        .find(|command| command.id == "process:kill:demo")
        .and_then(|command| match &command.action {
            Some(CommandAction::KillProcess { pids, .. }) => Some(pids.clone()),
            _ => None,
        })
}

fn view_rows(items: Vec<PaletteItem>) -> Arc<Vec<ViewModelRow>> {
    Arc::new(
        items
            .into_iter()
            .map(|item| ViewModelRow {
                positions: Vec::new(),
                segments: vec![HighlightSegment {
                    text: item.label.clone(),
                    matched: false,
                }],
                item,
            })
            .collect(),
    )
}

fn show_list_step(world: &World, cx: &mut VisualTestContext, id: &str, items: Vec<PaletteItem>) {
    apply(
        world,
        cx,
        PaletteAction::PushStep {
            step: Step::new(id, "List", "Search...", StepKind::List),
        },
    );
    apply(
        world,
        cx,
        PaletteAction::SetItems {
            target: CacheKey::Step(id.into()),
            items,
            preserve_selection: false,
        },
    );
    world.settle(cx);
}

fn show_grid_step(
    world: &World,
    cx: &mut VisualTestContext,
    id: &str,
    items: Vec<PaletteItem>,
    columns: u32,
) {
    apply(
        world,
        cx,
        PaletteAction::PushStep {
            step: Step::new(
                id,
                "Grid",
                "",
                StepKind::Grid {
                    columns: Some(columns),
                },
            ),
        },
    );
    apply(
        world,
        cx,
        PaletteAction::SetItems {
            target: CacheKey::Step(id.into()),
            items,
            preserve_selection: false,
        },
    );
    world.settle(cx);
}

fn apply_icon_batch(
    world: &World,
    cx: &mut VisualTestContext,
    indices: impl Iterator<Item = usize>,
) {
    let batch = icon_batch(indices);
    cx.update(|_, cx| {
        world.palette.update(cx, |palette, cx| {
            let epoch = palette.icons.session();
            assert!(palette.apply_icon_results(epoch, batch, cx));
        });
    });
}

#[gpui::test]
fn icon_completions_during_navigation_do_not_drift_selection_or_scroll(cx: &mut TestAppContext) {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let (world, cx) = open_world(cx, Vec::new());
    world.show(cx);
    show_list_step(
        &world,
        cx,
        "redraw-list-nav",
        (0..24).map(icon_item).collect(),
    );
    assert_eq!(world.view(cx, |palette| palette.vm.rows.len()), 24);

    cx.simulate_keystrokes("down down down");
    world.draw(cx);
    assert_eq!(world.view(cx, |palette| palette.state.selected_index), 3);

    let renders_before = count(Mark::RenderStart);
    let batches_before = count(Mark::IconBatch);
    for cycle in 0..5 {
        cx.simulate_keystrokes("down");
        world.draw(cx);
        let selected = world.view(cx, |palette| palette.state.selected_index);
        assert_eq!(selected, 4 + cycle);

        let scroll_before = count(Mark::Scroll);
        let adopt_before = count(Mark::Adopt);
        let rows_before = count(Mark::RowsBuilt);
        let icons_before = count(Mark::IconBatch);
        let icon_renders_before = count(Mark::RenderStart);
        apply_icon_batch(&world, cx, cycle * 10..cycle * 10 + 10);
        world.draw(cx);
        let icon_renders = count(Mark::RenderStart) - icon_renders_before;
        assert!(
            icon_renders <= 2,
            "icon batch rendered too many frames: {icon_renders}"
        );

        assert_eq!(
            world.view(cx, |palette| palette.state.selected_index),
            selected,
            "icon batch drifted the selection"
        );
        assert_eq!(
            count(Mark::Scroll),
            scroll_before,
            "icon repaint requested a scroll"
        );
        assert_eq!(count(Mark::Adopt), adopt_before);
        assert_eq!(count(Mark::RowsBuilt), rows_before);
        assert_eq!(count(Mark::IconBatch), icons_before + 1);
    }
    let renders = count(Mark::RenderStart) - renders_before;
    assert!(
        renders <= 20,
        "unexpected render count for 50 completions: {renders}"
    );
    assert_eq!(count(Mark::IconBatch) - batches_before, 5);
    assert_eq!(world.view(cx, |palette| palette.state.selected_index), 8);
}

#[gpui::test]
fn grid_icon_completions_keep_selection_and_do_not_request_scroll(cx: &mut TestAppContext) {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let (world, cx) = open_world(cx, Vec::new());
    world.show(cx);
    show_grid_step(
        &world,
        cx,
        "redraw-grid-icons",
        (0..12).map(icon_item).collect(),
        3,
    );
    cx.simulate_keystrokes("down down");
    world.draw(cx);
    assert_eq!(world.view(cx, |palette| palette.state.selected_index), 2);

    let scroll_before = count(Mark::Scroll);
    let adopt_before = count(Mark::Adopt);
    let rows_before = count(Mark::RowsBuilt);
    apply_icon_batch(&world, cx, 0..50);
    world.draw(cx);

    assert_eq!(world.view(cx, |palette| palette.state.selected_index), 2);
    assert_eq!(count(Mark::Scroll), scroll_before);
    assert_eq!(count(Mark::Adopt), adopt_before);
    assert_eq!(count(Mark::RowsBuilt), rows_before);

    // Grid scroll state is likewise untouched by an icon repaint (the grid
    // container does not currently overflow, so only the request count and
    // stable offset can be asserted).
    let offset = world.view(cx, |palette| palette.grid_scroll.offset().y);
    let scroll_before = count(Mark::Scroll);
    apply_icon_batch(&world, cx, 0..4);
    world.draw(cx);
    assert_eq!(count(Mark::Scroll), scroll_before);
    assert_eq!(
        world.view(cx, |palette| palette.grid_scroll.offset().y),
        offset
    );
}

#[gpui::test]
fn wheel_scroll_then_icon_batch_and_stats_notify_keep_offset(cx: &mut TestAppContext) {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let (world, cx) = open_world(cx, Vec::new());
    world.show(cx);
    show_list_step(
        &world,
        cx,
        "redraw-list-scroll",
        (0..40).map(icon_item).collect(),
    );

    let position = bounds(cx, "result-row-1").center();
    cx.simulate_event(ScrollEvent {
        position,
        delta: ScrollDelta::Pixels(point(px(0.), px(-120.))),
        modifiers: Modifiers::default(),
        touch_phase: TouchPhase::Moved,
        source: ScrollSource::Pointer,
    });
    world.draw(cx);
    let offset = world.view(cx, |palette| {
        palette.list_scroll.0.borrow().base_handle.offset().y
    });
    assert!(
        offset < px(0.),
        "wheel scroll did not move the list: {offset:?}"
    );

    let scroll_before = count(Mark::Scroll);
    apply_icon_batch(&world, cx, 0..6);
    world.draw(cx);
    assert_eq!(count(Mark::Scroll), scroll_before);
    assert_eq!(
        world.view(cx, |palette| palette
            .list_scroll
            .0
            .borrow()
            .base_handle
            .offset()
            .y),
        offset,
        "icon batch snapped the list back"
    );

    // A stats/usage-panel update must not snap the wheel offset either.
    cx.update(|_, cx| {
        world.palette.update(cx, |palette, cx| {
            palette.usage_panels.update(cx, |_panels, cx| cx.notify());
        });
    });
    cx.run_until_parked();
    world.draw(cx);
    assert_eq!(count(Mark::Scroll), scroll_before);
    assert_eq!(
        world.view(cx, |palette| palette
            .list_scroll
            .0
            .borrow()
            .base_handle
            .offset()
            .y),
        offset,
        "stats notify snapped the list back"
    );
}

#[gpui::test]
fn stationary_pointer_does_not_steal_keyboard_selection(cx: &mut TestAppContext) {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let (world, cx) = open_world(
        cx,
        vec![
            script("Alpha", "C:/synthetic/alpha.ps1"),
            script("Beta", "C:/synthetic/beta.ps1"),
            script("Gamma", "C:/synthetic/gamma.ps1"),
        ],
    );
    world.show(cx);
    world.wait_until(cx, |palette| palette.vm.rows.len() >= 3);
    world.draw(cx);

    let row1 = bounds(cx, "result-row-1").center();
    cx.simulate_mouse_move(row1, None, Modifiers::default());
    world.draw(cx);
    assert_eq!(world.view(cx, |palette| palette.state.selected_index), 1);

    cx.simulate_keystrokes("down");
    world.draw(cx);
    assert_eq!(world.view(cx, |palette| palette.state.selected_index), 2);

    // The same pointer position after relayout/highlight change is not a move.
    cx.simulate_mouse_move(row1, None, Modifiers::default());
    world.draw(cx);
    assert_eq!(world.view(cx, |palette| palette.state.selected_index), 2);

    // A real move (even within the same row) hovers that row.
    cx.simulate_mouse_move(row1 + point(px(1.), px(0.)), None, Modifiers::default());
    world.draw(cx);
    assert_eq!(world.view(cx, |palette| palette.state.selected_index), 1);

    // New results while the pointer stays put must not steal the selection.
    let stationary = row1 + point(px(1.), px(0.));
    cx.simulate_input("a");
    world.draw(cx);
    assert_eq!(world.view(cx, |palette| palette.state.selected_index), 0);
    cx.simulate_mouse_move(stationary, None, Modifiers::default());
    world.draw(cx);
    assert_eq!(world.view(cx, |palette| palette.state.selected_index), 0);

    // Reopening with the pointer at the same window position keeps keyboard
    // selection too.
    let stationary_after_reopen = bounds(cx, "result-row-2").center();
    cx.simulate_mouse_move(stationary_after_reopen, None, Modifiers::default());
    world.draw(cx);
    assert_eq!(world.view(cx, |palette| palette.state.selected_index), 2);
    world.intents.try_send(PaletteIntent::Toggle).unwrap();
    world.wait_until(cx, |palette| !palette.visible);
    world.intents.try_send(PaletteIntent::Toggle).unwrap();
    world.wait_until(cx, |palette| palette.visible);
    world.draw(cx);
    assert_eq!(world.view(cx, |palette| palette.state.selected_index), 0);
    cx.simulate_mouse_move(stationary_after_reopen, None, Modifiers::default());
    world.draw(cx);
    assert_eq!(world.view(cx, |palette| palette.state.selected_index), 0);

    let real_move = bounds(cx, "result-row-1").center();
    cx.simulate_mouse_move(real_move, None, Modifiers::default());
    world.draw(cx);
    assert_eq!(world.view(cx, |palette| palette.state.selected_index), 1);
}

#[gpui::test]
fn stationary_pointer_in_grid_does_not_steal_keyboard_selection(cx: &mut TestAppContext) {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let (world, cx) = open_world(cx, Vec::new());
    world.show(cx);
    show_grid_step(
        &world,
        cx,
        "redraw-grid-hover",
        (0..4).map(icon_item).collect(),
        2,
    );
    let cell1 = bounds(cx, "result-grid-cell-1").center();
    cx.simulate_mouse_move(cell1, None, Modifiers::default());
    world.draw(cx);
    assert_eq!(world.view(cx, |palette| palette.state.selected_index), 1);
    cx.simulate_keystrokes("down");
    world.draw(cx);
    assert_eq!(world.view(cx, |palette| palette.state.selected_index), 2);
    cx.simulate_mouse_move(cell1, None, Modifiers::default());
    world.draw(cx);
    assert_eq!(world.view(cx, |palette| palette.state.selected_index), 2);
    cx.simulate_mouse_move(cell1 + point(px(1.), px(0.)), None, Modifiers::default());
    world.draw(cx);
    assert_eq!(world.view(cx, |palette| palette.state.selected_index), 1);
}

#[gpui::test]
fn click_without_prior_pointer_movement_runs_painted_row(cx: &mut TestAppContext) {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let (world, cx) = open_world(
        cx,
        vec![
            script("Alpha", "C:/synthetic/alpha.ps1"),
            script("Beta", "C:/synthetic/beta.ps1"),
        ],
    );
    world.show(cx);
    world.wait_until(cx, |palette| palette.vm.rows.len() >= 2);
    world.draw(cx);
    let row1 = bounds(cx, "result-row-1").center();
    cx.simulate_click(row1, Modifiers::default());
    world.wait_until(cx, |_| !world.scripts.runs.lock().unwrap().is_empty());
    cx.run_until_parked();
    assert_eq!(
        world.scripts.runs.lock().unwrap().as_slice(),
        ["C:/synthetic/beta.ps1"]
    );
}

#[gpui::test]
fn caret_blink_and_selection_notify_do_no_engine_work(cx: &mut TestAppContext) {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let (world, cx) = open_world(
        cx,
        vec![
            script("Alpha", "C:/synthetic/alpha.ps1"),
            script("Beta", "C:/synthetic/beta.ps1"),
        ],
    );
    world.show(cx);
    world.wait_until(cx, |palette| palette.vm.rows.len() >= 2);
    world.draw(cx);
    cx.simulate_input("alp");
    world.draw(cx);
    assert_eq!(world.view(cx, |palette| palette.state.query.clone()), "alp");

    let before = (
        count(Mark::RankStart),
        count(Mark::RowsBuilt),
        count(Mark::Adopt),
        count(Mark::Scroll),
        count(Mark::IconBatch),
    );
    cx.update(|window, cx| {
        world.palette.update(cx, |palette, cx| {
            palette.input.update(cx, |input, cx| {
                input.set_selected_text_range(0..0, window, cx);
            });
        });
    });
    cx.update(|_, cx| {
        world.palette.update(cx, |palette, cx| {
            palette.input.update(cx, |_input, cx| cx.notify());
        });
    });
    cx.run_until_parked();
    let after = (
        count(Mark::RankStart),
        count(Mark::RowsBuilt),
        count(Mark::Adopt),
        count(Mark::Scroll),
        count(Mark::IconBatch),
    );
    assert_eq!(after.0, before.0, "caret notify ranked");
    assert_eq!(after.1, before.1, "caret notify rebuilt rows");
    assert_eq!(after.2, before.2, "caret notify adopted a view model");
    assert_eq!(after.3, before.3, "caret notify requested scroll");
    assert_eq!(after.4, before.4, "caret notify changed icons");
    assert_eq!(world.view(cx, |palette| palette.state.query.clone()), "alp");
}

#[test]
fn icon_map_is_reused_until_rows_or_icons_change() {
    let rows = view_rows(vec![icon_item(0), icon_item(1)]);
    let mut loader = icons::IconLoader::new(false);
    let first = loader.icon_map(&rows);
    let second = loader.icon_map(&rows);
    assert!(Rc::ptr_eq(&first, &second));

    loader.insert(&icon_key(1), Some(icons::test_icon()));
    let third = loader.icon_map(&rows);
    assert!(!Rc::ptr_eq(&second, &third));
    assert!(third.contains_key("file:c:/synthetic/icon-1.exe"));
    let fourth = loader.icon_map(&rows);
    assert!(Rc::ptr_eq(&third, &fourth));

    // A new Arc with identical rows and no icon change still reuses the map.
    let cloned_rows = Arc::new(rows.as_ref().clone());
    let fifth = loader.icon_map(&cloned_rows);
    assert!(Rc::ptr_eq(&third, &fifth));
}

#[test]
fn icon_cache_eviction_keeps_visible_icons_and_drops_failures_first() {
    let rows = view_rows(vec![icon_item(0), icon_item(1)]);
    let mut loader = icons::IconLoader::new(false);
    let _ = loader.icon_map(&rows);
    loader.insert(&icon_key(0), Some(icons::test_icon()));
    loader.insert(&icon_key(1), Some(icons::test_icon()));
    for index in 0..500 {
        loader.insert(&format!("c:/failed-{index}.exe"), None);
    }
    for index in 0..20 {
        loader.insert(&format!("c:/success-{index}.exe"), Some(icons::test_icon()));
    }
    assert!(loader.cache_contains_icon(&icon_key(0)));
    assert!(loader.cache_contains_icon(&icon_key(1)));
    for index in 0..20 {
        assert!(
            loader.cache_contains_icon(&format!("c:/success-{index}.exe")),
            "successful icon {index} was evicted for failures"
        );
    }
    assert!(!loader.cache_contains_icon("c:/failed-0.exe"));
    assert!(loader.cache_len() <= 512);

    for index in 20..120 {
        loader.insert(&format!("c:/success-{index}.exe"), Some(icons::test_icon()));
    }
    assert!(loader.cache_contains_icon(&icon_key(0)));
    assert!(loader.cache_contains_icon(&icon_key(1)));
    assert!(loader.cache_contains_icon("c:/success-119.exe"));
    assert!(!loader.cache_contains_icon("c:/failed-0.exe"));
    assert!(loader.cache_len() <= 512);
}

#[test]
fn icon_requests_are_priority_deduplicated_and_bounded() {
    let mut items: Vec<PaletteItem> = (0..30).map(icon_item).collect();
    items[10].icon_path = Some(icon_key(3));
    let rows = view_rows(items);
    let mut loader = icons::IconLoader::new(true);
    let order: Vec<usize> = std::iter::once(7).chain(0..30).collect();

    let jobs = loader.take_jobs(&rows, &order);
    assert_eq!(jobs.len(), 16);
    assert_eq!(jobs[0].key(), icon_key(7));
    let keys: HashSet<&str> = jobs.iter().map(|job| job.key()).collect();
    assert_eq!(
        keys.len(),
        jobs.len(),
        "duplicate keys were requested twice"
    );
    assert_eq!(
        jobs.iter().filter(|job| job.key() == icon_key(3)).count(),
        1
    );
    assert!(loader.take_jobs(&rows, &order).is_empty());

    loader.insert(jobs[0].key(), Some(icons::test_icon()));
    let next = loader.take_jobs(&rows, &order);
    assert_eq!(next.len(), 1);
    assert!(!keys.contains(next[0].key()));
    assert!(loader.cache_contains_icon(&icon_key(7)));
}

#[gpui::test]
fn stale_icon_results_after_hide_are_dropped(cx: &mut TestAppContext) {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let (world, cx) = open_world(cx, Vec::new());
    world.show(cx);
    show_list_step(
        &world,
        cx,
        "redraw-stale-icons",
        (0..4).map(icon_item).collect(),
    );
    let epoch = world.view(cx, |palette| palette.icons.session());
    let stale_before = count(Mark::StaleDrop);
    let batch_before = count(Mark::IconBatch);

    world.intents.try_send(PaletteIntent::Toggle).unwrap();
    world.wait_until(cx, |palette| !palette.visible);
    let batch = icon_batch(0..4);
    cx.update(|_, cx| {
        world.palette.update(cx, |palette, cx| {
            assert!(!palette.apply_icon_results(epoch, batch, cx));
        });
    });
    // One drained batch is one stale-drop event carrying its count.
    assert_eq!(count(Mark::StaleDrop) - stale_before, 1);
    assert_eq!(count(Mark::IconBatch), batch_before);
    assert!(!world.view(cx, |palette| {
        palette.icons.cache_contains_icon(&icon_key(0))
    }));
}

#[gpui::test]
fn obsolete_icon_batch_is_cached_without_notify_or_repaint(cx: &mut TestAppContext) {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let (world, cx) = open_world(cx, Vec::new());
    world.show(cx);
    let mut items: Vec<PaletteItem> = (0..4).map(icon_item).collect();
    items[0].label = "Old Zero".into();
    items[1].label = "Old One".into();
    items[2].label = "New Two".into();
    items[3].label = "New Three".into();
    show_list_step(&world, cx, "redraw-obsolete-icons", items);
    let epoch = world.view(cx, |palette| palette.icons.session());

    apply(
        &world,
        cx,
        PaletteAction::SetQuery {
            query: "old".into(),
        },
    );
    world.draw(cx);
    world.settle(cx);
    assert_eq!(
        world.view(cx, |palette| palette
            .vm
            .rows
            .iter()
            .map(|row| row.item.id.as_str().to_owned())
            .collect::<Vec<_>>()),
        [
            "file:c:/synthetic/icon-0.exe",
            "file:c:/synthetic/icon-1.exe"
        ]
    );

    let notifications = Rc::new(std::cell::Cell::new(0usize));
    let counter = Rc::clone(&notifications);
    cx.update(|_, cx| {
        cx.observe(&world.palette, move |_, _| {
            counter.set(counter.get() + 1);
        })
        .detach();
    });
    let renders_before = count(Mark::RenderStart);
    let batch = icon_batch(2..4);
    cx.update(|_, cx| {
        world.palette.update(cx, |palette, cx| {
            assert!(palette.apply_icon_results(epoch, batch, cx));
        });
    });
    cx.run_until_parked();
    assert_eq!(notifications.get(), 0, "obsolete icon batch notified");
    assert_eq!(
        count(Mark::RenderStart),
        renders_before,
        "obsolete icon batch rendered"
    );
    assert!(world.view(cx, |palette| {
        palette.icons.cache_contains_icon(&icon_key(2))
            && palette.icons.cache_contains_icon(&icon_key(3))
    }));

    apply(
        &world,
        cx,
        PaletteAction::SetQuery {
            query: "new".into(),
        },
    );
    world.draw(cx);
    let icons: Vec<bool> = cx.update(|_, cx| {
        world.palette.update(cx, |palette, _| {
            let rows = Arc::clone(&palette.vm.rows);
            let map = palette.icons.icon_map(&rows);
            rows.iter()
                .map(|row| map.contains_key(row.item.id.as_str()))
                .collect()
        })
    });
    assert_eq!(icons, [true, true]);
}

#[test]
fn icon_result_cache_is_quiet_for_other_rows_and_prevents_new_jobs() {
    let old_rows = view_rows(vec![icon_item(0), icon_item(1)]);
    let new_rows = view_rows(vec![icon_item(2), icon_item(3)]);
    let mut loader = icons::IconLoader::new(true);
    let old_order = vec![0, 1];
    let _ = loader.icon_map(&old_rows);
    assert_eq!(loader.take_jobs(&old_rows, &old_order).len(), 2);

    let _ = loader.icon_map(&new_rows);
    let new_map_before = loader.icon_map(&new_rows);
    assert!(!loader.cache_result(&icon_key(0), Some(icons::test_icon())));
    assert!(!loader.cache_result(&icon_key(1), Some(icons::test_icon())));
    let new_map_after = loader.icon_map(&new_rows);
    assert!(
        Rc::ptr_eq(&new_map_before, &new_map_after),
        "caching icons for other rows invalidated the icon map"
    );

    let old_map = loader.icon_map(&old_rows);
    assert!(old_map.contains_key("file:c:/synthetic/icon-0.exe"));
    assert!(old_map.contains_key("file:c:/synthetic/icon-1.exe"));
    assert!(
        loader.take_jobs(&old_rows, &old_order).is_empty(),
        "cached icons were requested again"
    );
}

#[gpui::test]
fn identical_provider_refresh_and_same_query_do_not_adopt_or_repaint(cx: &mut TestAppContext) {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let (world, cx) = open_world(cx, Vec::new());
    world.processes.set(vec![process(1, "demo")]);
    world.show(cx);
    cx.simulate_input("kill demo");
    world.wait_until(cx, |palette| {
        process_kill_pids(&palette.vm) == Some(vec![1]) && !palette.vm.rows.is_empty()
    });
    world.settle(cx);
    world.draw(cx);

    let notifications = Rc::new(std::cell::Cell::new(0usize));
    let counter = Rc::clone(&notifications);
    cx.update(|_, cx| {
        cx.observe(&world.palette, move |_, _| {
            counter.set(counter.get() + 1);
        })
        .detach();
    });

    // An identical provider refresh must reuse the published results snapshot.
    let results_before = world.view(cx, |palette| Arc::clone(&palette.vm.provider_results));
    let before = (count(Mark::Adopt), count(Mark::RenderStart));
    cx.update(|window, cx| {
        world.palette.update(cx, |palette, cx| {
            palette.on_engine_event(
                EngineEvent::Action(PaletteAction::RefreshProviderSearch),
                window,
                cx,
            );
        });
    });
    cx.run_until_parked();
    assert_eq!(count(Mark::Adopt), before.0, "identical refresh adopted");
    assert_eq!(
        count(Mark::RenderStart),
        before.1,
        "identical refresh repainted"
    );
    assert_eq!(notifications.get(), 0, "identical refresh notified");
    assert!(Arc::ptr_eq(
        &results_before,
        &world.view(cx, |palette| Arc::clone(&palette.vm.provider_results))
    ));

    // Re-running the search for the same query from a scratch state also has
    // identical results and must not replace the Arc or repaint the palette.
    let same_query_before = (count(Mark::Adopt), count(Mark::RenderStart));
    cx.update(|window, cx| {
        world.palette.update(cx, |palette, cx| {
            let mut scratch = commandeer_core::palette::initial_state();
            let _ = palette.engine.apply_action(
                &mut scratch,
                PaletteAction::SetQuery {
                    query: "kill demo".into(),
                },
            );
            let vm = palette.engine.view_model(&palette.state);
            palette.adopt_async_vm(vm, window, cx);
        });
    });
    cx.run_until_parked();
    assert_eq!(
        count(Mark::Adopt),
        same_query_before.0,
        "same query adopted"
    );
    assert_eq!(
        count(Mark::RenderStart),
        same_query_before.1,
        "same query repainted"
    );
    assert_eq!(notifications.get(), 0, "same query notified");

    // Clearing the query empties provider results once; further observes while
    // already empty reuse that Arc and do not repaint.
    apply(
        &world,
        cx,
        PaletteAction::SetQuery {
            query: String::new(),
        },
    );
    world.settle(cx);
    world.draw(cx);
    let empty_results = world.view(cx, |palette| Arc::clone(&palette.vm.provider_results));
    assert!(empty_results.is_empty());
    let cleared_before = (count(Mark::Adopt), count(Mark::RenderStart));
    notifications.set(0);
    cx.update(|window, cx| {
        world.palette.update(cx, |palette, cx| {
            let vm = palette.engine.observe(&palette.state);
            palette.adopt_async_vm(vm, window, cx);
        });
    });
    cx.run_until_parked();
    assert_eq!(count(Mark::Adopt), cleared_before.0, "empty clear adopted");
    assert_eq!(
        count(Mark::RenderStart),
        cleared_before.1,
        "empty clear repainted"
    );
    assert_eq!(notifications.get(), 0, "empty clear notified");
    assert!(Arc::ptr_eq(
        &empty_results,
        &world.view(cx, |palette| Arc::clone(&palette.vm.provider_results))
    ));
}

#[gpui::test]
fn equal_async_view_model_does_not_repaint(cx: &mut TestAppContext) {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let (world, cx) = open_world(cx, Vec::new());
    world.show(cx);
    show_list_step(
        &world,
        cx,
        "redraw-equal-vm",
        (0..6).map(icon_item).collect(),
    );
    world.draw(cx);
    let vm = world.view(cx, |palette| (*palette.vm).clone());
    let before = (
        count(Mark::Adopt),
        count(Mark::Layout),
        count(Mark::RenderStart),
    );
    cx.update(|window, cx| {
        world.palette.update(cx, |palette, cx| {
            palette.adopt_async_vm(vm, window, cx);
        });
    });
    cx.run_until_parked();
    assert_eq!(count(Mark::Adopt), before.0);
    assert_eq!(count(Mark::Layout), before.1);
    assert_eq!(count(Mark::RenderStart), before.2);
}

#[gpui::test]
fn equal_view_model_is_still_adopted_when_the_step_or_query_changed(cx: &mut TestAppContext) {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let (world, cx) = open_world(cx, Vec::new());
    world.show(cx);
    show_list_step(&world, cx, "redraw-step", (0..3).map(icon_item).collect());
    world.draw(cx);
    let shows = |cx: &mut VisualTestContext| {
        cx.update(|_, cx| {
            let palette = world.palette.read(cx);
            palette.already_shows(&palette.vm, cx)
        })
    };
    assert!(shows(cx));

    // The engine replaced the query, but the input still holds the old text.
    let query = cx.update(|_, cx| {
        world.palette.update(cx, |palette, _| {
            std::mem::replace(&mut palette.state.query, "replaced".into())
        })
    });
    assert!(!shows(cx));
    cx.update(|_, cx| {
        world
            .palette
            .update(cx, |palette, _| palette.state.query = query);
    });
    assert!(shows(cx));

    // Same id and look, but a new instance of the step.
    cx.update(|_, cx| {
        world.palette.update(cx, |palette, _| {
            let mut state = palette.state.clone();
            for action in [
                PaletteAction::PopStep,
                PaletteAction::PushStep {
                    step: Step::new("redraw-step", "List", "Search...", StepKind::List),
                },
            ] {
                let _ = palette.engine.apply_action(&mut state, action);
            }
            palette.state = state;
        });
    });
    assert!(!shows(cx));
}

#[gpui::test]
fn fast_typing_before_open_keeps_every_character_once(cx: &mut TestAppContext) {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let (world, cx) = open_world(
        cx,
        vec![
            script("Alpha", "C:/synthetic/alpha.ps1"),
            script("Beta", "C:/synthetic/beta.ps1"),
        ],
    );
    world.wait_until(cx, |palette| {
        palette
            .engine
            .catalog()
            .find("script:C:/synthetic/alpha.ps1")
            .is_some()
    });
    cx.update(|window, cx| {
        world.palette.update(cx, |palette, cx| {
            for ch in ["a", "l", "p"] {
                palette.input.update(cx, |input, cx| {
                    input.replace_text_in_range(None, ch, window, cx);
                });
            }
        });
    });
    assert!(!world.view(cx, |palette| palette.visible));
    world.intents.try_send(PaletteIntent::Toggle).unwrap();
    world.wait_until(cx, |palette| {
        palette.visible && palette.state.query == "alp"
    });
    world.draw(cx);
    let input_query = cx.read(|app| world.palette.read(app).input.read(app).query().to_owned());
    assert_eq!(input_query, "alp");
    assert_eq!(world.view(cx, |palette| palette.state.query.clone()), "alp");
    assert_eq!(
        world.view(cx, |palette| palette
            .vm
            .rows
            .first()
            .map(|row| row.item.label.clone())),
        Some("Alpha".to_owned())
    );

    cx.simulate_input("z");
    world.draw(cx);
    assert_eq!(
        world.view(cx, |palette| palette.state.query.clone()),
        "alpz"
    );
}

#[gpui::test]
fn catalog_event_before_open_keeps_text_typed_early(cx: &mut TestAppContext) {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let (world, cx) = open_world(cx, vec![script("Alpha", "C:/synthetic/alpha.ps1")]);
    cx.update(|window, cx| {
        world.palette.update(cx, |palette, cx| {
            palette.input.update(cx, |input, cx| {
                input.replace_text_in_range(None, "alp", window, cx);
            });
            // A catalog refresh lands before the deferred Toggle runs.
            palette.sync_ui(window, cx);
        });
    });
    world.intents.try_send(PaletteIntent::Toggle).unwrap();
    world.wait_until(cx, |palette| {
        palette.visible && palette.state.query == "alp"
    });
    world.draw(cx);
    assert_eq!(world.view(cx, |palette| palette.state.query.clone()), "alp");
    let input_query = cx.read(|app| world.palette.read(app).input.read(app).query().to_owned());
    assert_eq!(input_query, "alp");
}

#[gpui::test]
fn previous_session_text_never_leaks_into_next(cx: &mut TestAppContext) {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let (world, cx) = open_world(
        cx,
        vec![
            script("Alpha", "C:/synthetic/alpha.ps1"),
            script("Beta", "C:/synthetic/beta.ps1"),
        ],
    );
    world.show(cx);
    world.wait_until(cx, |palette| palette.vm.rows.len() >= 2);
    world.draw(cx);
    cx.simulate_input("old");
    world.draw(cx);
    assert_eq!(world.view(cx, |palette| palette.state.query.clone()), "old");

    world.intents.try_send(PaletteIntent::Toggle).unwrap();
    world.wait_until(cx, |palette| !palette.visible);
    let input_query = cx.read(|app| world.palette.read(app).input.read(app).query().to_owned());
    assert_eq!(input_query, "");
    assert_eq!(world.view(cx, |palette| palette.state.query.clone()), "");

    // Text typed while hidden before the deferred Toggle is adopted.
    cx.update(|window, cx| {
        world.palette.update(cx, |palette, cx| {
            palette.input.update(cx, |input, cx| {
                input.replace_text_in_range(None, "x", window, cx);
            });
        });
    });
    assert!(!world.view(cx, |palette| palette.visible));
    world.intents.try_send(PaletteIntent::Toggle).unwrap();
    world.wait_until(cx, |palette| palette.visible && palette.state.query == "x");
    world.draw(cx);
    let input_query = cx.read(|app| world.palette.read(app).input.read(app).query().to_owned());
    assert_eq!(input_query, "x");
    assert_eq!(world.view(cx, |palette| palette.state.query.clone()), "x");

    cx.simulate_input("new");
    world.draw(cx);
    assert_eq!(
        world.view(cx, |palette| palette.state.query.clone()),
        "xnew"
    );
}

#[gpui::test]
fn enter_immediately_after_typing_runs_newest_query_once(cx: &mut TestAppContext) {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let (world, cx) = open_world(
        cx,
        vec![
            script("Alpha", "C:/synthetic/alpha.ps1"),
            script("Beta", "C:/synthetic/beta.ps1"),
        ],
    );
    world.show(cx);
    world.wait_until(cx, |palette| palette.vm.rows.len() >= 2);
    world.draw(cx);

    cx.simulate_input("beta");
    cx.simulate_keystrokes("enter");
    world.wait_until(cx, |_| !world.scripts.runs.lock().unwrap().is_empty());
    cx.run_until_parked();
    assert_eq!(
        world.scripts.runs.lock().unwrap().as_slice(),
        ["C:/synthetic/beta.ps1"]
    );
}

#[gpui::test]
fn enter_before_input_observer_runs_uses_the_newest_text(cx: &mut TestAppContext) {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let (world, cx) = open_world(
        cx,
        vec![
            script("Alpha", "C:/synthetic/alpha.ps1"),
            script("Beta", "C:/synthetic/beta.ps1"),
        ],
    );
    world.show(cx);
    world.wait_until(cx, |palette| palette.vm.rows.len() >= 2);
    world.draw(cx);

    cx.update(|window, cx| {
        world.palette.update(cx, |palette, cx| {
            palette.input.update(cx, |input, cx| {
                input.replace_text_in_range(None, "beta", window, cx);
            });
            let event = KeystrokeEvent {
                keystroke: Keystroke::parse("enter").unwrap(),
                input_preference: InputPreference::KeyBindings,
                action: None,
                context_stack: Vec::new(),
            };
            assert!(palette.on_keystroke(&event, window, cx));
        });
    });
    world.wait_until(cx, |_| !world.scripts.runs.lock().unwrap().is_empty());
    cx.run_until_parked();
    assert_eq!(
        world.scripts.runs.lock().unwrap().as_slice(),
        ["C:/synthetic/beta.ps1"]
    );
}

#[gpui::test]
fn navigation_and_enter_in_same_frame_runs_arrow_selected_row(cx: &mut TestAppContext) {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let (world, cx) = open_world(
        cx,
        vec![
            script("Alpha", "C:/synthetic/alpha.ps1"),
            script("Beta", "C:/synthetic/beta.ps1"),
        ],
    );
    world.show(cx);
    world.wait_until(cx, |palette| palette.vm.rows.len() >= 2);
    world.draw(cx);

    cx.simulate_keystrokes("down enter");
    world.wait_until(cx, |_| !world.scripts.runs.lock().unwrap().is_empty());
    cx.run_until_parked();
    assert_eq!(
        world.scripts.runs.lock().unwrap().as_slice(),
        ["C:/synthetic/beta.ps1"]
    );
}

#[gpui::test]
fn repeated_enter_while_pending_runs_command_once(cx: &mut TestAppContext) {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let (world, cx) = open_world(
        cx,
        vec![
            script("Alpha", "C:/synthetic/alpha.ps1"),
            script("Beta", "C:/synthetic/beta.ps1"),
        ],
    );
    world.show(cx);
    world.wait_until(cx, |palette| palette.vm.rows.len() >= 2);
    world.draw(cx);

    cx.simulate_keystrokes("enter enter");
    world.wait_until(cx, |_| !world.scripts.runs.lock().unwrap().is_empty());
    cx.run_until_parked();
    assert_eq!(
        world.scripts.runs.lock().unwrap().as_slice(),
        ["C:/synthetic/alpha.ps1"]
    );
}

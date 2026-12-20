//! Open sequencing, paint requests and pointer seeding regressions.

use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use commandeer_core::{
    palette::{PaletteItem, SETTINGS_COMMAND_ID},
    perf::{self, Mark},
};
use commandeer_providers::FeatureFlags;
use commandeer_runtime::focus::AutoHidePolicy;
use commandeer_usage::{
    AntigravityGroup, AntigravityLimit, AntigravityUsage, ClaudeLimit, ClaudeUsage, CodexCredits,
    CodexRateLimit, CodexRateLimitWindow, CodexUsage,
};
use commandeer_windows::stats::SystemStats;
use gpui::{
    EntityInputHandler, Modifiers, Pixels, Point, TestAppContext, VisualTestContext, point, px,
};

use super::support::*;
use crate::{
    palette::{
        PaletteIntent,
        detail::{self, DetailLoader},
        open::{NativeOpen, OpenRoute, PrepareOutcome},
        sync::DETAIL_PRELOAD_BUDGET,
    },
    shell::Foreground,
    views::layout::{RESULT_ROW_HEIGHT, SEARCH_HEIGHT},
};

#[derive(Clone, Debug, PartialEq, Eq)]
enum Call {
    Capture,
    Prepare { layouts: u64, shows: u64 },
    Cursor,
    Reveal { layouts: u64, shows: u64 },
    Focus,
    FocusFailed,
    Rollback { restore: bool },
    Hide { restore: bool },
}

struct FakeOpen {
    calls: Mutex<Vec<Call>>,
    visible: AtomicBool,
    foreground: AtomicBool,
    fail_focus: AtomicBool,
    previous: Mutex<Option<Foreground>>,
    seed: Mutex<Option<Point<Pixels>>>,
}

impl FakeOpen {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            calls: Mutex::new(Vec::new()),
            visible: AtomicBool::new(false),
            foreground: AtomicBool::new(false),
            fail_focus: AtomicBool::new(false),
            previous: Mutex::new(None),
            seed: Mutex::new(None),
        })
    }

    fn log(&self, call: Call) {
        self.calls.lock().unwrap().push(call);
    }

    fn calls(&self) -> Vec<Call> {
        self.calls.lock().unwrap().clone()
    }

    fn set_seed(&self, point: Point<Pixels>) {
        *self.seed.lock().unwrap() = Some(point);
    }

    fn set_previous(&self, previous: Option<Foreground>) {
        *self.previous.lock().unwrap() = previous;
    }

    fn reveals(&self) -> usize {
        self.calls()
            .iter()
            .filter(|call| matches!(call, Call::Reveal { .. }))
            .count()
    }
}

impl NativeOpen for FakeOpen {
    fn capture_foreground(&self) -> Option<Foreground> {
        self.log(Call::Capture);
        self.previous.lock().unwrap().take()
    }

    fn prepare_show(&self, _: isize, _: i32, _: f64) -> anyhow::Result<()> {
        self.log(Call::Prepare {
            layouts: perf::count(Mark::Layout),
            shows: perf::count(Mark::Show),
        });
        Ok(())
    }

    fn cursor_window_position(&self, _: isize) -> Option<Point<Pixels>> {
        self.log(Call::Cursor);
        *self.seed.lock().unwrap()
    }

    fn reveal(&self, _: isize) -> anyhow::Result<()> {
        self.log(Call::Reveal {
            layouts: perf::count(Mark::Layout),
            shows: perf::count(Mark::Show),
        });
        self.visible.store(true, Ordering::SeqCst);
        Ok(())
    }

    fn focus(&self, _: isize) -> anyhow::Result<()> {
        if self.fail_focus.load(Ordering::SeqCst) {
            self.log(Call::FocusFailed);
            anyhow::bail!("foreground denied");
        }
        self.log(Call::Focus);
        self.foreground.store(true, Ordering::SeqCst);
        Ok(())
    }

    fn rollback(&self, _: isize, previous: Option<Foreground>) {
        self.log(Call::Rollback {
            restore: previous.is_some(),
        });
        self.visible.store(false, Ordering::SeqCst);
        self.foreground.store(false, Ordering::SeqCst);
    }

    fn hide(&self, _: isize, restore_previous: Option<Foreground>) {
        self.log(Call::Hide {
            restore: restore_previous.is_some(),
        });
        self.visible.store(false, Ordering::SeqCst);
        self.foreground.store(false, Ordering::SeqCst);
    }

    fn is_visible(&self, _: isize) -> bool {
        self.visible.load(Ordering::SeqCst)
    }

    fn is_foreground(&self, _: isize) -> bool {
        self.foreground.load(Ordering::SeqCst)
    }
}

fn open_world_with_fake<'a>(
    cx: &'a mut TestAppContext,
    scripts_list: Vec<commandeer_services::ScriptInfo>,
    fake: &Arc<FakeOpen>,
    configure: impl FnOnce(&mut crate::palette::PaletteInit),
) -> (World, &'a mut VisualTestContext) {
    let native = Arc::clone(fake) as Arc<dyn NativeOpen>;
    open_world_with(cx, scripts_list, move |init| {
        init.native_open = Some(native);
        configure(init);
    })
}

fn index_of(calls: &[Call], predicate: impl Fn(&Call) -> bool, name: &str) -> usize {
    calls
        .iter()
        .position(predicate)
        .unwrap_or_else(|| panic!("missing {name} in {calls:?}"))
}

fn assert_open_sequence(calls: &[Call], expect_capture: bool) {
    let prepare = index_of(calls, |c| matches!(c, Call::Prepare { .. }), "prepare");
    if expect_capture {
        let capture = index_of(calls, |c| matches!(c, Call::Capture), "capture");
        assert!(capture < prepare, "capture must precede prepare: {calls:?}");
    }
    let cursor = index_of(calls, |c| matches!(c, Call::Cursor), "cursor");
    let reveal = index_of(calls, |c| matches!(c, Call::Reveal { .. }), "reveal");
    let focus = index_of(calls, |c| matches!(c, Call::Focus), "focus");
    assert!(prepare < cursor, "prepare must precede seed: {calls:?}");
    assert!(cursor < reveal, "seed must precede reveal: {calls:?}");
    assert!(reveal < focus, "reveal must precede focus: {calls:?}");
}

fn run_intent_route(cx: &mut TestAppContext, intent: PaletteIntent, expect_capture: bool) {
    let fake = FakeOpen::new();
    let (world, cx) = open_world_with_fake(
        cx,
        vec![script("Alpha", "C:/synthetic/alpha.ps1")],
        &fake,
        |_| {},
    );
    let resting = cx.update(|window, _| window.mouse_position());
    fake.set_seed(resting);
    let layouts_before = perf::count(Mark::Layout);
    let shows_before = perf::count(Mark::Show);
    world.intents.try_send(intent).unwrap();
    world.wait_until(cx, |palette| {
        palette.visible && palette.opening.is_none() && fake.reveals() > 0
    });
    let calls = fake.calls();
    assert_open_sequence(&calls, expect_capture);
    let (prepare_layouts, reveal_layouts, reveal_shows) =
        calls.iter().fold((0, 0, 0), |acc, call| match *call {
            Call::Prepare { layouts, .. } => (layouts, acc.1, acc.2),
            Call::Reveal { layouts, shows } => (acc.0, layouts, shows),
            _ => acc,
        });
    assert!(prepare_layouts > layouts_before);
    assert!(reveal_layouts > layouts_before);
    assert!(reveal_shows > shows_before);
    assert_eq!(
        world.view(cx, |palette| palette.redraw.last_pointer),
        Some(resting)
    );
    assert_eq!(world.view(cx, |palette| palette.catalog_refresh_calls), 1);
    cx.update(|window, cx| {
        world
            .palette
            .update(cx, |palette, cx| palette.hide_palette(window, cx, false));
    });
}

#[gpui::test]
fn toggle_intent_prepares_before_reveal(cx: &mut TestAppContext) {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    run_intent_route(cx, PaletteIntent::Toggle, true);
}

#[gpui::test]
fn open_intent_prepares_before_reveal(cx: &mut TestAppContext) {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    run_intent_route(cx, PaletteIntent::Open, true);
}

#[gpui::test]
fn navigate_intent_prepares_before_reveal(cx: &mut TestAppContext) {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    run_intent_route(
        cx,
        PaletteIntent::NavigateCommand(SETTINGS_COMMAND_ID.into()),
        true,
    );
}

#[gpui::test]
fn command_hotkey_intent_prepares_before_reveal(cx: &mut TestAppContext) {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    run_intent_route(
        cx,
        PaletteIntent::CommandHotkey(SETTINGS_COMMAND_ID.into()),
        true,
    );
}

#[gpui::test]
fn hotkey_bridge_prepares_then_reveals_and_double_press_toggles(cx: &mut TestAppContext) {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let fake = FakeOpen::new();
    let (world, cx) = open_world_with_fake(
        cx,
        vec![script("Alpha", "C:/synthetic/alpha.ps1")],
        &fake,
        |_| {},
    );
    let resting = cx.update(|window, _| window.mouse_position());
    fake.set_seed(resting);
    let runtime = world.view(cx, |palette| Arc::clone(&palette.runtime));
    let layouts_before = perf::count(Mark::Layout);
    assert!(runtime.try_hotkey_toggle());
    assert!(world.view(cx, |palette| {
        palette.visible && palette.opening.is_none()
    }));
    let calls = fake.calls();
    assert_open_sequence(&calls, true);
    let reveal = calls
        .iter()
        .find_map(|call| match call {
            Call::Reveal { layouts, shows } => Some((*layouts, *shows)),
            _ => None,
        })
        .unwrap();
    assert!(reveal.0 > layouts_before);
    assert!(reveal.1 > 0);
    assert_eq!(
        world.view(cx, |palette| palette.redraw.last_pointer),
        Some(resting)
    );
    assert_eq!(world.view(cx, |palette| palette.catalog_refresh_calls), 1);

    assert!(runtime.try_hotkey_toggle());
    assert!(!world.view(cx, |palette| palette.visible));
    let calls = fake.calls();
    assert!(calls.iter().any(|call| matches!(call, Call::Hide { .. })));
    assert_eq!(fake.reveals(), 1);
}

#[gpui::test]
fn hotkey_bridge_off_thread_call_falls_back_and_shutdown_removes_it(cx: &mut TestAppContext) {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<crate::palette::open::HotkeyBridge>();

    let fake = FakeOpen::new();
    let (world, cx) = open_world_with_fake(cx, Vec::new(), &fake, |_| {});
    fake.set_seed(cx.update(|window, _| window.mouse_position()));
    let runtime = world.view(cx, |palette| Arc::clone(&palette.runtime));

    let worker_runtime = Arc::clone(&runtime);
    let off_thread = std::thread::spawn(move || worker_runtime.try_hotkey_toggle())
        .join()
        .unwrap();
    assert!(!off_thread, "off-thread hotkey route must fall back");
    assert!(!world.view(cx, |palette| palette.visible));
    assert_eq!(fake.reveals(), 0);

    assert!(runtime.try_hotkey_toggle());
    assert!(world.view(cx, |palette| palette.visible));
    cx.update(|window, cx| {
        world.palette.update(cx, |palette, cx| {
            palette.hide_palette(window, cx, false);
            palette.shutdown_resources();
        });
    });
    assert!(
        !runtime.try_hotkey_toggle(),
        "shutdown must remove the hotkey bridge"
    );
    assert_eq!(fake.reveals(), 1);
}

#[gpui::test]
fn typing_immediately_after_hotkey_keeps_characters_in_order_once(cx: &mut TestAppContext) {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let fake = FakeOpen::new();
    let (world, cx) = open_world_with_fake(
        cx,
        vec![script("Alpha", "C:/synthetic/alpha.ps1")],
        &fake,
        |_| {},
    );
    world.wait_until(cx, |palette| {
        palette
            .engine
            .catalog()
            .find("script:C:/synthetic/alpha.ps1")
            .is_some()
    });
    fake.set_seed(cx.update(|window, _| window.mouse_position()));
    let runtime = world.view(cx, |palette| Arc::clone(&palette.runtime));
    assert!(runtime.try_hotkey_toggle());
    cx.simulate_input("a");
    cx.simulate_input("l");
    cx.simulate_input("p");
    world.wait_until(cx, |palette| palette.state.query == "alp");
    world.draw(cx);
    assert_eq!(world.view(cx, |palette| palette.state.query.clone()), "alp");
    let input_query = cx.read(|app| world.palette.read(app).input.read(app).query().to_owned());
    assert_eq!(input_query, "alp");
    let rows = world.view(cx, |palette| {
        palette
            .vm
            .rows
            .iter()
            .map(|row| row.item.label.clone())
            .collect::<Vec<_>>()
    });
    assert_eq!(rows.first().map(String::as_str), Some("Alpha"));
}

#[gpui::test]
fn text_before_reveal_is_adopted_and_kept_once(cx: &mut TestAppContext) {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let fake = FakeOpen::new();
    let (world, cx) = open_world_with_fake(
        cx,
        vec![script("Alpha", "C:/synthetic/alpha.ps1")],
        &fake,
        |_| {},
    );
    fake.set_seed(cx.update(|window, _| window.mouse_position()));
    cx.update(|window, cx| {
        world.palette.update(cx, |palette, cx| {
            palette.input.update(cx, |input, cx| {
                input.replace_text_in_range(None, "alp", window, cx);
            });
        });
    });
    cx.run_until_parked();
    let runtime = world.view(cx, |palette| Arc::clone(&palette.runtime));
    assert!(runtime.try_hotkey_toggle());
    cx.run_until_parked();
    world.draw(cx);
    assert_eq!(world.view(cx, |palette| palette.state.query.clone()), "alp");
    let input_query = cx.read(|app| world.palette.read(app).input.read(app).query().to_owned());
    assert_eq!(input_query, "alp");
}

#[gpui::test]
fn text_during_and_after_reveal_is_kept_in_order_once(cx: &mut TestAppContext) {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let fake = FakeOpen::new();
    let (world, cx) = open_world_with_fake(
        cx,
        vec![script("Alpha", "C:/synthetic/alpha.ps1")],
        &fake,
        |_| {},
    );
    cx.update(|window, cx| {
        world.palette.update(cx, |palette, cx| {
            let prepared = match palette.prepare_open(OpenRoute::Open, window, cx) {
                PrepareOutcome::Prepared(prepared) => prepared,
                PrepareOutcome::Handled => panic!("expected prepared open"),
            };
            palette.input.update(cx, |input, cx| {
                input.replace_text_in_range(None, "al", window, cx);
            });
            assert!(palette.finish_open(prepared.token, window, cx));
        });
    });
    cx.run_until_parked();
    world.draw(cx);
    assert_eq!(world.view(cx, |palette| palette.state.query.clone()), "al");
    let input_query = cx.read(|app| world.palette.read(app).input.read(app).query().to_owned());
    assert_eq!(input_query, "al");

    cx.simulate_input("p");
    world.draw(cx);
    assert_eq!(world.view(cx, |palette| palette.state.query.clone()), "alp");
    let input_query = cx.read(|app| world.palette.read(app).input.read(app).query().to_owned());
    assert_eq!(input_query, "alp");
}

#[gpui::test]
fn foreground_failure_rolls_back_cleanly_and_next_open_works(cx: &mut TestAppContext) {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let fake = FakeOpen::new();
    fake.fail_focus.store(true, Ordering::SeqCst);
    fake.set_previous(Some(Foreground::for_test()));
    let (world, cx) = open_world_with_fake(
        cx,
        vec![script("Alpha", "C:/synthetic/alpha.ps1")],
        &fake,
        |_| {},
    );
    fake.set_seed(cx.update(|window, _| window.mouse_position()));
    let runtime = world.view(cx, |palette| Arc::clone(&palette.runtime));
    assert!(runtime.try_hotkey_toggle());
    assert!(!world.view(cx, |palette| {
        palette.visible || palette.opening.is_some()
    }));
    assert_eq!(world.view(cx, |palette| palette.state.query.clone()), "");
    let calls = fake.calls();
    assert!(calls.iter().any(|call| matches!(call, Call::FocusFailed)));
    assert!(
        calls
            .iter()
            .any(|call| matches!(call, Call::Rollback { restore: true }))
    );

    fake.fail_focus.store(false, Ordering::SeqCst);
    fake.set_previous(Some(Foreground::for_test()));
    assert!(runtime.try_hotkey_toggle());
    assert!(world.view(cx, |palette| palette.visible));
    assert_eq!(fake.reveals(), 2);
}

#[derive(Clone, Copy)]
enum CancelDuringOpening {
    Toggle,
    Hide,
    Screenshot,
}

fn assert_cancel_during_opening(cx: &mut TestAppContext, cancel: CancelDuringOpening) {
    let fake = FakeOpen::new();
    let (world, cx) = open_world_with_fake(
        cx,
        vec![script("Alpha", "C:/synthetic/alpha.ps1")],
        &fake,
        |_| {},
    );
    cx.update(|window, cx| {
        world.palette.update(cx, |palette, cx| {
            let prepared = match palette.prepare_open(OpenRoute::Open, window, cx) {
                PrepareOutcome::Prepared(prepared) => prepared,
                PrepareOutcome::Handled => panic!("expected prepared open"),
            };
            assert!(palette.visible && palette.opening.is_some());
            match cancel {
                CancelDuringOpening::Toggle => {
                    assert!(matches!(
                        palette.prepare_open(OpenRoute::Toggle, window, cx),
                        PrepareOutcome::Handled
                    ));
                }
                CancelDuringOpening::Hide => palette.hide_palette(window, cx, false),
                CancelDuringOpening::Screenshot => palette.start_screenshot(None, None, window, cx),
            }
            assert!(!palette.visible);
            assert!(palette.opening.is_none());
            assert!(!palette.finish_open(prepared.token, window, cx));
            assert_eq!(palette.state.query, "");
            assert!(!palette.finish_open(prepared.token, window, cx));
        });
    });
    assert!(!fake.is_visible(0));
    assert!(
        fake.calls()
            .iter()
            .any(|call| matches!(call, Call::Hide { .. }))
    );
}

#[gpui::test]
fn toggle_during_opening_is_safe(cx: &mut TestAppContext) {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    assert_cancel_during_opening(cx, CancelDuringOpening::Toggle);
}

#[gpui::test]
fn hide_during_opening_is_safe(cx: &mut TestAppContext) {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    assert_cancel_during_opening(cx, CancelDuringOpening::Hide);
}

#[gpui::test]
fn screenshot_during_opening_is_safe(cx: &mut TestAppContext) {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    assert_cancel_during_opening(cx, CancelDuringOpening::Screenshot);
}

#[gpui::test]
fn one_catalog_refresh_per_open_and_genuine_focus_regain(cx: &mut TestAppContext) {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let fake = FakeOpen::new();
    let (world, cx) = open_world_with_fake(
        cx,
        vec![script("Alpha", "C:/synthetic/alpha.ps1")],
        &fake,
        |init| init.auto_hide = AutoHidePolicy::Disabled,
    );
    cx.update(|_, cx| {
        world.palette.update(cx, |palette, _| {
            palette.window_id = 1;
        });
    });
    fake.set_seed(cx.update(|window, _| window.mouse_position()));
    let runtime = world.view(cx, |palette| Arc::clone(&palette.runtime));
    assert!(runtime.try_hotkey_toggle());
    assert_eq!(world.view(cx, |palette| palette.catalog_refresh_calls), 1);

    cx.update(|window, cx| {
        world.palette.update(cx, |palette, cx| {
            palette.on_activation_changed(window, cx);
        });
    });
    assert_eq!(world.view(cx, |palette| palette.catalog_refresh_calls), 1);

    fake.foreground.store(false, Ordering::SeqCst);
    cx.update(|window, cx| {
        world.palette.update(cx, |palette, cx| {
            palette.on_activation_changed(window, cx);
        });
    });
    assert!(world.view(cx, |palette| palette.visible));
    assert_eq!(world.view(cx, |palette| palette.catalog_refresh_calls), 1);

    fake.foreground.store(true, Ordering::SeqCst);
    cx.update(|window, cx| {
        world.palette.update(cx, |palette, cx| {
            palette.on_activation_changed(window, cx);
        });
    });
    assert_eq!(world.view(cx, |palette| palette.catalog_refresh_calls), 2);
}

#[gpui::test]
fn resting_pointer_seed_ignores_synthetic_hover_until_real_move(cx: &mut TestAppContext) {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let fake = FakeOpen::new();
    let (world, cx) = open_world_with_fake(
        cx,
        vec![
            script("Alpha", "C:/synthetic/alpha.ps1"),
            script("Beta", "C:/synthetic/beta.ps1"),
        ],
        &fake,
        |_| {},
    );
    world.wait_until(cx, |palette| {
        palette
            .engine
            .catalog()
            .find("script:C:/synthetic/alpha.ps1")
            .is_some()
    });
    let resting = cx.update(|window, _| window.mouse_position());
    fake.set_seed(resting);
    let runtime = world.view(cx, |palette| Arc::clone(&palette.runtime));
    assert!(runtime.try_hotkey_toggle());
    world.wait_until(cx, |palette| palette.vm.rows.len() >= 2);
    world.settle(cx);
    assert_eq!(
        world.view(cx, |palette| palette.redraw.last_pointer),
        Some(resting)
    );

    cx.update(|window, cx| {
        world.palette.update(cx, |palette, cx| {
            palette.on_row_hover(1, window, cx);
        });
    });
    assert_eq!(world.view(cx, |palette| palette.state.selected_index), 0);

    let row_point = point(px(100.), px(SEARCH_HEIGHT + RESULT_ROW_HEIGHT * 1.75));
    cx.simulate_mouse_move(row_point, None, Modifiers::default());
    world.draw(cx);
    assert_eq!(world.view(cx, |palette| palette.state.selected_index), 1);
}

#[gpui::test]
fn paint_requested_once_per_query_and_caret_input(cx: &mut TestAppContext) {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let (world, cx) = open_world(cx, vec![script("Alpha", "C:/synthetic/alpha.ps1")]);
    world.show(cx);
    world.wait_until(cx, |palette| !palette.vm.rows.is_empty());
    world.settle(cx);

    let before = perf::count(Mark::PaintRequest);
    cx.simulate_input("a");
    cx.run_until_parked();
    assert_eq!(perf::count(Mark::PaintRequest) - before, 1);
    world.draw(cx);

    let before = perf::count(Mark::PaintRequest);
    cx.simulate_keystrokes("left");
    cx.run_until_parked();
    assert_eq!(perf::count(Mark::PaintRequest) - before, 1);
    world.draw(cx);
}

#[gpui::test]
fn paint_requested_once_for_selection_navigation_and_hover(cx: &mut TestAppContext) {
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
    world.settle(cx);

    let before = perf::count(Mark::PaintRequest);
    cx.simulate_keystrokes("down");
    cx.run_until_parked();
    assert_eq!(world.view(cx, |palette| palette.state.selected_index), 1);
    assert_eq!(perf::count(Mark::PaintRequest) - before, 1);
    world.draw(cx);

    let before = perf::count(Mark::PaintRequest);
    let row_point = point(px(100.), px(SEARCH_HEIGHT + RESULT_ROW_HEIGHT * 0.75));
    cx.simulate_mouse_move(row_point, None, Modifiers::default());
    cx.run_until_parked();
    assert_eq!(world.view(cx, |palette| palette.state.selected_index), 0);
    assert_eq!(perf::count(Mark::PaintRequest) - before, 1);
}

#[gpui::test]
fn paint_not_requested_for_async_layout_or_panel_updates(cx: &mut TestAppContext) {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let (world, cx) = open_world(cx, vec![script("Alpha", "C:/synthetic/alpha.ps1")]);
    world.show(cx);
    world.wait_until(cx, |palette| !palette.vm.rows.is_empty());
    world.settle(cx);
    let stats = SystemStats {
        cpu: 10.0,
        mem_used: 8 * 1024 * 1024 * 1024,
        mem_total: 16 * 1024 * 1024 * 1024,
        mem_percent: 50.0,
        gpu: Some(5.0),
    };
    cx.update(|_, cx| {
        world.palette.update(cx, |palette, cx| {
            palette.usage_panels.update(cx, |panels, cx| {
                panels.set_test_system_stats(stats.clone(), cx);
            });
        });
    });
    cx.run_until_parked();
    world.draw(cx);
    let before = perf::count(Mark::PaintRequest);
    cx.update(|_, cx| {
        world.palette.update(cx, |palette, cx| {
            palette.usage_panels.update(cx, |panels, cx| {
                panels.set_test_system_stats(SystemStats { cpu: 20.0, ..stats }, cx);
            });
        });
    });
    cx.run_until_parked();
    world.draw(cx);
    assert_eq!(perf::count(Mark::PaintRequest), before);
}

#[gpui::test]
fn hide_does_not_schedule_paint_and_next_open_shows_reset_state(cx: &mut TestAppContext) {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let fake = FakeOpen::new();
    let (world, cx) = open_world_with_fake(
        cx,
        vec![script("Alpha", "C:/synthetic/alpha.ps1")],
        &fake,
        |_| {},
    );
    world.wait_until(cx, |palette| {
        palette
            .engine
            .catalog()
            .find("script:C:/synthetic/alpha.ps1")
            .is_some()
    });
    fake.set_seed(cx.update(|window, _| window.mouse_position()));
    let runtime = world.view(cx, |palette| Arc::clone(&palette.runtime));
    assert!(runtime.try_hotkey_toggle());
    world.wait_until(cx, |palette| !palette.vm.rows.is_empty());
    cx.simulate_input("alp");
    world.wait_until(cx, |palette| palette.state.query == "alp");
    world.settle(cx);

    let paints_before = perf::count(Mark::PaintRequest);
    assert!(runtime.try_hotkey_toggle());
    assert!(!world.view(cx, |palette| palette.visible));
    assert_eq!(world.view(cx, |palette| palette.state.query.clone()), "");
    let input_query = cx.read(|app| world.palette.read(app).input.read(app).query().to_owned());
    assert_eq!(input_query, "");
    cx.run_until_parked();
    assert_eq!(perf::count(Mark::PaintRequest), paints_before);

    assert!(runtime.try_hotkey_toggle());
    assert!(world.view(cx, |palette| palette.visible));
    assert_eq!(world.view(cx, |palette| palette.state.query.clone()), "");
    world.draw(cx);
    assert_eq!(world.view(cx, |palette| palette.state.query.clone()), "");
    assert_eq!(
        world.view(cx, |palette| palette.redraw.last_pointer),
        Some(cx.update(|window, _| window.mouse_position()))
    );
}

#[gpui::test]
fn burst_of_paint_requests_in_one_update_coalesces(cx: &mut TestAppContext) {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let (world, cx) = open_world(cx, Vec::new());
    world.show(cx);
    world.settle(cx);
    let before = perf::count(Mark::PaintRequest);
    cx.update(|window, cx| {
        world.palette.update(cx, |palette, cx| {
            palette.request_paint(window, cx);
            palette.request_paint(window, cx);
            palette.request_paint(window, cx);
        });
    });
    assert_eq!(perf::count(Mark::PaintRequest) - before, 1);
}

fn open_synthetic_usage_prefs(prefs: &TestPrefs) {
    *prefs.features.lock().unwrap() = FeatureFlags {
        game_mode: false,
        claude_usage: true,
        codex_usage: true,
        antigravity_usage: true,
        web_search: true,
        system_stats: true,
    };
}

fn synthetic_stats() -> SystemStats {
    SystemStats {
        cpu: 12.5,
        mem_used: 8 * 1024 * 1024 * 1024,
        mem_total: 16 * 1024 * 1024 * 1024,
        mem_percent: 50.0,
        gpu: Some(4.0),
    }
}

fn open_bench_synthetic_usage(init: &mut crate::palette::PaletteInit) {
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

#[gpui::test]
fn prepare_keeps_first_frame_ready_and_finish_starts_polling_without_resize(
    cx: &mut TestAppContext,
) {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let stats_calls = Arc::new(AtomicUsize::new(0));
    let stats_source = {
        let stats_calls = Arc::clone(&stats_calls);
        Arc::new(move || {
            stats_calls.fetch_add(1, Ordering::SeqCst);
            synthetic_stats()
        }) as Arc<dyn Fn() -> SystemStats + Send + Sync>
    };
    let (world, cx) = open_world_with_prefs(
        cx,
        vec![
            script("Alpha", "C:/synthetic/alpha.ps1"),
            script("Beta", "C:/synthetic/beta.ps1"),
        ],
        open_synthetic_usage_prefs,
        |init| {
            open_bench_synthetic_usage(init);
            init.stats_source = Some(stats_source);
            init.detail_loader = Some(fast_detail_loader("usage test preview\n".repeat(4)));
        },
    );

    let mut token = 0;
    cx.update(|window, cx| {
        world.palette.update(cx, |palette, cx| {
            let prepared = match palette.prepare_open(OpenRoute::Open, window, cx) {
                PrepareOutcome::Prepared(prepared) => prepared,
                PrepareOutcome::Handled => panic!("expected prepared open"),
            };
            token = prepared.token;
            assert_eq!(palette.catalog_refresh_calls, 0);
            assert!(palette.usage_panels.read(cx).height() > 0.0);
        });
    });
    cx.run_until_parked();
    assert_eq!(
        stats_calls.load(Ordering::SeqCst),
        0,
        "prepare must not start stats polling"
    );
    let prepared_height = world.view(cx, |palette| palette.geometry.window_height);

    cx.update(|window, cx| {
        world.palette.update(cx, |palette, cx| {
            assert!(palette.finish_open(token, window, cx));
        });
    });
    assert_eq!(world.view(cx, |palette| palette.catalog_refresh_calls), 1);
    for _ in 0..20 {
        cx.run_until_parked();
        if stats_calls.load(Ordering::SeqCst) > 0 {
            break;
        }
        cx.executor().advance_clock(Duration::from_millis(1));
    }
    assert!(
        stats_calls.load(Ordering::SeqCst) > 0,
        "finish_open starts usage polling"
    );
    assert_eq!(
        world.view(cx, |palette| palette.geometry.window_height),
        prepared_height,
        "post-reveal usage startup must preserve the prepared geometry"
    );
    world.draw(cx);

    let rows_before = world.view(cx, |palette| {
        palette
            .vm
            .rows
            .iter()
            .map(|row| row.item.id.clone())
            .collect::<Vec<_>>()
    });
    let layout_before = perf::count(Mark::Layout);
    let resize_before = perf::count(Mark::ResizeRequest);
    let calls_before = stats_calls.load(Ordering::SeqCst);
    cx.executor().advance_clock(Duration::from_secs(2));
    cx.run_until_parked();
    assert!(stats_calls.load(Ordering::SeqCst) > calls_before);
    world.draw(cx);

    let rows_after = world.view(cx, |palette| {
        palette
            .vm
            .rows
            .iter()
            .map(|row| row.item.id.clone())
            .collect::<Vec<_>>()
    });
    assert_eq!(rows_after, rows_before, "late stats must not reorder rows");
    assert_eq!(
        world.view(cx, |palette| palette.geometry.window_height),
        prepared_height,
        "late stats must not resize the opened palette"
    );
    assert_eq!(perf::count(Mark::Layout), layout_before);
    assert_eq!(perf::count(Mark::ResizeRequest), resize_before);

    cx.update(|window, cx| {
        world.palette.update(cx, |palette, cx| {
            palette.hide_palette(window, cx, false);
        });
    });
}

fn default_synthetic_panels(prefs: &TestPrefs) {
    *prefs.features.lock().unwrap() = FeatureFlags::default();
}

fn fast_detail_loader(preview: String) -> DetailLoader {
    Arc::new(move |item: PaletteItem| {
        let mut content = detail::base_content(&item);
        content.preview_text = Some(preview.clone());
        content
    })
}

#[gpui::test]
fn open_with_default_synthetic_panels_reveals_at_final_height(cx: &mut TestAppContext) {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let stats_calls = Arc::new(AtomicUsize::new(0));
    let stats_source = {
        let stats_calls = Arc::clone(&stats_calls);
        Arc::new(move || {
            stats_calls.fetch_add(1, Ordering::SeqCst);
            synthetic_stats()
        }) as Arc<dyn Fn() -> SystemStats + Send + Sync>
    };
    let preview =
        "0123456789012345678901234567890123456789012345678901234567890123456789\n".repeat(4);
    let (world, cx) = open_world_with_prefs(
        cx,
        vec![
            script("Alpha", "C:/synthetic/alpha.ps1"),
            script("Beta", "C:/synthetic/beta.ps1"),
        ],
        default_synthetic_panels,
        |init| {
            init.stats_source = Some(stats_source);
            init.detail_loader = Some(fast_detail_loader(preview));
        },
    );

    let mut token = 0;
    let mut prepared_height = 0;
    cx.update(|window, cx| {
        world.palette.update(cx, |palette, cx| {
            let prepared = match palette.prepare_open(OpenRoute::Open, window, cx) {
                PrepareOutcome::Prepared(prepared) => prepared,
                PrepareOutcome::Handled => panic!("expected prepared open"),
            };
            token = prepared.token;
            prepared_height = prepared.height;
            assert_eq!(prepared.height, palette.geometry.window_height);
            assert!(
                palette.detail.preview_text.is_some(),
                "opening detail content must be loaded before the first layout"
            );
        });
    });
    cx.run_until_parked();
    assert_eq!(
        stats_calls.load(Ordering::SeqCst),
        0,
        "prepare must not start stats polling"
    );

    cx.update(|window, cx| {
        world.palette.update(cx, |palette, cx| {
            assert!(palette.finish_open(token, window, cx));
        });
    });
    assert_eq!(
        world.view(cx, |palette| palette.geometry.window_height),
        prepared_height,
        "finish_open must keep the prepared height"
    );
    world.draw(cx);
    assert!(
        cx.debug_bounds("palette-detail-pane").is_some(),
        "the first frame must already paint the detail pane"
    );
    let layout_after_first_frame = perf::count(Mark::Layout);
    let resize_requests_after_first_frame = perf::count(Mark::ResizeRequest);
    let resize_writes_after_first_frame = perf::count(Mark::ResizeWrite);

    for _ in 0..20 {
        cx.run_until_parked();
        if stats_calls.load(Ordering::SeqCst) > 0 {
            break;
        }
        cx.executor().advance_clock(Duration::from_millis(1));
    }
    assert!(
        stats_calls.load(Ordering::SeqCst) > 0,
        "stats polling starts"
    );
    world.settle(cx);

    let settled_height = world.view(cx, |palette| palette.geometry.window_height);
    assert_eq!(
        settled_height, prepared_height,
        "late detail/stats updates must not change the opened height"
    );
    assert_eq!(
        perf::count(Mark::Layout),
        layout_after_first_frame,
        "late detail/stats updates must not recompute layout after the first frame"
    );
    assert_eq!(
        perf::count(Mark::ResizeRequest),
        resize_requests_after_first_frame,
        "late detail/stats updates must not request a resize after the first frame"
    );
    assert_eq!(
        perf::count(Mark::ResizeWrite),
        resize_writes_after_first_frame,
        "late detail/stats updates must not write a resize after the first frame"
    );

    cx.update(|window, cx| {
        world.palette.update(cx, |palette, cx| {
            palette.hide_palette(window, cx, false);
        });
    });
}

#[gpui::test]
fn usage_panel_content_update_keeps_opened_height(cx: &mut TestAppContext) {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let (world, cx) = open_world_with_prefs(
        cx,
        vec![script("Alpha", "C:/synthetic/alpha.ps1")],
        |prefs| {
            *prefs.features.lock().unwrap() = FeatureFlags {
                claude_usage: true,
                system_stats: false,
                ..FeatureFlags::default()
            };
        },
        |init| {
            open_bench_synthetic_usage(init);
            init.detail_loader = Some(fast_detail_loader("usage panel preview\n".repeat(4)));
        },
    );

    let mut token = 0;
    cx.update(|window, cx| {
        world.palette.update(cx, |palette, cx| {
            let prepared = match palette.prepare_open(OpenRoute::Open, window, cx) {
                PrepareOutcome::Prepared(prepared) => prepared,
                PrepareOutcome::Handled => panic!("expected prepared open"),
            };
            token = prepared.token;
        });
    });
    cx.update(|window, cx| {
        world.palette.update(cx, |palette, cx| {
            assert!(palette.finish_open(token, window, cx));
        });
    });
    world.draw(cx);
    let opened_height = world.view(cx, |palette| palette.geometry.window_height);
    let layout_before = perf::count(Mark::Layout);
    let resize_before = perf::count(Mark::ResizeRequest);

    cx.update(|_, cx| {
        world.palette.update(cx, |palette, cx| {
            palette.usage_panels.update(cx, |panels, cx| {
                panels.set_test_claude_limit(cx);
            });
        });
    });
    cx.run_until_parked();
    world.draw(cx);
    assert_eq!(
        world.view(cx, |palette| palette.geometry.window_height),
        opened_height,
        "panel content arriving after reveal must not change the window height"
    );
    assert_eq!(perf::count(Mark::Layout), layout_before);
    assert_eq!(perf::count(Mark::ResizeRequest), resize_before);

    cx.update(|window, cx| {
        world.palette.update(cx, |palette, cx| {
            palette.hide_palette(window, cx, false);
            palette.shutdown_resources();
        });
    });
}

#[gpui::test]
fn preload_detail_fast_load_reveals_at_final_height(cx: &mut TestAppContext) {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let calls = Arc::new(AtomicUsize::new(0));
    let loader_calls = Arc::clone(&calls);
    let loader: DetailLoader = Arc::new(move |item: PaletteItem| {
        loader_calls.fetch_add(1, Ordering::SeqCst);
        let mut content = detail::base_content(&item);
        content.preview_text = Some("fast preview\n".repeat(8));
        content
    });
    let (world, cx) = open_world_with_prefs(
        cx,
        vec![
            script("Alpha", "C:/synthetic/alpha.ps1"),
            script("Beta", "C:/synthetic/beta.ps1"),
        ],
        |_| {},
        move |init| init.detail_loader = Some(loader),
    );

    let mut token = 0;
    let mut prepared_height = 0;
    cx.update(|window, cx| {
        world.palette.update(cx, |palette, cx| {
            let prepared = match palette.prepare_open(OpenRoute::Open, window, cx) {
                PrepareOutcome::Prepared(prepared) => prepared,
                PrepareOutcome::Handled => panic!("expected prepared open"),
            };
            token = prepared.token;
            prepared_height = prepared.height;
            assert_eq!(prepared.height, palette.geometry.window_height);
            assert!(palette.detail.preview_text.is_some());
        });
    });
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    cx.update(|window, cx| {
        world.palette.update(cx, |palette, cx| {
            assert!(palette.finish_open(token, window, cx));
        });
    });
    assert_eq!(
        world.view(cx, |palette| palette.geometry.window_height),
        prepared_height
    );
    world.draw(cx);
    assert!(cx.debug_bounds("palette-detail-pane").is_some());

    cx.update(|window, cx| {
        world.palette.update(cx, |palette, cx| {
            palette.hide_palette(window, cx, false);
        });
    });
}

#[gpui::test]
fn detail_cache_hit_reopen_reveals_at_final_height_without_reload(cx: &mut TestAppContext) {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let calls = Arc::new(AtomicUsize::new(0));
    let loader_calls = Arc::clone(&calls);
    let loader: DetailLoader = Arc::new(move |item: PaletteItem| {
        loader_calls.fetch_add(1, Ordering::SeqCst);
        let mut content = detail::base_content(&item);
        content.preview_text = Some("cached preview\n".repeat(8));
        content
    });
    let (world, cx) = open_world_with_prefs(
        cx,
        vec![
            script("Alpha", "C:/synthetic/alpha.ps1"),
            script("Beta", "C:/synthetic/beta.ps1"),
        ],
        |_| {},
        move |init| init.detail_loader = Some(loader),
    );

    let mut token = 0;
    let mut opened_height = 0;
    cx.update(|window, cx| {
        world.palette.update(cx, |palette, cx| {
            let prepared = match palette.prepare_open(OpenRoute::Open, window, cx) {
                PrepareOutcome::Prepared(prepared) => prepared,
                PrepareOutcome::Handled => panic!("expected prepared open"),
            };
            token = prepared.token;
            opened_height = prepared.height;
            assert!(palette.detail.preview_text.is_some());
        });
    });
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    cx.update(|window, cx| {
        world.palette.update(cx, |palette, cx| {
            assert!(palette.finish_open(token, window, cx));
        });
    });
    world.draw(cx);
    assert!(cx.debug_bounds("palette-detail-pane").is_some());
    cx.update(|window, cx| {
        world.palette.update(cx, |palette, cx| {
            palette.hide_palette(window, cx, false);
        });
    });

    let mut reopened_token = 0;
    cx.update(|window, cx| {
        world.palette.update(cx, |palette, cx| {
            let prepared = match palette.prepare_open(OpenRoute::Open, window, cx) {
                PrepareOutcome::Prepared(prepared) => prepared,
                PrepareOutcome::Handled => panic!("expected prepared open"),
            };
            reopened_token = prepared.token;
            assert_eq!(prepared.height, opened_height);
            assert!(palette.detail.preview_text.is_some());
        });
    });
    assert_eq!(
        calls.load(Ordering::SeqCst),
        1,
        "reopening a cached selection must not call the loader again"
    );
    cx.update(|window, cx| {
        world.palette.update(cx, |palette, cx| {
            assert!(palette.finish_open(reopened_token, window, cx));
        });
    });
    assert_eq!(
        world.view(cx, |palette| palette.geometry.window_height),
        opened_height
    );
    world.draw(cx);
    assert!(cx.debug_bounds("palette-detail-pane").is_some());
    cx.update(|window, cx| {
        world.palette.update(cx, |palette, cx| {
            palette.hide_palette(window, cx, false);
        });
    });
}

#[gpui::test]
fn preload_detail_slow_load_bounds_prepare_and_applies_late(cx: &mut TestAppContext) {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    let release_rx = Arc::new(std::sync::Mutex::new(release_rx));
    let calls = Arc::new(AtomicUsize::new(0));
    let loader_calls = Arc::clone(&calls);
    let loader: DetailLoader = Arc::new(move |item: PaletteItem| {
        loader_calls.fetch_add(1, Ordering::SeqCst);
        let guard = release_rx.lock().unwrap();
        let _ = guard.recv();
        drop(guard);
        let mut content = detail::base_content(&item);
        content.preview_text = Some("slow preview\n".repeat(8));
        content
    });
    let (world, cx) = open_world_with_prefs(
        cx,
        vec![
            script("Alpha", "C:/synthetic/alpha.ps1"),
            script("Beta", "C:/synthetic/beta.ps1"),
        ],
        |_| {},
        move |init| init.detail_loader = Some(loader),
    );

    let (token, prepared_height, elapsed) = cx.update(|window, cx| {
        world.palette.update(cx, |palette, cx| {
            let started = Instant::now();
            let prepared = match palette.prepare_open(OpenRoute::Open, window, cx) {
                PrepareOutcome::Prepared(prepared) => prepared,
                PrepareOutcome::Handled => panic!("expected prepared open"),
            };
            let elapsed = started.elapsed();
            assert!(palette.detail.preview_text.is_none());
            (prepared.token, prepared.height, elapsed)
        })
    });
    assert!(
        elapsed < DETAIL_PRELOAD_BUDGET + Duration::from_millis(50),
        "prepare_open waited {elapsed:?}, exceeding the {DETAIL_PRELOAD_BUDGET:?} budget"
    );
    assert_eq!(
        world.view(cx, |palette| palette.geometry.window_height),
        prepared_height
    );
    cx.update(|window, cx| {
        world.palette.update(cx, |palette, cx| {
            assert!(palette.finish_open(token, window, cx));
        });
    });
    world.draw(cx);
    assert!(
        cx.debug_bounds("palette-detail-pane").is_none(),
        "the slow detail result must not block the first frame"
    );
    let layout_before_late = perf::count(Mark::Layout);

    release_tx.send(()).expect("release slow loader");
    world.wait_until(cx, |palette| palette.detail.preview_text.is_some());
    world.draw(cx);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert!(
        cx.debug_bounds("palette-detail-pane").is_some(),
        "the late detail result must still apply after reveal"
    );
    assert!(world.view(cx, |palette| palette.geometry.window_height) > prepared_height);
    assert!(perf::count(Mark::Layout) > layout_before_late);
    cx.update(|window, cx| {
        world.palette.update(cx, |palette, cx| {
            palette.hide_palette(window, cx, false);
            palette.shutdown_resources();
        });
    });
}

fn open_bench_percentiles(label: &str, samples: &mut [f64]) {
    samples.sort_by(|a, b| a.total_cmp(b));
    let percentile = |p: f64| {
        let index = ((samples.len() as f64 * p).ceil() as usize)
            .saturating_sub(1)
            .min(samples.len() - 1);
        samples[index]
    };
    eprintln!(
        "{label}: n={} p50={:.3}ms p95={:.3}ms max={:.3}ms",
        samples.len(),
        percentile(0.50),
        percentile(0.95),
        samples[samples.len() - 1]
    );
}

/// Ignored release benchmark: 5,000 script commands, all usage panels enabled
/// with synthetic cached data, synthetic host services. Run with:
/// `cargo test --locked -p commandeer-gpui --release -- --ignored --nocapture bench_open_prepare_5000_commands_p95`
#[gpui::test]
#[ignore]
fn bench_open_prepare_5000_commands_p95(cx: &mut TestAppContext) {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let scripts = (0..5_000)
        .map(|index| {
            script(
                &format!("Script Command {index}"),
                &format!("C:/synthetic/{index}.ps1"),
            )
        })
        .collect();
    let (world, cx) = open_world_with_prefs(
        cx,
        scripts,
        open_synthetic_usage_prefs,
        open_bench_synthetic_usage,
    );
    world.wait_until(cx, |palette| {
        palette
            .engine
            .catalog()
            .find("script:C:/synthetic/4999.ps1")
            .is_some()
    });
    world.settle(cx);
    eprintln!(
        "catalog commands: {}",
        world.view(cx, |palette| {
            palette.engine.catalog().provider_commands().len()
        })
    );

    const WARMUP: usize = 10;
    const SAMPLES: usize = 100;
    let mut total = Vec::with_capacity(SAMPLES);
    let mut apply_shown = Vec::with_capacity(SAMPLES);
    let mut view_model = Vec::with_capacity(SAMPLES);
    let mut engine_shown = Vec::with_capacity(SAMPLES);
    let mut usage = Vec::with_capacity(SAMPLES);
    let mut transparency = Vec::with_capacity(SAMPLES);
    let mut sync_ui = Vec::with_capacity(SAMPLES);
    let mut focus = Vec::with_capacity(SAMPLES);
    let mut finish = Vec::with_capacity(SAMPLES);
    let mut finish_geometry = Vec::with_capacity(SAMPLES);
    let mut finish_engine_shown = Vec::with_capacity(SAMPLES);
    let mut finish_usage = Vec::with_capacity(SAMPLES);
    let mut finish_transparency = Vec::with_capacity(SAMPLES);
    let mut draw = Vec::with_capacity(SAMPLES);

    for iteration in 0..WARMUP + SAMPLES {
        let mut prepared_token = 0;
        let mut prepare_ms = 0.0;
        cx.update(|window, cx| {
            world.palette.update(cx, |palette, cx| {
                let started = Instant::now();
                let prepared = match palette.prepare_open(OpenRoute::Open, window, cx) {
                    PrepareOutcome::Prepared(prepared) => prepared,
                    PrepareOutcome::Handled => panic!("expected prepared open"),
                };
                prepare_ms = started.elapsed().as_secs_f64() * 1000.0;
                prepared_token = prepared.token;
            });
        });
        let mut finish_ms = 0.0;
        cx.update(|window, cx| {
            world.palette.update(cx, |palette, cx| {
                let started = Instant::now();
                assert!(palette.finish_open(prepared_token, window, cx));
                finish_ms = started.elapsed().as_secs_f64() * 1000.0;
            });
        });
        let timing = world.view(cx, |palette| palette.last_prepare_timing);

        let started = Instant::now();
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
        });
        let draw_ms = started.elapsed().as_secs_f64() * 1000.0;
        cx.run_until_parked();

        if iteration >= WARMUP {
            total.push(prepare_ms);
            apply_shown.push(timing.apply_shown_ms);
            view_model.push(timing.view_model_ms);
            engine_shown.push(timing.engine_shown_ms);
            usage.push(timing.usage_ms);
            transparency.push(timing.transparency_ms);
            sync_ui.push(timing.sync_ui_ms);
            focus.push(timing.focus_ms);
            finish.push(finish_ms);
            finish_geometry.push(timing.finish_geometry_ms);
            finish_engine_shown.push(timing.finish_engine_shown_ms);
            finish_usage.push(timing.finish_usage_ms);
            finish_transparency.push(timing.finish_transparency_ms);
            draw.push(draw_ms);
        }

        cx.update(|window, cx| {
            world.palette.update(cx, |palette, cx| {
                palette.hide_palette(window, cx, false);
            });
        });
        cx.run_until_parked();
    }

    open_bench_percentiles("prepare_open total", &mut total);
    open_bench_percentiles("  apply PaletteShown", &mut apply_shown);
    open_bench_percentiles("  view model", &mut view_model);
    open_bench_percentiles("  engine pre-reveal", &mut engine_shown);
    open_bench_percentiles("  usage_panels prepare_visible", &mut usage);
    open_bench_percentiles("  transparency (pre-reveal)", &mut transparency);
    open_bench_percentiles("  sync_ui", &mut sync_ui);
    open_bench_percentiles("  focus", &mut focus);
    open_bench_percentiles("finish_open total", &mut finish);
    open_bench_percentiles("  finish geometry", &mut finish_geometry);
    open_bench_percentiles("  finish engine.palette_shown", &mut finish_engine_shown);
    open_bench_percentiles("  finish usage start_polling", &mut finish_usage);
    open_bench_percentiles("  finish transparency", &mut finish_transparency);
    open_bench_percentiles("first window.draw", &mut draw);
}

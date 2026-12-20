//! Open sequencing, paint requests and pointer seeding regressions.

use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};

use commandeer_core::{
    palette::SETTINGS_COMMAND_ID,
    perf::{self, Mark},
};
use commandeer_runtime::focus::AutoHidePolicy;
use commandeer_windows::stats::SystemStats;
use gpui::{
    EntityInputHandler, Modifiers, Pixels, Point, TestAppContext, VisualTestContext, point, px,
};

use super::support::*;
use crate::{
    palette::{
        PaletteIntent,
        open::{NativeOpen, OpenRoute, PrepareOutcome},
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
fn shown_intent_prepares_before_reveal(cx: &mut TestAppContext) {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    run_intent_route(cx, PaletteIntent::Shown(None), false);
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

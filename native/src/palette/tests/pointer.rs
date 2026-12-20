//! Real GPUI pointer-event tests for interactive views. Events go through the
//! window dispatcher (where the window is temporarily taken from its slot), so
//! listeners that rely on `update_in` would silently do nothing here.

use commandeer_core::palette::{
    CacheKey, CommandSource, ConfirmOptions, ItemPayload, PaletteAction, PaletteItem, Step,
    StepKind,
};
use commandeer_windows::audio::AudioSession;
use commandeer_windows::stats::SystemStats;
use gpui::{Bounds, Modifiers, MouseButton, Pixels, TestAppContext, VisualTestContext, point};

use super::support::*;

fn bounds(cx: &mut VisualTestContext, selector: impl Into<String>) -> Bounds<Pixels> {
    let selector = selector.into();
    let leaked: &'static str = Box::leak(selector.clone().into_boxed_str());
    cx.debug_bounds(leaked)
        .unwrap_or_else(|| panic!("missing debug bounds for {selector}"))
}

fn click(cx: &mut VisualTestContext, selector: &str) {
    let rect = bounds(cx, selector.to_owned());
    cx.simulate_click(rect.center(), Modifiers::default());
}

fn session(id: &str, name: &str, volume: f32, active: bool) -> AudioSession {
    AudioSession {
        id: id.into(),
        name: name.into(),
        volume,
        muted: false,
        active,
        pid: 42,
        exe_path: None,
    }
}

#[gpui::test]
fn footer_buttons_respond_to_real_clicks(cx: &mut TestAppContext) {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let (world, cx) = open_world(cx, Vec::new());
    world.show(cx);
    world.wait_until(cx, |palette| {
        palette.vm.footer.settings_visible && palette.vm.footer.volume_mixer_visible
    });
    world.draw(cx);
    cx.update(|_, cx| {
        world.palette.update(cx, |palette, cx| {
            palette.mixer.update(cx, |mixer, _| {
                mixer.set_test_sessions(Vec::new());
            });
        });
    });

    click(cx, "debug-footer-game-mode");
    world.wait_until(cx, |palette| palette.vm.footer.game_mode_enabled);
    assert!(world.prefs.features.lock().unwrap().game_mode);

    world.draw(cx);
    click(cx, "debug-footer-volume-mixer");
    world.wait_until(cx, |palette| palette.vm.is_volume_mixer_step);
    world.draw(cx);
    assert!(world.view(cx, |palette| palette.vm.is_volume_mixer_step));
    cx.simulate_keystrokes("escape");
    world.wait_until(cx, |palette| palette.state.step_stack.is_empty());
    world.draw(cx);

    click(cx, "debug-footer-settings");
    world.wait_until(cx, |palette| {
        palette.state.step_stack.len() == 1
            && palette.state.step_stack[0].id.as_str() == "settings:root"
    });
    world.draw(cx);
    assert_eq!(
        world.view(cx, |palette| palette.state.step_stack[0]
            .id
            .as_str()
            .to_owned()),
        "settings:root"
    );
}

#[gpui::test]
fn slider_drag_updates_value_and_transparency(cx: &mut TestAppContext) {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let (world, cx) = open_world(cx, Vec::new());
    world.show(cx);
    open_settings_flow(&world, cx, "window transparency");
    cx.simulate_keystrokes("enter");
    world.wait_until(cx, |palette| {
        palette.vm.is_slider_step && palette.vm.slider.is_some()
    });
    world.draw(cx);

    let track = bounds(cx, "palette-slider-track");
    let start = point(track.left() + track.size.width * 0.2, track.center().y);
    let end = point(track.left() + track.size.width * 0.8, track.center().y);
    cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
    let after_down = world.view(cx, |palette| palette.state.slider_value);
    world.draw(cx);
    cx.simulate_mouse_move(end, Some(MouseButton::Left), Modifiers::default());
    let after_drag = world.view(cx, |palette| palette.state.slider_value);
    assert!(
        after_drag > after_down,
        "slider drag did not move the value: {after_down} -> {after_drag}"
    );
    cx.simulate_mouse_up(end, MouseButton::Left, Modifiers::default());
    world.wait_until(cx, |palette| palette.transparency.is_some());
}

#[gpui::test]
fn action_panel_entries_hover_submenu_and_back_header(cx: &mut TestAppContext) {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let (world, cx) = open_world(cx, Vec::new());
    world.show(cx);
    apply(
        &world,
        cx,
        PaletteAction::SetQuery {
            query: "@find payload".into(),
        },
    );
    world.wait_until(cx, |palette| !palette.state.loading);
    apply(
        &world,
        cx,
        PaletteAction::SetItems {
            target: CacheKey::Global,
            items: vec![file_item("C:/synthetic/payload.bin")],
            preserve_selection: false,
        },
    );
    world.draw(cx);
    cx.simulate_keystrokes("ctrl-k");
    world.draw(cx);
    assert!(world.view(cx, |palette| palette.state.action_panel.open));

    // Hover selects the matching action-panel row.
    let row = bounds(cx, "action-row-1");
    cx.simulate_mouse_move(row.center(), None, Modifiers::default());
    world.draw(cx);
    assert_eq!(
        world.view(cx, |palette| palette
            .vm
            .action_panel
            .as_ref()
            .map(|panel| panel.effective_index)),
        Some(1)
    );

    // Clicking the submenu parent drills in; the header becomes clickable.
    click(cx, "action-row-2");
    world.draw(cx);
    assert_eq!(
        world.view(cx, |palette| palette
            .vm
            .action_panel
            .as_ref()
            .and_then(|panel| panel.title.clone())),
        Some("Copy…".to_owned())
    );
    click(cx, "action-panel-header");
    world.draw(cx);
    assert_eq!(
        world.view(cx, |palette| palette
            .vm
            .action_panel
            .as_ref()
            .and_then(|panel| panel.title.clone())),
        None
    );

    // Clicking a leaf entry runs its action against the painted row.
    click(cx, "action-row-1");
    world.wait_until(cx, |_| !world.shell.revealed.lock().unwrap().is_empty());
    assert_eq!(
        world.shell.revealed.lock().unwrap().as_slice(),
        ["C:/synthetic/payload.bin"]
    );
    assert!(!world.view(cx, |palette| palette.state.action_panel.open));
}

#[gpui::test]
fn hovering_a_row_under_an_open_action_panel_closes_the_panel(cx: &mut TestAppContext) {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let (world, cx) = open_world(cx, Vec::new());
    world.show(cx);
    apply(
        &world,
        cx,
        PaletteAction::SetQuery {
            query: "@find payload".into(),
        },
    );
    world.wait_until(cx, |palette| !palette.state.loading);
    apply(
        &world,
        cx,
        PaletteAction::SetItems {
            target: CacheKey::Global,
            items: vec![
                file_item("C:/synthetic/a.bin"),
                file_item("C:/synthetic/b.bin"),
            ],
            preserve_selection: false,
        },
    );
    world.draw(cx);
    cx.simulate_keystrokes("ctrl-k");
    world.draw(cx);
    assert!(world.view(cx, |palette| palette.state.action_panel.open));
    let row = bounds(cx, "result-row-1");
    cx.simulate_mouse_move(row.center(), None, Modifiers::default());
    world.draw(cx);
    assert_eq!(world.view(cx, |palette| palette.state.selected_index), 1);
    assert!(!world.view(cx, |palette| palette.state.action_panel.open));
}

#[gpui::test]
fn mixer_errors_reach_the_palette_error_panel(cx: &mut TestAppContext) {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let (world, cx) = open_world(cx, Vec::new());
    world.show(cx);
    cx.update(|_, cx| {
        world.palette.update(cx, |palette, cx| {
            palette.mixer.update(cx, |mixer, cx| {
                mixer.set_test_error(Some("synthetic mixer failure".into()), cx);
            });
        });
    });
    world.wait_until(cx, |palette| {
        palette
            .vm
            .error
            .as_ref()
            .is_some_and(|error| error.message == "synthetic mixer failure")
    });
    assert_eq!(
        world.view(cx, |palette| palette.state.error.clone()),
        Some("synthetic mixer failure".to_owned())
    );
    let height = cx.read(|app| {
        let palette = world.palette.read(app);
        palette.mixer.read(app).height()
    });
    assert_eq!(height, 57.0 + 14.0);

    cx.update(|_, cx| {
        world.palette.update(cx, |palette, cx| {
            palette.mixer.update(cx, |mixer, cx| {
                mixer.set_test_error(None, cx);
            });
        });
    });
    world.wait_until(cx, |palette| palette.vm.error.is_none());
    assert!(world.view(cx, |palette| palette.state.error.is_none()));
}

#[gpui::test]
fn settings_form_field_and_submit_respond_to_real_clicks(cx: &mut TestAppContext) {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let (world, cx) = open_world(cx, Vec::new());
    world.show(cx);
    open_settings_flow(&world, cx, "scripts directory");
    cx.simulate_keystrokes("enter");
    world.wait_until(cx, |palette| {
        palette.vm.is_form_step && palette.form.is_some()
    });
    world.draw(cx);
    click(cx, "form-text-scripts_dir");
    world.draw(cx);
    click(cx, "form-submit");
    world.wait_until(cx, |_| !world.config.writes.lock().unwrap().is_empty());
    world.wait_until(cx, |palette| !palette.visible);
    let writes = world.config.writes.lock().unwrap();
    assert_eq!(writes.last().unwrap().scripts_dir, "C:/synthetic/scripts");
}

#[gpui::test]
fn confirm_buttons_and_remember_checkbox_respond_to_real_clicks(cx: &mut TestAppContext) {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let (world, cx) = open_world(cx, Vec::new());
    world.show(cx);
    let options = ConfirmOptions {
        key: Some("synthetic-confirm".into()),
        message: "Proceed?".into(),
        detail: None,
        confirm_label: None,
        cancel_label: None,
        danger: false,
    };
    apply(
        &world,
        cx,
        PaletteAction::RequestConfirm {
            options: options.clone(),
        },
    );
    world.draw(cx);
    click(cx, "confirm-remember");
    world.draw(cx);
    assert!(world.view(cx, |palette| {
        palette
            .vm
            .confirm
            .as_ref()
            .is_some_and(|pending| pending.remember)
    }));
    click(cx, "confirm-confirm");
    world.wait_until(cx, |palette| palette.vm.confirm.is_none());
    world.wait_until(cx, |_| {
        world
            .prefs
            .suppressed
            .lock()
            .unwrap()
            .iter()
            .any(|key| key == "synthetic-confirm")
    });

    world.draw(cx);
    apply(
        &world,
        cx,
        PaletteAction::RequestConfirm {
            options: ConfirmOptions {
                key: None,
                message: "Cancel instead?".into(),
                ..options
            },
        },
    );
    world.draw(cx);
    click(cx, "confirm-cancel");
    world.wait_until(cx, |palette| palette.vm.confirm.is_none());
    assert!(world.view(cx, |palette| palette.visible));
}

#[gpui::test]
fn grid_cells_respond_to_real_hover_and_click(cx: &mut TestAppContext) {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let (world, cx) = open_world(cx, Vec::new());
    world.show(cx);
    apply(
        &world,
        cx,
        PaletteAction::PushStep {
            step: Step::new(
                "synthetic-grid",
                "Grid",
                "",
                StepKind::Grid { columns: Some(2) },
            ),
        },
    );
    let items = vec![
        PaletteItem {
            id: "file:C:/synthetic/a.bin".into(),
            label: "a.bin".into(),
            icon: "file".into(),
            data: ItemPayload::Text("C:/synthetic/a.bin".into()),
            source: Some(CommandSource::File),
            ..Default::default()
        },
        PaletteItem {
            id: "file:C:/synthetic/b.bin".into(),
            label: "b.bin".into(),
            icon: "file".into(),
            data: ItemPayload::Text("C:/synthetic/b.bin".into()),
            source: Some(CommandSource::File),
            ..Default::default()
        },
    ];
    apply(
        &world,
        cx,
        PaletteAction::SetItems {
            target: CacheKey::Step("synthetic-grid".into()),
            items,
            preserve_selection: false,
        },
    );
    world.draw(cx);
    assert_eq!(world.view(cx, |palette| palette.vm.rows.len()), 2);
    let cell1 = bounds(cx, "result-grid-cell-1");
    cx.simulate_mouse_move(cell1.center(), None, Modifiers::default());
    world.draw(cx);
    assert_eq!(world.view(cx, |palette| palette.state.selected_index), 1);
    let cell0 = bounds(cx, "result-grid-cell-0");
    cx.simulate_click(cell0.center(), Modifiers::default());
    // The click sets selection to the painted cell before Enter runs its
    // activation against the synthetic (unregistered) step.
    world.wait_until(cx, |palette| palette.vm.error.is_some());
    assert_eq!(world.view(cx, |palette| palette.state.selected_index), 0);
}

#[gpui::test]
fn mixer_row_slider_and_mute_respond_to_real_pointer_events(cx: &mut TestAppContext) {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let (world, cx) = open_world(cx, Vec::new());
    world.show(cx);
    world.wait_until(cx, |palette| palette.vm.footer.volume_mixer_visible);
    cx.update(|_, cx| {
        world.palette.update(cx, |palette, cx| {
            palette.mixer.update(cx, |mixer, _| {
                mixer.set_test_sessions(vec![
                    session("app-1", "Alpha", 0.5, true),
                    session("app-2", "Beta", 0.25, false),
                ]);
            });
        });
    });
    cx.simulate_keystrokes("ctrl-m");
    world.wait_until(cx, |palette| palette.vm.is_volume_mixer_step);
    world.draw(cx);

    click(cx, "mixer-row-app-2");
    world.draw(cx);
    let selected = cx.read(|app| {
        let palette = world.palette.read(app);
        palette.mixer.read(app).test_selected_id()
    });
    assert_eq!(selected.as_deref(), Some("app-2"));

    let slider = bounds(cx, "mixer-slider-app-1");
    let point = point(slider.left() + slider.size.width * 0.75, slider.center().y);
    cx.simulate_mouse_down(point, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_up(point, MouseButton::Left, Modifiers::default());
    world.draw(cx);
    let state = cx.read(|app| {
        let palette = world.palette.read(app);
        let mixer = palette.mixer.read(app);
        (mixer.test_selected_id(), mixer.test_session_state("app-1"))
    });
    assert_eq!(state.0.as_deref(), Some("app-1"));
    let (volume, muted) = state.1.expect("session present");
    assert!(volume > 0.7 && volume < 0.8, "unexpected volume {volume}");
    assert!(!muted);

    click(cx, "mixer-mute-app-2");
    world.draw(cx);
    let state = cx.read(|app| {
        let palette = world.palette.read(app);
        let mixer = palette.mixer.read(app);
        (mixer.test_selected_id(), mixer.test_session_state("app-2"))
    });
    assert_eq!(state.0.as_deref(), Some("app-2"));
    assert!(state.1.expect("session present").1);
}

#[gpui::test]
fn usage_panels_handle_real_pointer_events_without_touching_rows(cx: &mut TestAppContext) {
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
    cx.update(|window, cx| {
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
            palette.sync_window_height(window, cx);
        });
    });
    world.draw(cx);
    let stats = bounds(cx, "system-stats");
    let limit = bounds(cx, "claude-limit-0");
    let row = bounds(cx, "result-row-1");
    assert!(stats.top() > row.bottom());
    assert!(limit.top() > row.bottom());

    // Hover the tooltip-bearing limit row and click both panels; no row action
    // or selection change may occur.
    cx.simulate_mouse_move(limit.center(), None, Modifiers::default());
    cx.simulate_click(stats.center(), Modifiers::default());
    cx.simulate_click(limit.center(), Modifiers::default());
    world.draw(cx);
    assert_eq!(world.view(cx, |palette| palette.state.selected_index), 0);
    assert!(world.view(cx, |palette| palette.state.pending_operation.is_none()));
    assert!(world.view(cx, |palette| palette.visible));
    assert!(world.scripts.runs.lock().unwrap().is_empty());
}

//! Palette keyboard, pointer, form and slider flow tests.

use std::sync::Arc;

use commandeer_core::palette::{
    CacheKey, CommandSource, ConfirmOptions, ItemPayload, PaletteAction,
};
use commandeer_engine::ViewModel;
use commandeer_providers::{CommandAction, ProcessInfo};
use gpui::{
    EntityInputHandler, InputPreference, Keystroke, KeystrokeEvent, Modifiers, TestAppContext,
    VisualTestContext, point, px,
};

use super::support::*;
use crate::palette::PaletteIntent;

#[gpui::test]
fn typing_then_enter_runs_painted_row(cx: &mut TestAppContext) {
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
    let (query, rows): (String, Vec<String>) = world.view(cx, |palette| {
        (
            palette.state.query.clone(),
            palette
                .vm
                .rows
                .iter()
                .map(|row| row.item.label.clone())
                .collect(),
        )
    });
    assert_eq!(query, "alp");
    assert_eq!(rows.first().map(String::as_str), Some("Alpha"));
    cx.simulate_keystrokes("enter");
    world.wait_until(cx, |_| !world.scripts.runs.lock().unwrap().is_empty());
    assert_eq!(
        world.scripts.runs.lock().unwrap().as_slice(),
        ["C:/synthetic/alpha.ps1"]
    );
}

#[gpui::test]
fn late_result_does_not_retarget_enter_before_paint(cx: &mut TestAppContext) {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let (world, cx) = open_world(cx, Vec::new());
    world.show(cx);
    // Enter @find mode with a pre-existing painted file result.
    let old = commandeer_core::palette::PaletteItem {
        id: "file:C:/old.txt".into(),
        label: "old.txt".into(),
        icon: "file".into(),
        data: ItemPayload::Text("C:/old.txt".into()),
        source: Some(CommandSource::File),
        ..Default::default()
    };
    let new = commandeer_core::palette::PaletteItem {
        id: "file:C:/new.txt".into(),
        label: "new.txt".into(),
        icon: "file".into(),
        data: ItemPayload::Text("C:/new.txt".into()),
        source: Some(CommandSource::File),
        ..Default::default()
    };
    cx.update(|window, cx| {
        world.palette.update(cx, |palette, cx| {
            palette.apply_user_action(
                PaletteAction::SetQuery {
                    query: "@find report".into(),
                },
                window,
                cx,
            );
        });
    });
    world.wait_until(cx, |palette| !palette.state.loading);
    cx.update(|window, cx| {
        world.palette.update(cx, |palette, cx| {
            palette.apply_user_action(
                PaletteAction::SetItems {
                    target: CacheKey::Global,
                    items: vec![old],
                    preserve_selection: false,
                },
                window,
                cx,
            );
        });
    });
    world.draw(cx);
    assert_eq!(world.view(cx, |palette| palette.rendered_vm.rows.len()), 1);
    // A late completion arrives and Enter is handled before the next paint.
    // The reducer must keep targeting the painted row, not the late result.
    let (target_id, painted_id, shown_id, activated) = cx.update(|window, cx| {
        world.palette.update(cx, |palette, cx| {
            palette.on_engine_event(
                commandeer_engine::EngineEvent::Action(PaletteAction::SetItems {
                    target: CacheKey::Global,
                    items: vec![new],
                    preserve_selection: false,
                }),
                window,
                cx,
            );
            let before = (
                palette.vm.rows[0].item.id.as_str().to_owned(),
                palette.rendered_vm.rows[0].item.id.as_str().to_owned(),
                palette.shown_vm.rows[0].item.id.as_str().to_owned(),
            );
            let event = KeystrokeEvent {
                keystroke: Keystroke::parse("enter").unwrap(),
                input_preference: InputPreference::KeyBindings,
                action: None,
                context_stack: Vec::new(),
            };
            assert!(palette.on_keystroke(&event, window, cx));
            let activated = format!("{:?}", palette.state.pending_operation);
            (before.0, before.1, before.2, activated)
        })
    });
    assert_eq!(target_id, "file:C:/new.txt");
    assert_eq!(painted_id, "file:C:/old.txt");
    assert_eq!(shown_id, "file:C:/old.txt");
    assert!(activated.contains("file:C:/old.txt"), "{activated}");
    world.wait_until(cx, |_| !world.shell.opened_paths.lock().unwrap().is_empty());
    assert_eq!(
        world.shell.opened_paths.lock().unwrap().as_slice(),
        ["C:/old.txt"]
    );
}

fn keystroke_event(key: &'static str) -> KeystrokeEvent {
    KeystrokeEvent {
        keystroke: Keystroke::parse(key).unwrap(),
        input_preference: InputPreference::KeyBindings,
        action: None,
        context_stack: Vec::new(),
    }
}

fn open_painted_file_rows(
    world: &World,
    cx: &mut VisualTestContext,
    rows: Vec<commandeer_core::palette::PaletteItem>,
) {
    apply(
        world,
        cx,
        PaletteAction::SetQuery {
            query: "@find report".into(),
        },
    );
    world.wait_until(cx, |palette| !palette.state.loading);
    apply(
        world,
        cx,
        PaletteAction::SetItems {
            target: CacheKey::Global,
            items: rows,
            preserve_selection: false,
        },
    );
    world.settle(cx);
}

fn process(pid: u32, name: &str) -> ProcessInfo {
    ProcessInfo {
        pid,
        name: name.to_string(),
        memory_bytes: 1024 * 1024,
        exe_path: None,
    }
}

fn process_mb(pid: u32, name: &str, memory_mb: u64) -> ProcessInfo {
    ProcessInfo {
        memory_bytes: memory_mb * 1024 * 1024,
        ..process(pid, name)
    }
}

fn process_kill_pids(vm: &ViewModel) -> Option<Vec<u32>> {
    process_kill_pids_for(vm, "process:kill:demo")
}

fn process_kill_pids_for(vm: &ViewModel, id: &str) -> Option<Vec<u32>> {
    vm.provider_results
        .iter()
        .find(|command| command.id == id)
        .and_then(|command| match &command.action {
            Some(CommandAction::KillProcess { pids, .. }) => Some(pids.clone()),
            _ => None,
        })
}

/// Publish new provider results through a scratch state so the palette's open
/// action panel and its pinned snapshot stay untouched.
fn refresh_engine_provider_results_only(
    world: &World,
    cx: &mut VisualTestContext,
    query: &str,
    ready: impl Fn(&ViewModel) -> bool,
) {
    cx.update(|_, cx| {
        world.palette.update(cx, |palette, _| {
            palette.engine.palette_shown(None);
            let mut scratch = commandeer_core::palette::initial_state();
            let _ = palette.engine.apply_action(
                &mut scratch,
                PaletteAction::SetQuery {
                    query: query.to_owned(),
                },
            );
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            loop {
                let _ = palette
                    .engine
                    .apply_action(&mut scratch, PaletteAction::RefreshProviderSearch);
                let vm = palette.engine.view_model(&scratch);
                if ready(&vm) {
                    break;
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "provider result refresh did not apply"
                );
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
        });
    });
}

/// Trigger a background process snapshot refresh and apply its provider
/// refresh in the same update as `after`, before GPUI can paint the new rows.
fn refresh_process_before_paint<T>(
    world: &World,
    cx: &mut VisualTestContext,
    mut ready: impl FnMut(&crate::palette::Palette) -> bool,
    after: impl FnOnce(
        &mut crate::palette::Palette,
        &mut gpui::Window,
        &mut gpui::Context<crate::palette::Palette>,
    ) -> T,
) -> T {
    cx.update(|window, cx| {
        world.palette.update(cx, |palette, cx| {
            palette.engine.palette_shown(None);
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            loop {
                palette.on_engine_event(
                    commandeer_engine::EngineEvent::Action(PaletteAction::RefreshProviderSearch),
                    window,
                    cx,
                );
                if ready(palette) {
                    break;
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "process snapshot refresh did not apply"
                );
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            after(palette, window, cx)
        })
    })
}

fn open_painted_process_row(
    world: &World,
    cx: &mut VisualTestContext,
    processes: Vec<ProcessInfo>,
) {
    world.processes.set(processes);
    world.show(cx);
    cx.simulate_input("kill demo");
    world.wait_until(cx, |palette| {
        process_kill_pids(&palette.vm) == Some(vec![1])
            && palette
                .vm
                .rows
                .iter()
                .any(|row| row.item.id.as_str() == "process:kill:demo")
    });
    world.settle(cx);
    assert_eq!(
        world.view(cx, |palette| process_kill_pids(&palette.shown_vm)),
        Some(vec![1])
    );
}

#[gpui::test]
fn unhandled_key_does_not_desync_selection_before_paint(cx: &mut TestAppContext) {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let (world, cx) = open_world(cx, Vec::new());
    world.show(cx);
    let a = file_item("C:/painted-a.txt");
    let b = file_item("C:/painted-b.txt");
    let c = file_item("C:/painted-c.txt");
    open_painted_file_rows(&world, cx, vec![a.clone(), b.clone()]);
    cx.simulate_keystrokes("down");
    world.settle(cx);
    assert_eq!(world.view(cx, |palette| palette.state.selected_index), 1);
    assert_eq!(
        world.view(cx, |palette| palette
            .shown_vm
            .selected_item
            .as_ref()
            .map(|item| item.id.clone())),
        Some("file:C:/painted-b.txt".into())
    );

    // Async replacement removes the selected row B and resets selection to 0
    // in a new two-row list. Ctrl+A is unhandled: it must not move state's
    // selection to the removed painted index.
    let (ctrl_a_handled, state_after, generation_before, generation_after) =
        cx.update(|window, cx| {
            world.palette.update(cx, |palette, cx| {
                palette.on_engine_event(
                    commandeer_engine::EngineEvent::Action(PaletteAction::SetItems {
                        target: CacheKey::Global,
                        items: vec![a, c],
                        preserve_selection: false,
                    }),
                    window,
                    cx,
                );
                let generation_before = palette.state.view_generation;
                let handled = palette.on_keystroke(&keystroke_event("ctrl-a"), window, cx);
                (
                    handled,
                    palette.state.selected_index,
                    generation_before,
                    palette.state.view_generation,
                )
            })
        });
    assert!(!ctrl_a_handled);
    assert_eq!(state_after, 0);
    assert_eq!(generation_after, generation_before);

    // Rendering adopts the new two-row list; Enter must run the highlighted
    // row, not the stale index that used to point at B.
    world.draw(cx);
    let (highlighted, selected_index, vm_index, state_index) = world.view(cx, |palette| {
        let vm = &palette.rendered_vm;
        (
            vm.rows[vm.selected_index].item.id.clone(),
            vm.selected_index,
            palette.vm.selected_index,
            palette.state.selected_index,
        )
    });
    assert_eq!(highlighted.as_str(), "file:C:/painted-a.txt");
    assert_eq!(selected_index, 0);
    assert_eq!(vm_index, 0);
    assert_eq!(state_index, 0);

    cx.simulate_keystrokes("enter");
    world.wait_until(cx, |_| !world.shell.opened_paths.lock().unwrap().is_empty());
    assert_eq!(
        world.shell.opened_paths.lock().unwrap().as_slice(),
        ["C:/painted-a.txt"]
    );
}

#[gpui::test]
fn enter_before_paint_runs_painted_process_pids(cx: &mut TestAppContext) {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let (world, cx) = open_world(cx, Vec::new());
    open_painted_process_row(&world, cx, vec![process(1, "demo")]);

    world
        .processes
        .set(vec![process(1, "demo"), process(2, "demo")]);

    let handled = refresh_process_before_paint(
        &world,
        cx,
        |palette| process_kill_pids(&palette.vm) == Some(vec![1, 2]),
        |palette, window, cx| {
            assert_eq!(process_kill_pids(&palette.shown_vm), Some(vec![1]));
            palette.on_keystroke(&keystroke_event("enter"), window, cx)
        },
    );
    assert!(handled);
    let processes = world.processes.clone();
    world.wait_until(cx, |_| !processes.killed.lock().unwrap().is_empty());
    assert_eq!(processes.killed.lock().unwrap().as_slice(), &[1]);
}

#[gpui::test]
fn enter_before_paint_runs_removed_dynamic_command(cx: &mut TestAppContext) {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let (world, cx) = open_world(cx, Vec::new());
    open_painted_process_row(&world, cx, vec![process(1, "demo")]);

    // The provider snapshot loses the row while the painted view still holds
    // the command; restore the live process list before Enter so its kill
    // verification can prove the painted command actually ran.
    world.processes.set(Vec::new());

    let handled = refresh_process_before_paint(
        &world,
        cx,
        |palette| process_kill_pids(&palette.vm).is_none(),
        |palette, window, cx| {
            assert_eq!(process_kill_pids(&palette.shown_vm), Some(vec![1]));
            world.processes.set(vec![process(1, "demo")]);
            palette.on_keystroke(&keystroke_event("enter"), window, cx)
        },
    );
    assert!(handled);
    let processes = world.processes.clone();
    world.wait_until(cx, |_| !processes.killed.lock().unwrap().is_empty());
    assert_eq!(processes.killed.lock().unwrap().as_slice(), &[1]);
}

#[gpui::test]
fn ctrl_k_before_paint_opens_actions_for_painted_command(cx: &mut TestAppContext) {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let (world, cx) = open_world(cx, Vec::new());
    open_painted_process_row(&world, cx, vec![process(1, "demo")]);

    world
        .processes
        .set(vec![process(1, "demo"), process(2, "demo")]);

    let (ctrl_k, opened, action_items, entered) = refresh_process_before_paint(
        &world,
        cx,
        |palette| process_kill_pids(&palette.vm) == Some(vec![1, 2]),
        |palette, window, cx| {
            assert_eq!(process_kill_pids(&palette.shown_vm), Some(vec![1]));
            let ctrl_k = palette.on_keystroke(&keystroke_event("ctrl-k"), window, cx);
            let opened = palette.state.action_panel.open;
            let items = palette.vm.action_panel.as_ref().map(|panel| {
                panel
                    .items
                    .iter()
                    .map(|item| item.id.clone())
                    .collect::<Vec<_>>()
            });
            let entered = palette.on_keystroke(&keystroke_event("enter"), window, cx);
            (ctrl_k, opened, items, entered)
        },
    );
    assert!(ctrl_k);
    assert!(opened);
    assert_eq!(action_items, Some(vec!["run".to_string()]));
    assert!(entered);
    let processes = world.processes.clone();
    world.wait_until(cx, |_| !processes.killed.lock().unwrap().is_empty());
    assert_eq!(processes.killed.lock().unwrap().as_slice(), &[1]);
}

#[gpui::test]
fn action_click_runs_painted_provider_snapshot_not_latest_search(cx: &mut TestAppContext) {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let (world, cx) = open_world(cx, Vec::new());
    open_painted_process_row(&world, cx, vec![process(1, "demo")]);
    cx.simulate_keystrokes("ctrl-k");
    world.draw(cx);
    assert!(world.view(cx, |palette| {
        palette
            .vm
            .action_panel
            .as_ref()
            .is_some_and(|panel| panel.items.len() == 1)
    }));

    // A refresh changes the live provider result to PIDs 1 and 2 while the
    // painted panel still holds the PID-1 snapshot.
    world
        .processes
        .set(vec![process(1, "demo"), process(2, "demo")]);
    refresh_engine_provider_results_only(&world, cx, "kill demo", |vm| {
        process_kill_pids(vm) == Some(vec![1, 2])
    });
    assert_eq!(
        world.view(cx, |palette| process_kill_pids(&palette.rendered_vm)),
        Some(vec![1])
    );
    assert!(world.view(cx, |palette| {
        palette.state.action_panel.open && palette.action_panel_snapshot.is_some()
    }));

    cx.update(|window, cx| {
        world.palette.update(cx, |palette, cx| {
            palette.on_action_click(0, window, cx);
        });
    });
    let processes = world.processes.clone();
    world.wait_until(cx, |_| !processes.killed.lock().unwrap().is_empty());
    assert_eq!(processes.killed.lock().unwrap().as_slice(), &[1]);
}

#[gpui::test]
fn stale_action_click_after_panel_reopened_for_other_row_runs_nothing(cx: &mut TestAppContext) {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let (world, cx) = open_world(cx, Vec::new());
    open_two_process_rows(&world, cx);
    cx.simulate_keystrokes("ctrl-k");
    world.draw(cx);

    // Before the next paint: close the panel, move to delta, reopen the panel
    // for it and click the still-painted demo panel. All in one update so no
    // frame runs in between.
    cx.update(|window, cx| {
        world.palette.update(cx, |palette, cx| {
            for key in ["escape", "down", "ctrl-k"] {
                assert!(palette.on_keystroke(&keystroke_event(key), window, cx));
            }
            let target = |vm: &ViewModel| {
                vm.action_panel
                    .as_ref()
                    .and_then(|panel| panel.target_id.as_ref())
                    .map(|id| id.as_str().to_owned())
            };
            assert_eq!(
                target(&palette.rendered_vm).as_deref(),
                Some("process:kill:demo")
            );
            assert_eq!(target(&palette.vm).as_deref(), Some("process:kill:delta"));
            palette.on_action_click(0, window, cx);
        });
    });
    world.settle(cx);
    assert!(world.processes.killed.lock().unwrap().is_empty());
    assert!(world.view(cx, |palette| palette.state.action_panel.open));
}

fn open_two_process_rows(world: &World, cx: &mut VisualTestContext) {
    world
        .processes
        .set(vec![process_mb(1, "demo", 2), process_mb(2, "delta", 1)]);
    world.show(cx);
    cx.simulate_input("kill de");
    world.wait_until(cx, |palette| {
        process_kill_pids_for(&palette.vm, "process:kill:demo") == Some(vec![1])
            && process_kill_pids_for(&palette.vm, "process:kill:delta") == Some(vec![2])
            && palette
                .vm
                .selected_item
                .as_ref()
                .is_some_and(|item| item.id.as_str() == "process:kill:demo")
    });
    world.settle(cx);
    world.draw(cx);
}

/// Open actions for process demo (PID 1), then adopt an async view model that
/// has removed demo and selected delta (PID 2) while the panel stays open.
fn move_action_panel_to_other_selected_row(world: &World, cx: &mut VisualTestContext) {
    cx.simulate_keystrokes("ctrl-k");
    world.draw(cx);
    assert_eq!(
        world.view(cx, |palette| palette
            .state
            .action_panel
            .target_item
            .as_ref()
            .map(|item| item.id.as_str().to_owned())),
        Some("process:kill:demo".to_owned())
    );
    cx.update(|window, cx| {
        world.palette.update(cx, |palette, cx| {
            let mut next = (*palette.vm).clone();
            let rows: Vec<_> = next
                .rows
                .iter()
                .filter(|row| row.item.id.as_str() == "process:kill:delta")
                .cloned()
                .collect();
            assert_eq!(rows.len(), 1);
            next.rows = Arc::new(rows);
            next.total_matches = 1;
            next.selected_index = 0;
            next.selected_item = Some(next.rows[0].item.clone());
            palette.adopt_async_vm(next, window, cx);
        });
    });
    world.draw(cx);
    assert!(world.view(cx, |palette| {
        palette.state.action_panel.open && palette.rendered_vm.action_panel.is_some()
    }));
    assert_eq!(
        world.view(cx, |palette| palette
            .rendered_vm
            .selected_item
            .as_ref()
            .map(|item| item.id.as_str().to_owned())),
        Some("process:kill:delta".to_owned())
    );
}

#[gpui::test]
fn action_panel_enter_stays_on_pinned_target_after_selection_moves(cx: &mut TestAppContext) {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let (world, cx) = open_world(cx, Vec::new());
    open_two_process_rows(&world, cx);
    move_action_panel_to_other_selected_row(&world, cx);

    cx.simulate_keystrokes("enter");
    let processes = world.processes.clone();
    world.wait_until(cx, |_| !processes.killed.lock().unwrap().is_empty());
    assert_eq!(processes.killed.lock().unwrap().as_slice(), &[1]);
}

#[gpui::test]
fn action_panel_click_stays_on_pinned_target_after_selection_moves(cx: &mut TestAppContext) {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let (world, cx) = open_world(cx, Vec::new());
    open_two_process_rows(&world, cx);
    move_action_panel_to_other_selected_row(&world, cx);

    let row = cx
        .debug_bounds("action-row-0")
        .expect("action panel row painted");
    cx.simulate_click(row.center(), Modifiers::default());
    let processes = world.processes.clone();
    world.wait_until(cx, |_| !processes.killed.lock().unwrap().is_empty());
    assert_eq!(processes.killed.lock().unwrap().as_slice(), &[1]);
}

#[gpui::test]
fn hide_reset_clears_rendered_provider_snapshot_and_action_panel_snapshot(cx: &mut TestAppContext) {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let (world, cx) = open_world(cx, Vec::new());
    open_painted_process_row(&world, cx, vec![process(1, "demo")]);
    cx.simulate_keystrokes("ctrl-k");
    world.draw(cx);
    assert!(world.view(cx, |palette| palette.action_panel_snapshot.is_some()));
    assert_eq!(
        world.view(cx, |palette| process_kill_pids(&palette.rendered_vm)),
        Some(vec![1])
    );

    world.intents.try_send(PaletteIntent::Toggle).unwrap();
    world.wait_until(cx, |palette| !palette.visible);
    let (snapshot, rendered_pids, vm_pids) = world.view(cx, |palette| {
        (
            palette.action_panel_snapshot.is_some(),
            process_kill_pids(&palette.rendered_vm),
            process_kill_pids(&palette.vm),
        )
    });
    assert!(!snapshot, "hide left the action panel snapshot populated");
    assert!(
        rendered_pids.is_none(),
        "hide left the previous provider snapshot on rendered_vm"
    );
    assert!(vm_pids.is_none());
}

#[gpui::test]
fn reorder_before_render_then_enter_runs_painted_identity(cx: &mut TestAppContext) {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let (world, cx) = open_world(cx, Vec::new());
    world.show(cx);
    let a = file_item("C:/painted-a.txt");
    let b = file_item("C:/painted-b.txt");
    open_painted_file_rows(&world, cx, vec![b.clone(), a.clone()]);

    cx.simulate_keystrokes("down");
    world.draw(cx);
    assert_eq!(world.view(cx, |palette| palette.state.selected_index), 1);
    assert_eq!(
        world.view(cx, |palette| palette
            .shown_vm
            .selected_item
            .as_ref()
            .map(|item| item.id.clone())),
        Some("file:C:/painted-a.txt".into())
    );

    // Async events reorder the current rows and leave state.selected_index at
    // 0 (A in the new order) while the painted selection is still A at index 1.
    // Handle Enter in the same update before any render can adopt the new VM.
    let (shown_before, vm_rows, state_index, handled) = cx.update(|window, cx| {
        world.palette.update(cx, |palette, cx| {
            palette.on_engine_event(
                commandeer_engine::EngineEvent::Action(PaletteAction::SetSelection { index: 0 }),
                window,
                cx,
            );
            palette.on_engine_event(
                commandeer_engine::EngineEvent::Action(PaletteAction::SetItems {
                    target: CacheKey::Global,
                    items: vec![a, b],
                    preserve_selection: true,
                }),
                window,
                cx,
            );
            let shown_before = palette
                .shown_vm
                .selected_item
                .as_ref()
                .map(|item| item.id.clone());
            let vm_rows = palette
                .vm
                .rows
                .iter()
                .map(|row| row.item.label.clone())
                .collect::<Vec<_>>();
            let state_index = palette.state.selected_index;
            let handled = palette.on_keystroke(&keystroke_event("enter"), window, cx);
            (shown_before, vm_rows, state_index, handled)
        })
    });
    assert_eq!(shown_before, Some("file:C:/painted-a.txt".into()));
    assert_eq!(vm_rows, ["painted-a.txt", "painted-b.txt"]);
    assert_eq!(state_index, 0);
    assert!(handled);
    world.wait_until(cx, |_| !world.shell.opened_paths.lock().unwrap().is_empty());
    assert_eq!(
        world.shell.opened_paths.lock().unwrap().as_slice(),
        ["C:/painted-a.txt"]
    );
}

#[gpui::test]
fn removed_before_render_then_enter_runs_painted_row(cx: &mut TestAppContext) {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let (world, cx) = open_world(cx, Vec::new());
    world.show(cx);
    let a = file_item("C:/painted-a.txt");
    let b = file_item("C:/painted-b.txt");
    open_painted_file_rows(&world, cx, vec![b.clone(), a]);

    cx.simulate_keystrokes("down");
    world.draw(cx);
    assert_eq!(world.view(cx, |palette| palette.state.selected_index), 1);

    // The painted selected row is removed, then Enter arrives before render.
    let (shown_before, vm_rows, state_index, handled) = cx.update(|window, cx| {
        world.palette.update(cx, |palette, cx| {
            palette.on_engine_event(
                commandeer_engine::EngineEvent::Action(PaletteAction::SetItems {
                    target: CacheKey::Global,
                    items: vec![b],
                    preserve_selection: false,
                }),
                window,
                cx,
            );
            let shown_before = palette
                .shown_vm
                .selected_item
                .as_ref()
                .map(|item| item.id.clone());
            let vm_rows = palette
                .vm
                .rows
                .iter()
                .map(|row| row.item.label.clone())
                .collect::<Vec<_>>();
            let state_index = palette.state.selected_index;
            let handled = palette.on_keystroke(&keystroke_event("enter"), window, cx);
            (shown_before, vm_rows, state_index, handled)
        })
    });
    assert_eq!(shown_before, Some("file:C:/painted-a.txt".into()));
    assert_eq!(vm_rows, ["painted-b.txt"]);
    assert_eq!(state_index, 0);
    assert!(handled);
    world.wait_until(cx, |_| !world.shell.opened_paths.lock().unwrap().is_empty());
    assert_eq!(
        world.shell.opened_paths.lock().unwrap().as_slice(),
        ["C:/painted-a.txt"]
    );
}

#[gpui::test]
fn ctrl_k_before_render_opens_actions_for_painted_row(cx: &mut TestAppContext) {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let (world, cx) = open_world(cx, Vec::new());
    world.show(cx);
    let a = file_item("C:/painted-a.txt");
    let b = file_item("C:/painted-b.txt");
    open_painted_file_rows(&world, cx, vec![b.clone(), a.clone()]);

    cx.simulate_keystrokes("down");
    world.draw(cx);
    assert_eq!(world.view(cx, |palette| palette.state.selected_index), 1);

    // Reorder to [A, B] while preserving the numeric index 1, which now points
    // at B even though A was the painted selected row. Open and execute the
    // action panel in the same update before any render.
    let (shown_before, state_before, vm_selected, ctrl_k, opened) = cx.update(|window, cx| {
        world.palette.update(cx, |palette, cx| {
            palette.on_engine_event(
                commandeer_engine::EngineEvent::Action(PaletteAction::SetItems {
                    target: CacheKey::Global,
                    items: vec![a, b],
                    preserve_selection: true,
                }),
                window,
                cx,
            );
            let shown_before = palette
                .shown_vm
                .selected_item
                .as_ref()
                .map(|item| item.id.clone());
            let state_before = palette.state.selected_index;
            let vm_selected = palette
                .vm
                .selected_item
                .as_ref()
                .map(|item| item.id.clone());
            let ctrl_k = palette.on_keystroke(&keystroke_event("ctrl-k"), window, cx);
            let opened = palette.state.action_panel.open;
            palette.on_keystroke(&keystroke_event("r"), window, cx);
            (shown_before, state_before, vm_selected, ctrl_k, opened)
        })
    });
    assert_eq!(shown_before, Some("file:C:/painted-a.txt".into()));
    assert_eq!(state_before, 1);
    assert_eq!(vm_selected, Some("file:C:/painted-b.txt".into()));
    assert!(ctrl_k);
    assert!(opened, "Ctrl+K must open the action panel");
    world.wait_until(cx, |_| !world.shell.revealed.lock().unwrap().is_empty());
    assert_eq!(
        world.shell.revealed.lock().unwrap().as_slice(),
        ["C:/painted-a.txt"]
    );
}

#[gpui::test]
fn arrow_before_render_moves_from_painted_selection(cx: &mut TestAppContext) {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let (world, cx) = open_world(cx, Vec::new());
    world.show(cx);
    let a = file_item("C:/painted-a.txt");
    let b = file_item("C:/painted-b.txt");
    let c = file_item("C:/painted-c.txt");
    open_painted_file_rows(&world, cx, vec![b.clone(), c.clone(), a]);

    cx.simulate_keystrokes("down down");
    world.draw(cx);
    assert_eq!(world.view(cx, |palette| palette.state.selected_index), 2);

    // Remove the painted selected row; current rows are [B, C] with index 0.
    // Arrow navigation still moves relative to the painted selection A.
    let (shown_before, state_before, handled, selected_after) = cx.update(|window, cx| {
        world.palette.update(cx, |palette, cx| {
            palette.on_engine_event(
                commandeer_engine::EngineEvent::Action(PaletteAction::SetItems {
                    target: CacheKey::Global,
                    items: vec![b, c],
                    preserve_selection: false,
                }),
                window,
                cx,
            );
            let shown_before = palette
                .shown_vm
                .selected_item
                .as_ref()
                .map(|item| item.id.clone());
            let state_before = palette.state.selected_index;
            let handled = palette.on_keystroke(&keystroke_event("up"), window, cx);
            let selected_after = palette
                .vm
                .selected_item
                .as_ref()
                .map(|item| item.id.clone());
            (shown_before, state_before, handled, selected_after)
        })
    });
    assert_eq!(shown_before, Some("file:C:/painted-a.txt".into()));
    assert_eq!(state_before, 0);
    assert!(handled);
    assert_eq!(selected_after, Some("file:C:/painted-c.txt".into()));
}

#[gpui::test]
fn escape_layers_form_step_and_root(cx: &mut TestAppContext) {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let (world, cx) = open_world(cx, vec![script("Alpha", "C:/synthetic/alpha.ps1")]);
    world.show(cx);
    world.wait_until(cx, |palette| !palette.vm.rows.is_empty());
    world.draw(cx);
    open_settings_flow(&world, cx, "scripts directory");
    cx.simulate_keystrokes("enter");
    world.wait_until(cx, |palette| {
        palette.vm.is_form_step && palette.form.is_some()
    });
    world.draw(cx);
    cx.simulate_keystrokes("escape");
    world.wait_until(cx, |palette| {
        !palette.vm.is_form_step && palette.state.step_stack.len() == 1
    });
    world.draw(cx);
    cx.simulate_keystrokes("escape");
    world.wait_until(cx, |palette| palette.state.step_stack.is_empty());
    world.draw(cx);
    cx.simulate_keystrokes("escape");
    world.wait_until(cx, |palette| !palette.visible);
}

#[gpui::test]
fn ctrl_k_action_panel_escape_and_shortcut(cx: &mut TestAppContext) {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let (world, cx) = open_world(cx, Vec::new());
    world.show(cx);
    apply(
        &world,
        cx,
        PaletteAction::SetQuery {
            query: "@find report".into(),
        },
    );
    world.wait_until(cx, |palette| !palette.state.loading);
    apply(
        &world,
        cx,
        PaletteAction::SetItems {
            target: CacheKey::Global,
            items: vec![file_item("C:/old.txt")],
            preserve_selection: false,
        },
    );
    world.draw(cx);
    cx.simulate_keystrokes("ctrl-k");
    world.draw(cx);
    assert!(world.view(cx, |palette| palette.vm.action_panel.is_some()));
    cx.simulate_keystrokes("escape");
    world.draw(cx);
    assert!(world.view(cx, |palette| palette.vm.action_panel.is_none()));
    assert!(world.view(cx, |palette| palette.visible));
    cx.simulate_keystrokes("ctrl-k down");
    world.draw(cx);
    assert_eq!(
        world.view(cx, |palette| palette
            .vm
            .action_panel
            .as_ref()
            .map(|panel| panel.effective_index)),
        Some(1)
    );
    cx.simulate_keystrokes("r");
    world.wait_until(cx, |_| !world.shell.revealed.lock().unwrap().is_empty());
    assert_eq!(
        world.shell.revealed.lock().unwrap().as_slice(),
        ["C:/old.txt"]
    );
}

#[gpui::test]
fn confirm_keys_accept_cancel_and_remember(cx: &mut TestAppContext) {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let (world, cx) = open_world(cx, Vec::new());
    world.show(cx);
    apply(
        &world,
        cx,
        PaletteAction::RequestConfirm {
            options: ConfirmOptions {
                key: Some("test-confirm".into()),
                message: "Proceed?".into(),
                detail: None,
                confirm_label: None,
                cancel_label: None,
                danger: false,
            },
        },
    );
    world.draw(cx);
    assert!(world.view(cx, |palette| palette.vm.confirm.is_some()));
    cx.simulate_keystrokes("space");
    world.draw(cx);
    assert!(world.view(cx, |palette| {
        palette
            .vm
            .confirm
            .as_ref()
            .is_some_and(|pending| pending.remember)
    }));
    cx.simulate_keystrokes("enter");
    world.wait_until(cx, |palette| palette.vm.confirm.is_none());
    world.wait_until(cx, |_| {
        world
            .prefs
            .suppressed
            .lock()
            .unwrap()
            .iter()
            .any(|key| key == "test-confirm")
    });
    apply(
        &world,
        cx,
        PaletteAction::RequestConfirm {
            options: ConfirmOptions {
                key: None,
                message: "Cancel?".into(),
                detail: None,
                confirm_label: None,
                cancel_label: None,
                danger: false,
            },
        },
    );
    world.draw(cx);
    cx.simulate_keystrokes("tab");
    world.draw(cx);
    assert_eq!(
        world.view(cx, |palette| palette
            .vm
            .confirm
            .as_ref()
            .map(|pending| pending.focus)),
        Some(commandeer_core::palette::ConfirmFocus::Cancel)
    );
    cx.simulate_keystrokes("enter");
    world.wait_until(cx, |palette| palette.vm.confirm.is_none());
    apply(
        &world,
        cx,
        PaletteAction::RequestConfirm {
            options: ConfirmOptions {
                key: None,
                message: "Escape?".into(),
                detail: None,
                confirm_label: None,
                cancel_label: None,
                danger: false,
            },
        },
    );
    world.draw(cx);
    cx.simulate_keystrokes("escape");
    world.wait_until(cx, |palette| palette.vm.confirm.is_none());
    assert!(world.view(cx, |palette| palette.visible));
}

#[gpui::test]
fn form_cancel_and_submit(cx: &mut TestAppContext) {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let (world, cx) = open_world(cx, Vec::new());
    world.show(cx);
    open_settings_flow(&world, cx, "scripts directory");
    cx.simulate_keystrokes("enter");
    world.wait_until(cx, |palette| {
        palette.vm.is_form_step && palette.form.is_some()
    });
    world.draw(cx);
    cx.simulate_keystrokes("escape");
    world.wait_until(cx, |palette| {
        !palette.vm.is_form_step && palette.state.step_stack.len() == 1
    });
    world.draw(cx);
    cx.simulate_keystrokes("enter");
    world.wait_until(cx, |palette| {
        palette.vm.is_form_step && palette.form.is_some()
    });
    world.draw(cx);
    cx.simulate_keystrokes("ctrl-enter");
    world.wait_until(cx, |_| !world.config.writes.lock().unwrap().is_empty());
    world.wait_until(cx, |palette| !palette.visible);
    let writes = world.config.writes.lock().unwrap();
    assert_eq!(writes.last().unwrap().scripts_dir, "C:/synthetic/scripts");
}

#[gpui::test]
fn slider_keys_apply_live_and_enter_pops(cx: &mut TestAppContext) {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let (world, cx) = open_world(cx, Vec::new());
    world.show(cx);
    open_settings_flow(&world, cx, "window transparency");
    cx.simulate_keystrokes("enter");
    world.wait_until(cx, |palette| {
        palette.vm.is_slider_step && palette.vm.slider.is_some()
    });
    world.draw(cx);
    let before = world.view(cx, |palette| palette.state.slider_value);
    cx.simulate_keystrokes("right");
    world.draw(cx);
    let after = world.view(cx, |palette| palette.state.slider_value);
    assert!(after > before, "{before} -> {after}");
    world.wait_until(cx, |palette| palette.transparency.is_some());
    cx.simulate_keystrokes("enter");
    world.wait_until(cx, |palette| {
        !palette.vm.is_slider_step && palette.state.step_stack.len() == 1
    });
    world.draw(cx);
}

#[gpui::test]
fn pointer_hover_and_click_target_painted_rows(cx: &mut TestAppContext) {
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
            palette.on_row_hover(1, window, cx);
        });
    });
    world.draw(cx);
    assert_eq!(world.view(cx, |palette| palette.state.selected_index), 1);
    cx.update(|window, cx| {
        world.palette.update(cx, |palette, cx| {
            palette.on_row_click(1, window, cx);
        });
    });
    world.wait_until(cx, |_| !world.scripts.runs.lock().unwrap().is_empty());
    assert_eq!(
        world.scripts.runs.lock().unwrap().as_slice(),
        ["C:/synthetic/beta.ps1"]
    );
}

#[gpui::test]
fn input_select_all_paste_and_undo_pass_through(cx: &mut TestAppContext) {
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
    cx.simulate_keystrokes("ctrl-a");
    cx.simulate_input("beta");
    world.draw(cx);
    assert_eq!(
        world.view(cx, |palette| palette.state.query.clone()),
        "beta"
    );
    cx.write_to_clipboard(gpui::ClipboardItem::new_string("alpha".into()));
    cx.simulate_keystrokes("ctrl-a ctrl-v");
    world.draw(cx);
    assert_eq!(
        world.view(cx, |palette| palette.state.query.clone()),
        "alpha"
    );
    cx.simulate_keystrokes("ctrl-z");
    world.draw(cx);
    assert_eq!(
        world.view(cx, |palette| palette.state.query.clone()),
        "beta"
    );
}

#[gpui::test]
fn external_toggle_settles_pending_confirmation(cx: &mut TestAppContext) {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let (world, cx) = open_world(cx, Vec::new());
    world.show(cx);
    apply(
        &world,
        cx,
        PaletteAction::RequestConfirm {
            options: ConfirmOptions {
                key: None,
                message: "Dismiss?".into(),
                detail: None,
                confirm_label: None,
                cancel_label: None,
                danger: false,
            },
        },
    );
    world.draw(cx);
    assert!(world.view(cx, |palette| palette.vm.confirm.is_some()));
    world.intents.try_send(PaletteIntent::Toggle).unwrap();
    world.wait_until(cx, |palette| {
        !palette.visible && palette.vm.confirm.is_none()
    });
    assert!(world.view(cx, |palette| palette.state.confirmation.pending.is_none()));
}

/// A point in the result row at `index` of a root list.
fn row_point(index: usize) -> gpui::Point<gpui::Pixels> {
    use crate::views::layout::{RESULT_ROW_HEIGHT, SEARCH_HEIGHT};
    point(
        px(100.),
        px(SEARCH_HEIGHT + RESULT_ROW_HEIGHT * (index as f32 + 0.75)),
    )
}

// Real mouse events go through GPUI's dispatch, where the window is already in
// use; calling the handlers directly would hide a listener that cannot run.
#[gpui::test]
fn real_mouse_events_hover_and_run_rows(cx: &mut TestAppContext) {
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
    cx.simulate_mouse_move(row_point(1), None, Modifiers::default());
    assert_eq!(world.view(cx, |palette| palette.state.selected_index), 1);
    let label = world.view(cx, |palette| palette.vm.rows[1].item.label.clone());
    world.draw(cx);
    cx.simulate_click(row_point(1), Modifiers::default());
    world.wait_until(cx, |_| !world.scripts.runs.lock().unwrap().is_empty());
    let expected = format!("C:/synthetic/{}.ps1", label.to_lowercase());
    assert_eq!(
        world.scripts.runs.lock().unwrap().as_slice(),
        [expected.as_str()]
    );
}

#[gpui::test]
fn overlays_keep_the_mouse_from_the_rows_behind(cx: &mut TestAppContext) {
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
    apply(
        &world,
        cx,
        PaletteAction::RequestConfirm {
            options: ConfirmOptions {
                key: Some("danger".into()),
                message: "Delete?".into(),
                detail: None,
                confirm_label: None,
                cancel_label: None,
                danger: true,
            },
        },
    );
    world.draw(cx);
    let overlay = cx
        .debug_bounds("confirm-overlay")
        .expect("confirm overlay must paint");
    let row_bounds = cx
        .debug_bounds("result-row-1")
        .expect("result row must paint");
    let backdrop = point(overlay.left() + px(8.), row_bounds.center().y);
    assert!(overlay.contains(&backdrop));
    assert!(row_bounds.contains(&backdrop));
    cx.simulate_mouse_move(backdrop, None, Modifiers::default());
    cx.simulate_click(backdrop, Modifiers::default());
    assert!(world.view(cx, |palette| palette.state.confirmation.pending.is_some()));
    assert_eq!(world.view(cx, |palette| palette.state.selected_index), 0);
    cx.simulate_keystrokes("escape");
    world.draw(cx);

    // Use a row without a detail pane so its hitbox spans under the panel.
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
            target: commandeer_core::palette::CacheKey::Global,
            items: vec![file_item("C:/synthetic/payload.bin")],
            preserve_selection: false,
        },
    );
    world.draw(cx);
    assert!(!world.view(cx, |palette| palette.vm.detail_visible));
    cx.simulate_keystrokes("ctrl-k");
    world.draw(cx);
    assert!(world.view(cx, |palette| palette.state.action_panel.open));
    let panel_bounds = cx
        .debug_bounds("palette-action-panel")
        .expect("action panel must paint");
    let row_bounds = cx
        .debug_bounds("result-row-0")
        .expect("result row must paint");
    // The point is inside the panel's left padding (no action-row child) and
    // also inside the result row behind it. Only the panel's `.occlude()`
    // hitbox keeps the click from reaching that row.
    let overlap = point(panel_bounds.left() + px(2.), row_bounds.center().y);
    assert!(
        panel_bounds.contains(&overlap),
        "overlap={overlap:?} panel={panel_bounds:?} row={row_bounds:?}"
    );
    assert!(
        row_bounds.contains(&overlap),
        "overlap={overlap:?} panel={panel_bounds:?} row={row_bounds:?}"
    );
    cx.simulate_click(overlap, Modifiers::default());
    // A row click would close the panel and open the file.
    assert!(world.view(cx, |palette| palette.state.action_panel.open));
    assert!(world.view(cx, |palette| palette.state.pending_operation.is_none()));
    assert!(world.shell.opened_paths.lock().unwrap().is_empty());
}

#[gpui::test]
fn text_delivered_before_open_intent_is_kept(cx: &mut TestAppContext) {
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
    // A character message reaches the input while the palette is still
    // hidden and the Toggle intent is queued.
    cx.update(|window, cx| {
        world.palette.update(cx, |palette, cx| {
            palette.input.update(cx, |input, cx| {
                input.replace_text_in_range(None, "alp", window, cx);
            });
        });
    });
    assert!(!world.view(cx, |palette| palette.visible));
    world.intents.try_send(PaletteIntent::Toggle).unwrap();
    world.wait_until(cx, |palette| {
        palette.visible && palette.state.query == "alp"
    });
    let state_query = world.view(cx, |palette| palette.state.query.clone());
    let input_query = cx.read(|app| {
        let palette = world.palette.read(app);
        palette.input.read(app).query().to_owned()
    });
    assert_eq!(input_query, "alp");
    assert_eq!(state_query, "alp");
    world.draw(cx);
    assert_eq!(
        world.view(cx, |palette| palette
            .vm
            .rows
            .first()
            .map(|row| row.item.label.clone())),
        Some("Alpha".to_owned())
    );
}

#[gpui::test]
fn calculator_step_previews_what_is_typed(cx: &mut TestAppContext) {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let (world, cx) = open_world(cx, Vec::new());
    world.show(cx);
    world.wait_until(cx, |palette| {
        palette
            .engine
            .catalog()
            .find("builtin:calculator")
            .is_some()
    });
    cx.simulate_input("calculator");
    world.draw(cx);
    cx.simulate_keystrokes("enter");
    world.wait_until(cx, |palette| palette.vm.is_input_step);
    world.draw(cx);
    cx.simulate_input("2+2");
    world.draw(cx);
    let preview = world.view(cx, |palette| palette.vm.live_preview.clone());
    assert!(preview.is_some_and(|preview| preview.copy == "4"));
}

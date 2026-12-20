//! Headless accessibility, key navigation and focus-management regressions.

use std::{rc::Rc, sync::Arc};

use commandeer_core::{
    palette::{CacheKey, ConfirmOptions, PaletteAction, PaletteItem, Step, StepKind},
    perf::{self, Mark},
};
use commandeer_engine::ViewModelRow;
use gpui::{Focusable, Role, TestAppContext, VisualTestContext, px};
use serde_json::Value;

use super::support::*;
use crate::{
    palette::HudState,
    views::{ActiveDescendant, ToastKind, layout::RESULT_ROW_HEIGHT},
};

fn item(index: usize) -> PaletteItem {
    PaletteItem {
        id: format!("item:{index}").into(),
        label: format!("Item {index:02}"),
        icon: "file".into(),
        ..Default::default()
    }
}

fn show_step(
    world: &World,
    cx: &mut VisualTestContext,
    id: &str,
    kind: StepKind,
    items: Vec<PaletteItem>,
) {
    apply(
        world,
        cx,
        PaletteAction::PushStep {
            step: Step::new(id, "List", "Search...", kind),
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

/// Let the startup catalog refresh finish before injecting test state so a
/// late `SetItems` event cannot race the state under test.
fn wait_for_startup(world: &World, cx: &mut VisualTestContext) {
    world.wait_until(cx, |palette| palette.engine.catalog().revision > 0);
    world.settle(cx);
    world.settle(cx);
}

fn active_descendant(cx: &mut VisualTestContext, world: &World) -> Option<ActiveDescendant> {
    cx.read(|app| {
        world
            .palette
            .read(app)
            .input
            .read(app)
            .active_descendant()
            .cloned()
    })
}

fn a11y_tree(cx: &mut VisualTestContext) -> Value {
    let json = cx
        .update(|window, _| window.debug_a11y_tree_json())
        .expect("accessibility tree must be captured while active");
    serde_json::from_str(&json).expect("valid a11y tree json")
}

fn focused_node(tree: &Value) -> Option<&Value> {
    let focus = tree.get("gpui_focus")?.as_str()?;
    tree.get("nodes")?.get(focus)
}

fn aria<'a>(node: &'a Value, key: &str) -> Option<&'a Value> {
    node.get("aria")?.get(key)
}

fn nodes_with_role<'a>(tree: &'a Value, role: &str) -> Vec<&'a Value> {
    tree.get("nodes")
        .and_then(Value::as_object)
        .into_iter()
        .flat_map(|nodes| nodes.values())
        .filter(|node| aria(node, "role").and_then(Value::as_str) == Some(role))
        .collect()
}

fn synthetic_nodes<'a>(tree: &'a Value, role: &str) -> Vec<&'a Value> {
    nodes_with_role(tree, role)
        .into_iter()
        .filter(|node| node.get("synthetic").and_then(Value::as_bool) == Some(true))
        .collect()
}

#[gpui::test]
fn active_descendant_and_row_semantics_follow_arrows(cx: &mut TestAppContext) {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let (world, cx) = open_world(cx, Vec::new());
    world.show(cx);
    wait_for_startup(&world, cx);
    let mut rows = vec![
        item(0),
        PaletteItem {
            label: "Beta".into(),
            sublabel: Some("notes.md".into()),
            accessories: vec![commandeer_core::palette::PaletteAccessory {
                text: Some("Ctrl+B".into()),
                ..Default::default()
            }],
            running: true,
            is_folder: true,
            ..item(1)
        },
        item(2),
    ];
    rows[1].id = "item:1".into();
    show_step(&world, cx, "a11y-list", StepKind::List, rows);
    cx.simulate_accessibility_activation();
    world.draw(cx);

    let first = active_descendant(cx, &world).expect("selected row is exposed");
    assert_eq!(first.label.as_ref(), "Item 00");
    assert_eq!(first.role, Role::ListBoxOption);
    assert_eq!((first.position, first.size), (1, 3));

    let tree = a11y_tree(cx);
    let options = nodes_with_role(&tree, "ListBoxOption");
    assert!(
        options.len() >= 4,
        "expected 3 rows plus the synthetic active descendant: {tree:#}"
    );
    let beta = options
        .iter()
        .find(|node| aria(node, "label").and_then(Value::as_str) == Some("Beta"))
        .expect("Beta row node");
    assert_eq!(
        aria(beta, "description").and_then(Value::as_str),
        Some("notes.md, Ctrl+B, Running, Folder")
    );
    assert_eq!(
        aria(beta, "position_in_set").and_then(Value::as_u64),
        Some(2)
    );
    assert_eq!(aria(beta, "size_of_set").and_then(Value::as_u64), Some(3));
    let synthetic = synthetic_nodes(&tree, "ListBoxOption");
    assert_eq!(synthetic.len(), 1, "one active descendant node: {tree:#}");
    assert_eq!(
        aria(synthetic[0], "label").and_then(Value::as_str),
        Some("Item 00")
    );
    let input_id = tree
        .get("gpui_focus")
        .and_then(Value::as_str)
        .expect("input keeps real focus");
    let nodes = tree.get("nodes").and_then(Value::as_object).unwrap();
    assert_eq!(
        aria(&nodes[input_id], "role").and_then(Value::as_str),
        Some("TextInput")
    );
    let (synthetic_id, _) = nodes
        .iter()
        .find(|(_, node)| {
            node.get("synthetic").and_then(Value::as_bool) == Some(true)
                && aria(node, "label").and_then(Value::as_str) == Some("Item 00")
        })
        .expect("synthetic node id");
    assert!(
        nodes[input_id]
            .get("children")
            .and_then(Value::as_array)
            .is_some_and(|children| children.iter().any(|id| id.as_str() == Some(synthetic_id))),
        "active descendant must be a child of the focused input: {tree:#}"
    );

    cx.simulate_keystrokes("down");
    world.draw(cx);
    let second = active_descendant(cx, &world).expect("selection moved");
    assert_eq!(second.label.as_ref(), "Beta");
    assert_eq!((second.position, second.size), (2, 3));
    assert_ne!(second.key, first.key);
    let tree = a11y_tree(cx);
    let synthetic = synthetic_nodes(&tree, "ListBoxOption");
    assert_eq!(synthetic.len(), 1);
    assert_eq!(
        aria(synthetic[0], "label").and_then(Value::as_str),
        Some("Beta")
    );
    assert_eq!(
        aria(synthetic[0], "description").and_then(Value::as_str),
        Some("notes.md, Ctrl+B, Running, Folder")
    );
    assert_eq!(
        aria(synthetic[0], "selected").and_then(Value::as_bool),
        Some(true)
    );
    let beta = nodes_with_role(&tree, "ListBoxOption")
        .into_iter()
        .find(|node| aria(node, "label").and_then(Value::as_str) == Some("Beta"))
        .unwrap();
    assert_eq!(aria(beta, "selected").and_then(Value::as_bool), Some(true));

    cx.simulate_keystrokes("up");
    world.draw(cx);
    assert_eq!(
        active_descendant(cx, &world).unwrap().label.as_ref(),
        "Item 00"
    );
}

#[gpui::test]
fn action_panel_exposes_selected_action_as_active_descendant(cx: &mut TestAppContext) {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let (world, cx) = open_world(cx, Vec::new());
    world.show(cx);
    wait_for_startup(&world, cx);
    apply(
        &world,
        cx,
        PaletteAction::SetQuery {
            query: "@find payload".into(),
        },
    );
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
    cx.simulate_accessibility_activation();
    world.draw(cx);
    cx.simulate_keystrokes("ctrl-k");
    world.draw(cx);
    let (label, index, len) = world.view(cx, |palette| {
        let panel = palette.vm.action_panel.as_ref().expect("action panel");
        let index = panel.effective_index;
        (panel.items[index].label.clone(), index, panel.items.len())
    });
    let active = active_descendant(cx, &world).expect("action item is active");
    assert_eq!(active.role, Role::MenuItem);
    assert_eq!(active.label.as_ref(), label);
    assert_eq!((active.position, active.size), (index + 1, len));
    let tree = a11y_tree(cx);
    let synthetic = synthetic_nodes(&tree, "MenuItem");
    assert_eq!(synthetic.len(), 1, "action active descendant: {tree:#}");
    assert_eq!(
        aria(synthetic[0], "label").and_then(Value::as_str),
        Some(label.as_str())
    );
    assert_eq!(
        aria(synthetic[0], "position_in_set").and_then(Value::as_u64),
        Some(index as u64 + 1)
    );

    cx.simulate_keystrokes("down");
    world.draw(cx);
    let next = active_descendant(cx, &world).expect("action selection moved");
    assert_eq!(next.role, Role::MenuItem);
    assert_eq!((next.position, next.size), (index + 2, len));
    assert_ne!(next.key, active.key);
}

#[gpui::test]
fn page_keys_scroll_the_list_and_ctrl_home_end_jump(cx: &mut TestAppContext) {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let (world, cx) = open_world(cx, Vec::new());
    world.show(cx);
    wait_for_startup(&world, cx);
    let items = (0..40).map(item).collect();
    show_step(&world, cx, "a11y-list-paging", StepKind::List, items);
    world.draw(cx);
    let page_size = {
        let height = crate::views::layout::results_list_height(40);
        ((height - 8.0) / RESULT_ROW_HEIGHT).floor() as usize
    };
    assert_eq!(page_size, 13);

    let scroll_before = perf::count(Mark::Scroll);
    cx.simulate_keystrokes("pagedown");
    world.draw(cx);
    assert_eq!(
        world.view(cx, |palette| palette.state.selected_index),
        page_size
    );
    assert!(perf::count(Mark::Scroll) > scroll_before);
    let offset = world.view(cx, |palette| {
        palette.list_scroll.0.borrow().base_handle.offset().y
    });
    assert!(
        offset < px(0.),
        "PageDown must scroll the selected row into view: {offset:?}"
    );
    let active = active_descendant(cx, &world).unwrap();
    assert_eq!(active.position, page_size + 1);
    assert_eq!(active.size, 40);

    cx.simulate_keystrokes("pageup");
    world.draw(cx);
    assert_eq!(world.view(cx, |palette| palette.state.selected_index), 0);

    let scroll_before = perf::count(Mark::Scroll);
    cx.simulate_keystrokes("ctrl-end");
    world.draw(cx);
    assert_eq!(world.view(cx, |palette| palette.state.selected_index), 39);
    assert!(perf::count(Mark::Scroll) > scroll_before);
    assert_eq!(active_descendant(cx, &world).unwrap().position, 40);

    cx.simulate_keystrokes("ctrl-home");
    world.draw(cx);
    assert_eq!(world.view(cx, |palette| palette.state.selected_index), 0);
}

#[gpui::test]
fn plain_home_and_end_keep_editing_the_query(cx: &mut TestAppContext) {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let (world, cx) = open_world(cx, vec![script("Alpha", "C:/synthetic/alpha.ps1")]);
    world.show(cx);
    world.wait_until(cx, |palette| !palette.vm.rows.is_empty());
    world.settle(cx);
    cx.simulate_input("abc");
    world.draw(cx);
    cx.simulate_keystrokes("home");
    cx.simulate_input("x");
    world.draw(cx);
    assert_eq!(
        world.view(cx, |palette| palette.state.query.clone()),
        "xabc"
    );
    cx.simulate_keystrokes("end");
    cx.simulate_input("y");
    world.draw(cx);
    assert_eq!(
        world.view(cx, |palette| palette.state.query.clone()),
        "xabcy"
    );
}

#[gpui::test]
fn grid_page_keys_move_selection_and_request_scroll(cx: &mut TestAppContext) {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let (world, cx) = open_world(cx, Vec::new());
    world.show(cx);
    wait_for_startup(&world, cx);
    let items = (0..24).map(item).collect();
    show_step(
        &world,
        cx,
        "a11y-grid-paging",
        StepKind::Grid { columns: Some(3) },
        items,
    );
    cx.simulate_accessibility_activation();
    world.draw(cx);
    assert_eq!(world.view(cx, |palette| palette.vm.rows.len()), 24);
    assert_eq!(world.view(cx, |palette| palette.state.selected_index), 0);

    let scroll_before = perf::count(Mark::Scroll);
    cx.simulate_keystrokes("pagedown");
    world.draw(cx);
    let selected = world.view(cx, |palette| palette.state.selected_index);
    assert!(
        selected > 0,
        "PageDown moved no grid selection (rows={}, grid={:?})",
        world.view(cx, |palette| palette.vm.rows.len()),
        world.view(cx, |palette| {
            (
                palette.geometry.results_height(),
                palette.geometry.window_height,
                palette.vm.is_grid_step,
            )
        })
    );
    assert_eq!(
        selected % 3,
        0,
        "grid page keeps the column (selected={selected})"
    );
    assert!(perf::count(Mark::Scroll) > scroll_before);
    let active = active_descendant(cx, &world).unwrap();
    assert_eq!(active.role, Role::ListBoxOption);
    assert_eq!(active.label.as_ref(), format!("Item {selected:02}"));
    assert_eq!(active.position, selected + 1);
    assert_eq!(active.size, 24);
    let tree = a11y_tree(cx);
    let synthetic = synthetic_nodes(&tree, "ListBoxOption");
    assert_eq!(synthetic.len(), 1, "grid active descendant: {tree:#}");
    assert_eq!(
        aria(synthetic[0], "label").and_then(Value::as_str),
        Some(format!("Item {selected:02}").as_str())
    );

    cx.simulate_keystrokes("pageup");
    world.draw(cx);
    assert_eq!(world.view(cx, |palette| palette.state.selected_index), 0);
    cx.simulate_keystrokes("ctrl-end");
    world.draw(cx);
    assert_eq!(world.view(cx, |palette| palette.state.selected_index), 23);
    cx.simulate_keystrokes("ctrl-home");
    world.draw(cx);
    assert_eq!(world.view(cx, |palette| palette.state.selected_index), 0);
}

#[gpui::test]
fn enter_after_pagedown_runs_the_selected_row(cx: &mut TestAppContext) {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let scripts: Vec<_> = (0..30)
        .map(|index| {
            script(
                &format!("Command {index:02}"),
                &format!("C:/synthetic/command-{index:02}.ps1"),
            )
        })
        .collect();
    let (world, cx) = open_world(cx, scripts);
    world.show(cx);
    world.wait_until(cx, |palette| palette.vm.rows.len() >= 30);
    cx.simulate_input("Command");
    world.wait_until(cx, |palette| palette.vm.rows.len() == 30);
    world.settle(cx);
    world.draw(cx);
    let scroll_before = perf::count(Mark::Scroll);
    cx.simulate_keystrokes("pagedown");
    world.draw(cx);
    let selected = world.view(cx, |palette| palette.state.selected_index);
    assert_eq!(selected, 13);
    assert!(perf::count(Mark::Scroll) > scroll_before);
    let label = world.view(cx, |palette| {
        palette.vm.rows[palette.state.selected_index]
            .item
            .label
            .clone()
    });
    assert_eq!(label, "Command 13");
    cx.simulate_keystrokes("enter");
    world.wait_until(cx, |_| !world.scripts.runs.lock().unwrap().is_empty());
    assert_eq!(
        world.scripts.runs.lock().unwrap().as_slice(),
        ["C:/synthetic/command-13.ps1"]
    );
}

#[gpui::test]
fn confirm_dialog_focus_cycle_restore_and_a11y_tree(cx: &mut TestAppContext) {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let (world, cx) = open_world(cx, Vec::new());
    world.show(cx);
    wait_for_startup(&world, cx);
    cx.simulate_accessibility_activation();
    world.draw(cx);
    let input_handle = cx.update(|_, cx| {
        let input = world.palette.read(cx).input.clone();
        input.read(cx).focus_handle(cx)
    });
    assert!(cx.update(|window, _| input_handle.is_focused(window)));

    apply(
        &world,
        cx,
        PaletteAction::RequestConfirm {
            options: ConfirmOptions {
                key: Some("a11y-delete".into()),
                message: "Delete item?".into(),
                detail: Some("This cannot be undone.".into()),
                confirm_label: Some("Delete".into()),
                cancel_label: Some("Cancel".into()),
                danger: true,
            },
        },
    );
    world.draw(cx);
    assert_eq!(
        world.view(cx, |palette| palette
            .vm
            .confirm
            .as_ref()
            .map(|pending| pending.focus)),
        Some(commandeer_core::palette::ConfirmFocus::Confirm)
    );
    let handles = world.view(cx, |palette| {
        palette
            .redraw
            .confirm_handles
            .clone()
            .expect("confirm focus handles")
    });
    assert!(cx.update(|window, _| handles.confirm.is_focused(window)));
    let tree = a11y_tree(cx);
    let dialog = nodes_with_role(&tree, "Dialog");
    assert_eq!(dialog.len(), 1, "one dialog node: {tree:#}");
    assert_eq!(
        aria(dialog[0], "label").and_then(Value::as_str),
        Some("Delete item?")
    );
    assert_eq!(
        aria(dialog[0], "description").and_then(Value::as_str),
        Some("This cannot be undone.")
    );
    let checkbox = nodes_with_role(&tree, "CheckBox");
    assert_eq!(checkbox.len(), 1);
    assert_eq!(
        aria(checkbox[0], "label").and_then(Value::as_str),
        Some("Don't ask again")
    );
    let focused = focused_node(&tree).expect("focused node");
    assert_eq!(
        aria(focused, "label").and_then(Value::as_str),
        Some("Delete")
    );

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
    assert!(cx.update(|window, _| handles.cancel.is_focused(window)));
    let tree = a11y_tree(cx);
    assert_eq!(
        aria(focused_node(&tree).unwrap(), "label").and_then(Value::as_str),
        Some("Cancel")
    );

    cx.simulate_keystrokes("shift-tab");
    world.draw(cx);
    assert!(cx.update(|window, _| handles.confirm.is_focused(window)));
    cx.simulate_keystrokes("tab");
    world.draw(cx);
    assert!(cx.update(|window, _| handles.cancel.is_focused(window)));
    assert!(
        cx.update(
            |window, _| handles.cancel.is_focused(window) || handles.confirm.is_focused(window)
        ),
        "Tab must stay inside the dialog"
    );

    cx.simulate_keystrokes("escape");
    world.draw(cx);
    assert!(world.view(cx, |palette| palette.vm.confirm.is_none()));
    assert!(world.view(cx, |palette| palette.visible));
    assert!(
        cx.update(|window, _| input_handle.is_focused(window)),
        "closing the dialog restores search focus"
    );
    let tree = a11y_tree(cx);
    let focused = focused_node(&tree).expect("focused node after restore");
    assert_eq!(
        aria(focused, "role").and_then(Value::as_str),
        Some("TextInput")
    );
}

#[gpui::test]
fn slider_exposes_numeric_attributes_and_status_regions_are_polite(cx: &mut TestAppContext) {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let (world, cx) = open_world(cx, Vec::new());
    world.show(cx);
    wait_for_startup(&world, cx);
    assert!(world.view(cx, |palette| {
        palette.vm.footer.settings_visible && palette.vm.footer.volume_mixer_visible
    }));
    cx.simulate_accessibility_activation();
    world.draw(cx);
    open_settings_flow(&world, cx, "window transparency");
    cx.simulate_keystrokes("enter");
    world.wait_until(cx, |palette| {
        palette.vm.is_slider_step && palette.vm.slider.is_some()
    });
    world.draw(cx);
    let slider = world.view(cx, |palette| palette.vm.slider.clone().unwrap());
    let tree = a11y_tree(cx);
    let sliders = nodes_with_role(&tree, "Slider");
    assert_eq!(sliders.len(), 1, "slider node: {tree:#}");
    assert_eq!(
        aria(sliders[0], "numeric_value").and_then(Value::as_f64),
        Some(slider.value)
    );
    assert_eq!(
        aria(sliders[0], "min_numeric_value").and_then(Value::as_f64),
        Some(slider.min)
    );
    assert_eq!(
        aria(sliders[0], "max_numeric_value").and_then(Value::as_f64),
        Some(slider.max)
    );
    assert_eq!(
        aria(sliders[0], "numeric_value_step").and_then(Value::as_f64),
        Some(slider.step)
    );

    // Toasts and the HUD are polite status regions.
    cx.update(|_, cx| {
        world.palette.update(cx, |palette, cx| {
            palette.push_toast_raw("Saved".into(), ToastKind::Info, cx);
            palette.hud = Some(HudState {
                message: "Copied".into(),
                icon: None,
            });
        });
    });
    world.draw(cx);
    let tree = a11y_tree(cx);
    let statuses = nodes_with_role(&tree, "Status");
    assert!(
        statuses
            .iter()
            .any(|node| { aria(node, "label").and_then(Value::as_str) == Some("Saved") })
    );
    assert!(
        statuses
            .iter()
            .any(|node| { aria(node, "label").and_then(Value::as_str) == Some("Copied") })
    );
}

#[gpui::test]
fn state_panels_use_alert_and_status_roles(cx: &mut TestAppContext) {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let (world, cx) = open_world(cx, Vec::new());
    world.show(cx);
    wait_for_startup(&world, cx);
    apply(
        &world,
        cx,
        PaletteAction::PushStep {
            step: Step::new("a11y-states", "List", "Search...", StepKind::List),
        },
    );
    apply(&world, cx, PaletteAction::SetLoading { loading: true });
    assert!(world.view(cx, |palette| palette.state.loading));
    cx.simulate_accessibility_activation();
    world.draw(cx);
    assert!(world.view(cx, |palette| palette.state.loading));
    let tree = a11y_tree(cx);
    let statuses = nodes_with_role(&tree, "Status");
    assert!(
        statuses.iter().any(|node| {
            aria(node, "label").and_then(Value::as_str) == Some("Loading List\u{2026}")
                && aria(node, "description").and_then(Value::as_str)
                    == Some("This may take a moment on the first load.")
        }),
        "loading panel missing: {tree:#}"
    );

    apply(&world, cx, PaletteAction::SetLoading { loading: false });
    world.draw(cx);
    let tree = a11y_tree(cx);
    let statuses = nodes_with_role(&tree, "Status");
    assert!(statuses.iter().any(|node| {
        aria(node, "label").and_then(Value::as_str) == Some("Nothing here yet")
            && aria(node, "description").and_then(Value::as_str)
                == Some("Add an item or go back to choose another command.")
    }));

    apply(
        &world,
        cx,
        PaletteAction::SetError {
            error: Some("Could not load".into()),
        },
    );
    world.draw(cx);
    let tree = a11y_tree(cx);
    let alerts = nodes_with_role(&tree, "Alert");
    assert!(alerts.iter().any(|node| {
        aria(node, "label").and_then(Value::as_str) == Some("Something went wrong")
            && aria(node, "description").and_then(Value::as_str) == Some("Could not load")
    }));
}

#[gpui::test]
fn unchanged_rows_reuse_cached_display_strings(cx: &mut TestAppContext) {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let (world, cx) = open_world(cx, Vec::new());
    world.show(cx);
    wait_for_startup(&world, cx);
    let items = (0..6).map(item).collect();
    show_step(&world, cx, "a11y-display-cache", StepKind::List, items);
    world.draw(cx);
    let displays_before = cx.update(|_, cx| {
        world.palette.update(cx, |palette, _| {
            let rows = Arc::clone(&palette.vm.rows);
            palette.row_displays(&rows)
        })
    });

    cx.update(|_, cx| {
        world.palette.update(cx, |_, cx| cx.notify());
    });
    world.draw(cx);
    cx.simulate_keystrokes("down");
    world.draw(cx);
    let displays_after = cx.update(|_, cx| {
        world.palette.update(cx, |palette, _| {
            let rows = Arc::clone(&palette.vm.rows);
            palette.row_displays(&rows)
        })
    });
    assert!(
        Rc::ptr_eq(&displays_before, &displays_after),
        "a repaint with unchanged rows rebuilt RowDisplay strings"
    );
}

#[test]
fn row_display_builds_accessibility_strings_once() {
    let rows = vec![ViewModelRow {
        item: PaletteItem {
            id: "item:desc".into(),
            label: "Doc".into(),
            sublabel: Some("notes.md".into()),
            accessories: vec![commandeer_core::palette::PaletteAccessory {
                text: Some("Ctrl+D".into()),
                ..Default::default()
            }],
            running: true,
            is_folder: true,
            ..Default::default()
        },
        positions: Vec::new(),
        segments: Vec::new(),
    }];
    let displays = crate::views::result_row::row_displays(&rows);
    assert_eq!(displays[0].aria_label.as_ref(), "Doc");
    assert_eq!(
        displays[0].aria_description.as_ref(),
        "notes.md, Ctrl+D, Running, Folder"
    );
}

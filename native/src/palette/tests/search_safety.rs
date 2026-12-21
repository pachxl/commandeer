//! Unified search safety regressions: literal `@`, safe file fallbacks,
//! inline file arrival, pointer/selection stability, scopes and action panels.

use std::time::Duration;

use commandeer_core::palette::{
    InlineFileResults, ItemId, ItemPayload, PaletteAction, PaletteItem, RootScopeKind,
};
use commandeer_core::ranking::MatchClass;
use commandeer_engine::EngineEvent;
use gpui::{
    InputPreference, Keystroke, KeystrokeEvent, Modifiers, MouseButton, TestAppContext,
    VisualTestContext,
};

use super::support::*;

fn row_ids(cx: &mut VisualTestContext, world: &World) -> Vec<String> {
    world.view(cx, |palette| {
        palette
            .vm
            .rows
            .iter()
            .map(|row| row.item.id.as_str().to_owned())
            .collect()
    })
}

fn keystroke(name: &'static str) -> KeystrokeEvent {
    KeystrokeEvent {
        keystroke: Keystroke::parse(name).unwrap(),
        input_preference: InputPreference::KeyBindings,
        action: None,
        context_stack: Vec::new(),
    }
}

#[gpui::test]
fn literal_at_text_stays_literal_and_legacy_find_still_works(cx: &mut TestAppContext) {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let (world, cx) = open_world(cx, Vec::new());
    world.show(cx);
    world.wait_until(cx, |_| true);
    world.draw(cx);

    for query in ["@team", "alice@example.com"] {
        cx.simulate_input(query);
        world.draw(cx);
        assert_eq!(world.view(cx, |palette| palette.state.query.clone()), query);
        let ids = row_ids(cx, &world);
        assert!(
            ids.iter().all(|id| !id.starts_with("at:")),
            "no prefix suggestions for {query:?}: {ids:?}"
        );
        assert_eq!(
            world.view(cx, |palette| palette.state.at_mode().at_raw),
            None
        );
        cx.simulate_keystrokes("ctrl-a backspace");
        world.draw(cx);
    }

    // Exact legacy token + space still enters the dedicated find mode.
    cx.simulate_input("@find report");
    world.wait_until(cx, |palette| palette.state.at_mode().find_mode);
    world.draw(cx);
    assert!(world.view(cx, |palette| palette.state.at_mode().find_mode));
    assert_eq!(
        world.view(cx, |palette| palette.state.at_mode().find_query),
        "report"
    );
}

#[gpui::test]
fn file_intent_pending_affordance_is_first_and_enter_opens_scoped_files(cx: &mut TestAppContext) {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let (world, cx) = open_world(cx, Vec::new());
    world.show(cx);
    world.draw(cx);
    let barrier = world.files.hold_inline();
    world.files.set_inline_paths(&["C:/Docs/qwerty.pdf"], false);

    cx.simulate_input("report.pdf");
    assert!(barrier.wait_entered(Duration::from_secs(2)));
    world.draw(cx);
    let ids = row_ids(cx, &world);
    assert_eq!(ids[0], "fallback:files");
    assert!(
        !ids.iter()
            .any(|id| id == "fallback:web" && ids[0] == "fallback:web")
    );
    assert_eq!(
        world.view(cx, |palette| {
            palette.vm.rows[0].item.id.as_str().to_owned()
        }),
        "fallback:files"
    );

    // Immediate Enter targets the untouched file-search affordance and opens
    // the dedicated file view carrying the query without a prefix.
    cx.simulate_keystrokes("enter");
    world.wait_until(cx, |palette| palette.state.root_scope.is_some());
    world.draw(cx);
    assert_eq!(
        world.view(cx, |palette| palette
            .state
            .root_scope
            .as_ref()
            .map(|s| s.kind)),
        Some(RootScopeKind::Files)
    );
    assert_eq!(
        world.view(cx, |palette| palette.state.query.clone()),
        "report.pdf"
    );
    assert!(
        world
            .view(cx, |palette| palette.state.query.clone())
            .starts_with("report.pdf")
    );
    assert!(world.shell.opened_urls.lock().unwrap().is_empty());
    barrier.release();
}

#[gpui::test]
fn enter_before_paint_while_file_results_arrive_stays_on_painted_target(cx: &mut TestAppContext) {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let (world, cx) = open_world(cx, Vec::new());
    world.show(cx);
    world.draw(cx);
    let barrier = world.files.hold_inline();
    world.files.set_inline_paths(&["C:/Docs/qwerty.pdf"], false);
    cx.simulate_input("qwerty");
    assert!(barrier.wait_entered(Duration::from_secs(2)));
    world.draw(cx);
    assert_eq!(row_ids(cx, &world)[0], "fallback:files");

    // File results land in the engine and Enter is handled before the next
    // paint; Enter must still target the painted "Search files" affordance,
    // never open the newly arrived file.
    let (request, session, query_revision) = world.view(cx, |palette| {
        let active = palette
            .state
            .requests
            .inline_files
            .as_ref()
            .expect("inline request active");
        (
            active.id,
            palette.state.session_id,
            palette.state.query_revision,
        )
    });
    let file = PaletteItem {
        id: "file:C:/Docs/qwerty.pdf".into(),
        label: "qwerty.pdf".into(),
        icon: "file".into(),
        icon_path: Some("C:/Docs/qwerty.pdf".into()),
        action_label: Some("Open".into()),
        data: ItemPayload::Text("C:/Docs/qwerty.pdf".into()),
        ..PaletteItem::default()
    };
    cx.update(|window, cx| {
        world.palette.update(cx, |palette, cx| {
            palette.on_engine_event(
                EngineEvent::Action(PaletteAction::CompleteInlineFiles {
                    request,
                    session,
                    query_revision,
                    result: Ok(InlineFileResults {
                        query: "qwerty".into(),
                        items: vec![file],
                        has_more: false,
                        best_class: None,
                    }),
                }),
                window,
                cx,
            );
            let event = KeystrokeEvent {
                keystroke: Keystroke::parse("enter").unwrap(),
                input_preference: InputPreference::KeyBindings,
                action: None,
                context_stack: Vec::new(),
            };
            assert!(palette.on_keystroke(&event, window, cx));
        });
    });
    world.wait_until(cx, |palette| palette.state.root_scope.is_some());
    world.draw(cx);
    assert_eq!(
        world.view(cx, |palette| palette
            .state
            .root_scope
            .as_ref()
            .map(|s| s.kind)),
        Some(RootScopeKind::Files)
    );
    assert!(world.shell.opened_paths.lock().unwrap().is_empty());
    assert!(world.shell.opened_urls.lock().unwrap().is_empty());
    barrier.release();
}

#[gpui::test]
fn navigation_before_paint_never_activates_an_unseen_async_file(cx: &mut TestAppContext) {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let (world, cx) = open_world(cx, Vec::new());
    world.show(cx);
    world.draw(cx);
    let barrier = world.files.hold_inline();
    world.files.set_inline_paths(&["C:/Docs/qwerty.pdf"], false);
    cx.simulate_input("qwerty");
    assert!(barrier.wait_entered(Duration::from_secs(2)));
    world.draw(cx);
    assert_eq!(row_ids(cx, &world)[0], "fallback:files");

    let (request, session, query_revision) = world.view(cx, |palette| {
        let active = palette
            .state
            .requests
            .inline_files
            .as_ref()
            .expect("inline request active");
        (
            active.id,
            palette.state.session_id,
            palette.state.query_revision,
        )
    });
    let file = PaletteItem {
        id: "file:C:/Docs/qwerty.pdf".into(),
        label: "qwerty.pdf".into(),
        icon: "file".into(),
        icon_path: Some("C:/Docs/qwerty.pdf".into()),
        action_label: Some("Open".into()),
        data: ItemPayload::Text("C:/Docs/qwerty.pdf".into()),
        source: Some(commandeer_core::palette::CommandSource::File),
        ..PaletteItem::default()
    };
    cx.update(|window, cx| {
        world.palette.update(cx, |palette, cx| {
            palette.on_engine_event(
                EngineEvent::Action(PaletteAction::CompleteInlineFiles {
                    request,
                    session,
                    query_revision,
                    result: Ok(InlineFileResults {
                        query: "qwerty".into(),
                        items: vec![file],
                        has_more: false,
                        best_class: Some(MatchClass::Prefix),
                    }),
                }),
                window,
                cx,
            );
            // Painted list is the three fallbacks; Down then Enter land
            // before the next paint.
            assert!(palette.on_keystroke(&keystroke("down"), window, cx));
            assert!(palette.on_keystroke(&keystroke("enter"), window, cx));
        });
    });
    world.wait_until(cx, |palette| {
        palette.state.root_scope.is_some()
            || palette.state.pending_operation.is_some()
            || !palette.visible
    });
    world.settle(cx);
    assert_eq!(
        world.view(cx, |palette| palette
            .state
            .root_scope
            .as_ref()
            .map(|s| s.kind)),
        Some(RootScopeKind::Files)
    );
    assert!(
        world.shell.opened_paths.lock().unwrap().is_empty(),
        "Enter must not open the unseen async file"
    );
    assert!(world.shell.opened_urls.lock().unwrap().is_empty());
    barrier.release();
}

#[gpui::test]
fn rapid_navigation_before_paint_resolves_next_painted_row_by_id(cx: &mut TestAppContext) {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let (world, cx) = open_world(
        cx,
        vec![
            script("Qwrty Zeta", "C:/synthetic/qwrty-z.ps1"),
            script("Qwerty Alpha", "C:/synthetic/qwrty-a.ps1"),
            script("Qwerty Beta", "C:/synthetic/qwrty-b.ps1"),
        ],
    );
    world.show(cx);
    world.wait_until(cx, |palette| palette.vm.rows.len() >= 3);
    let barrier = world.files.hold_inline();
    world.files.set_inline_paths(&["C:/Docs/qwrty"], false);
    cx.simulate_input("qwrty");
    assert!(barrier.wait_entered(Duration::from_secs(2)));
    world.draw(cx);
    let painted = row_ids(cx, &world);
    assert_eq!(painted.len(), 3, "painted rows: {painted:?}");
    assert_eq!(painted[0], "script:C:/synthetic/qwrty-z.ps1");
    assert!(painted.iter().all(|id| id.starts_with("script:")));
    let expected_target = painted[2].trim_start_matches("script:").to_owned();

    let (request, session, query_revision) = world.view(cx, |palette| {
        let active = palette
            .state
            .requests
            .inline_files
            .as_ref()
            .expect("inline request active");
        (
            active.id,
            palette.state.session_id,
            palette.state.query_revision,
        )
    });
    let file = PaletteItem {
        id: "file:C:/Docs/qwrty".into(),
        label: "qwrty".into(),
        icon: "file".into(),
        icon_path: Some("C:/Docs/qwrty".into()),
        action_label: Some("Open".into()),
        data: ItemPayload::Text("C:/Docs/qwrty".into()),
        source: Some(commandeer_core::palette::CommandSource::File),
        ..PaletteItem::default()
    };
    cx.update(|window, cx| {
        world.palette.update(cx, |palette, cx| {
            palette.on_engine_event(
                EngineEvent::Action(PaletteAction::CompleteInlineFiles {
                    request,
                    session,
                    query_revision,
                    result: Ok(InlineFileResults {
                        query: "qwrty".into(),
                        items: vec![file],
                        has_more: false,
                        best_class: Some(MatchClass::Exact),
                    }),
                }),
                window,
                cx,
            );
            // The async exact file now sits between the strong and weak
            // locals live, while the painted list is the three local scripts.
            // Two Downs must select the third painted row by id before Enter,
            // not skip over the unseen file.
            assert_eq!(palette.vm.rows[1].item.id.as_str(), "file:C:/Docs/qwrty");
            assert!(palette.on_keystroke(&keystroke("down"), window, cx));
            assert!(palette.on_keystroke(&keystroke("down"), window, cx));
            assert!(palette.on_keystroke(&keystroke("enter"), window, cx));
        });
    });
    world.wait_until(cx, |palette| {
        !world.scripts.runs.lock().unwrap().is_empty()
            || !world.shell.opened_paths.lock().unwrap().is_empty()
            || !palette.visible
    });
    world.settle(cx);
    assert!(world.shell.opened_paths.lock().unwrap().is_empty());
    assert_eq!(
        world.scripts.runs.lock().unwrap().as_slice(),
        [expected_target.as_str()]
    );
    barrier.release();
}

#[gpui::test]
fn pointer_release_is_cancelled_when_selection_or_panel_changes(cx: &mut TestAppContext) {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let (world, cx) = open_world(cx, Vec::new());
    world.show(cx);
    world.draw(cx);
    let barrier = world.files.hold_inline();
    world.files.set_inline_paths(&["C:/Docs/qwerty.pdf"], false);
    cx.simulate_input("qwerty");
    assert!(barrier.wait_entered(Duration::from_secs(2)));
    world.draw(cx);
    let rect = cx.debug_bounds("result-row-0").expect("row 0");
    let target = rect.center();
    cx.simulate_mouse_down(target, gpui::MouseButton::Left, gpui::Modifiers::default());
    assert!(world.view(cx, |palette| palette.redraw.pointer_press.is_some()));
    // Move the selection while the button stays held, then release over the
    // original row.
    cx.simulate_keystrokes("down");
    assert_eq!(world.view(cx, |palette| palette.state.selected_index), 1);
    assert!(world.view(cx, |palette| palette.redraw.pointer_press.is_some()));
    cx.update(|window, cx| {
        world.palette.update(cx, |palette, cx| {
            palette.on_row_release(0, window, cx);
        });
    });
    world.settle(cx);
    assert!(
        world.shell.opened_urls.lock().unwrap().is_empty(),
        "release must not activate the newly selected web row"
    );
    assert!(
        world.view(cx, |palette| palette.state.root_scope.is_none()),
        "selection changed, so the press must be cancelled"
    );
    barrier.release();
}

#[gpui::test]
fn pointer_release_is_cancelled_when_action_panel_opens(cx: &mut TestAppContext) {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let (world, cx) = open_world(cx, vec![script("Report Script", "C:/synthetic/report.ps1")]);
    world.show(cx);
    world.wait_until(cx, |palette| !palette.vm.rows.is_empty());
    world.draw(cx);
    let rect = cx.debug_bounds("result-row-0").expect("row 0");
    let target = rect.center();
    cx.simulate_mouse_down(target, gpui::MouseButton::Left, gpui::Modifiers::default());
    assert!(world.view(cx, |palette| palette.redraw.pointer_press.is_some()));
    cx.simulate_keystrokes("ctrl-k");
    assert!(world.view(cx, |palette| palette.state.action_panel.open));
    assert!(world.view(cx, |palette| palette.redraw.pointer_press.is_some()));
    cx.update(|window, cx| {
        world.palette.update(cx, |palette, cx| {
            palette.on_row_release(0, window, cx);
        });
    });
    world.settle(cx);
    assert!(world.scripts.runs.lock().unwrap().is_empty());
    assert!(world.shell.revealed.lock().unwrap().is_empty());
    assert!(
        world.view(cx, |palette| palette.state.action_panel.open),
        "the held press must not dispatch Enter into the action panel"
    );
}

#[gpui::test]
fn mouse_up_outside_rows_clears_outstanding_press(cx: &mut TestAppContext) {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let (world, cx) = open_world(cx, Vec::new());
    world.show(cx);
    world.draw(cx);
    let barrier = world.files.hold_inline();
    world.files.set_inline_paths(&["C:/Docs/qwerty.pdf"], false);
    cx.simulate_input("qwerty");
    assert!(barrier.wait_entered(Duration::from_secs(2)));
    world.draw(cx);
    let row = cx.debug_bounds("result-row-0").expect("row 0").center();
    let search = cx
        .debug_bounds("palette-search-bar")
        .expect("search bar")
        .center();
    cx.simulate_mouse_down(row, gpui::MouseButton::Left, gpui::Modifiers::default());
    cx.simulate_mouse_up(search, gpui::MouseButton::Left, gpui::Modifiers::default());
    // A stray release over the original row must not activate anything after
    // the mouse already came up outside the rows.
    cx.simulate_mouse_up(row, gpui::MouseButton::Left, gpui::Modifiers::default());
    world.settle(cx);
    assert!(
        world.view(cx, |palette| palette.state.root_scope.is_none()),
        "outside mouse-up must clear the press"
    );
    assert!(world.shell.opened_urls.lock().unwrap().is_empty());
    barrier.release();
}

#[gpui::test]
fn late_inline_files_keep_navigated_selection_and_place_rows_below_it(cx: &mut TestAppContext) {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let (world, cx) = open_world(
        cx,
        vec![
            script("Qwerty Alpha", "C:/synthetic/qwerty-a.ps1"),
            script("Qwerty Beta", "C:/synthetic/qwerty-b.ps1"),
        ],
    );
    world.show(cx);
    world.wait_until(cx, |palette| palette.vm.rows.len() >= 2);
    world.draw(cx);
    let barrier = world.files.hold_inline();
    world.files.set_inline_paths(&["C:/Docs/qwerty.pdf"], false);

    cx.simulate_input("qwerty");
    assert!(barrier.wait_entered(Duration::from_secs(2)));
    world.draw(cx);
    cx.simulate_keystrokes("down");
    world.draw(cx);
    let selected_before = world.view(cx, |palette| {
        palette
            .vm
            .selected_item
            .as_ref()
            .map(|item| item.id.clone())
            .expect("selected local row")
    });
    let index_before = world.view(cx, |palette| palette.state.selected_index);
    assert_eq!(selected_before.as_str(), "script:C:/synthetic/qwerty-b.ps1");
    assert_eq!(index_before, 1);

    barrier.release();
    world.wait_until(cx, |palette| palette.state.inline_files.is_some());
    world.draw(cx);
    let selected_after = world.view(cx, |palette| {
        palette
            .vm
            .selected_item
            .as_ref()
            .map(|item| item.id.clone())
    });
    let index_after = world.view(cx, |palette| palette.state.selected_index);
    assert_eq!(selected_after, Some(selected_before));
    assert_eq!(index_after, index_before);
    let ids = row_ids(cx, &world);
    assert_eq!(ids[0], "script:C:/synthetic/qwerty-a.ps1");
    assert_eq!(ids[1], "script:C:/synthetic/qwerty-b.ps1");
    assert_eq!(ids[2], "file:C:/Docs/qwerty.pdf");
}

#[gpui::test]
fn pointer_down_then_results_change_then_pointer_up_cancels_activation(cx: &mut TestAppContext) {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let (world, cx) = open_world(cx, Vec::new());
    world.show(cx);
    world.draw(cx);
    let barrier = world.files.hold_inline();
    world.files.set_inline_paths(&["C:/Docs/qwerty.pdf"], false);

    cx.simulate_input("qwerty");
    assert!(barrier.wait_entered(Duration::from_secs(2)));
    world.draw(cx);
    assert_eq!(row_ids(cx, &world)[0], "fallback:files");
    let rect = cx
        .debug_bounds("result-row-0")
        .expect("fallback file row paints");
    let target = rect.center();
    cx.simulate_mouse_down(target, MouseButton::Left, Modifiers::default());

    // Pointer contact counts as interaction: late file results keep the
    // pressed row at row 0 and place the new file rows below it.
    barrier.release();
    world.wait_until(cx, |palette| palette.state.inline_files.is_some());
    world.draw(cx);
    let ids = row_ids(cx, &world);
    assert_eq!(ids[0], "fallback:files");
    assert!(ids.iter().any(|id| id == "file:C:/Docs/qwerty.pdf"));

    cx.simulate_mouse_up(target, MouseButton::Left, Modifiers::default());
    world.wait_until(cx, |palette| palette.state.root_scope.is_some());
    world.draw(cx);
    // The original pressed target is still activated; no replacement file is
    // opened and no stale web action runs.
    assert_eq!(
        world.view(cx, |palette| palette
            .state
            .root_scope
            .as_ref()
            .map(|s| s.kind)),
        Some(RootScopeKind::Files)
    );
    assert!(world.shell.opened_paths.lock().unwrap().is_empty());
    assert!(world.shell.opened_urls.lock().unwrap().is_empty());
    assert!(world.scripts.runs.lock().unwrap().is_empty());
}

#[gpui::test]
fn action_panel_stays_bound_to_its_target_when_results_change(cx: &mut TestAppContext) {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let (world, cx) = open_world(cx, vec![script("Report Script", "C:/synthetic/report.ps1")]);
    world.show(cx);
    world.wait_until(cx, |palette| !palette.vm.rows.is_empty());
    world.draw(cx);
    let barrier = world.files.hold_inline();
    world.files.set_inline_paths(&["C:/Docs/report.pdf"], false);
    cx.simulate_input("report");
    assert!(barrier.wait_entered(Duration::from_secs(2)));
    world.draw(cx);
    cx.simulate_keystrokes("ctrl-k");
    world.draw(cx);
    let target = world
        .view(cx, |palette| {
            palette
                .state
                .action_panel
                .target_item
                .as_ref()
                .map(|item| item.id.clone())
        })
        .expect("action panel target");
    assert_eq!(target.as_str(), "script:C:/synthetic/report.ps1");

    barrier.release();
    world.wait_until(cx, |palette| palette.state.inline_files.is_some());
    world.draw(cx);
    assert!(world.view(cx, |palette| palette.state.action_panel.open));
    assert_eq!(
        world.view(cx, |palette| {
            palette
                .state
                .action_panel
                .target_item
                .as_ref()
                .map(|item| item.id.clone())
        }),
        Some(target)
    );
    cx.simulate_keystrokes("enter");
    world.wait_until(cx, |_| !world.scripts.runs.lock().unwrap().is_empty());
    assert_eq!(
        world.scripts.runs.lock().unwrap().as_slice(),
        ["C:/synthetic/report.ps1"]
    );
}

#[gpui::test]
fn dismiss_reopen_and_aba_discard_stale_inline_completions(cx: &mut TestAppContext) {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let (world, cx) = open_world(cx, Vec::new());
    world.show(cx);
    world.draw(cx);
    let barrier = world.files.hold_inline();
    world.files.set_inline_paths(&["C:/Docs/alpha.txt"], false);

    // A -> B -> A with a captured stale completion from the first A.
    cx.simulate_input("alpha");
    assert!(barrier.wait_entered(Duration::from_secs(2)));
    let (old_request, old_session, old_revision) = world.view(cx, |palette| {
        let active = palette
            .state
            .requests
            .inline_files
            .as_ref()
            .expect("first alpha request active");
        (
            active.id,
            palette.state.session_id,
            palette.state.query_revision,
        )
    });
    cx.simulate_keystrokes("ctrl-a");
    cx.simulate_input("beta");
    cx.simulate_keystrokes("ctrl-a");
    cx.simulate_input("alpha");
    world.draw(cx);
    let stale = InlineFileResults {
        query: "alpha".into(),
        items: vec![PaletteItem {
            id: "file:C:/Docs/stale.txt".into(),
            label: "stale.txt".into(),
            icon: "file".into(),
            data: ItemPayload::Text("C:/Docs/stale.txt".into()),
            ..PaletteItem::default()
        }],
        has_more: false,
        best_class: None,
    };
    cx.update(|window, cx| {
        world.palette.update(cx, |palette, cx| {
            palette.on_engine_event(
                EngineEvent::Action(PaletteAction::CompleteInlineFiles {
                    request: old_request,
                    session: old_session,
                    query_revision: old_revision,
                    result: Ok(stale),
                }),
                window,
                cx,
            );
        });
    });
    assert!(world.view(cx, |palette| palette.state.inline_files.is_none()));
    barrier.release();
    world.wait_until(cx, |palette| palette.state.inline_files.is_some());
    world.draw(cx);
    let ids = row_ids(cx, &world);
    assert!(
        ids.iter().any(|id| id == "file:C:/Docs/alpha.txt"),
        "ids={ids:?} query={:?} inline={:?}",
        world.view(cx, |p| p.state.query.clone()),
        world.view(cx, |p| p.state.inline_files.clone())
    );
    assert!(!ids.iter().any(|id| id == "file:C:/Docs/stale.txt"));

    // Dismiss while a new lookup is running; reopen and let the old job land.
    cx.simulate_keystrokes("escape");
    world.wait_until(cx, |palette| !palette.visible);
    world.show(cx);
    world.draw(cx);
    let barrier = world.files.hold_inline();
    cx.simulate_input("report.pdf");
    assert!(barrier.wait_entered(Duration::from_secs(2)));
    cx.simulate_keystrokes("escape");
    world.wait_until(cx, |palette| !palette.visible);
    world.show(cx);
    world.draw(cx);
    barrier.release();
    world.settle(cx);
    assert!(world.view(cx, |palette| palette.state.inline_files.is_none()));
    let ids = row_ids(cx, &world);
    assert!(
        ids.iter().all(|id| !id.starts_with("file:")),
        "dismissed job leaked rows after reopen: {ids:?}"
    );
}

#[gpui::test]
fn explorer_folder_scope_escape_restores_query_selection_and_scroll(cx: &mut TestAppContext) {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let scripts: Vec<_> = (0..24)
        .map(|index| {
            script(
                &format!("Report {index:02}"),
                &format!("C:/synthetic/report-{index:02}.ps1"),
            )
        })
        .collect();
    let (world, cx) = open_world(cx, scripts);
    world.show(cx);
    world.wait_until(cx, |palette| palette.vm.rows.len() >= 24);
    world.files.set_explorer(Some("C:/Explorer"));
    world
        .files
        .set_folder(vec![file_item("C:/Explorer/report.md")]);
    world.draw(cx);
    cx.simulate_input("report");
    world.settle(cx);
    world.draw(cx);

    let ids = row_ids(cx, &world);
    assert!(
        ids.iter().any(|id| id == "fallback:search-folder"),
        "Explorer folder affordance missing: {ids:?}"
    );
    // Navigate to the folder scope row at the end and scroll the list.
    cx.simulate_keystrokes("ctrl-end");
    world.draw(cx);
    let selected_before = world
        .view(cx, |palette| {
            palette
                .vm
                .selected_item
                .as_ref()
                .map(|item| item.id.clone())
        })
        .expect("selected folder row");
    assert_eq!(selected_before.as_str(), "fallback:search-folder");
    let index_before = world.view(cx, |palette| palette.state.selected_index);
    let offset_before = world.view(cx, |palette| {
        palette.list_scroll.0.borrow().base_handle.offset().y
    });

    cx.simulate_keystrokes("enter");
    world.wait_until(cx, |palette| {
        palette.state.root_scope.is_some() && !palette.vm.rows.is_empty()
    });
    world.draw(cx);
    assert_eq!(
        world.view(cx, |palette| palette
            .state
            .root_scope
            .as_ref()
            .map(|s| s.kind)),
        Some(RootScopeKind::Folder)
    );
    assert_eq!(
        world.view(cx, |palette| palette.state.query.clone()),
        "report"
    );
    let scope_ids = row_ids(cx, &world);
    assert!(
        scope_ids
            .iter()
            .any(|id| id == "file:C:/Explorer/report.md"),
        "folder scope rows: {scope_ids:?}"
    );

    cx.simulate_keystrokes("escape");
    world.wait_until(cx, |palette| palette.state.root_scope.is_none());
    world.draw(cx);
    assert_eq!(
        world.view(cx, |palette| palette.state.query.clone()),
        "report"
    );
    assert_eq!(
        world.view(cx, |palette| palette.state.selected_index),
        index_before
    );
    assert_eq!(
        world.view(cx, |palette| {
            palette
                .vm
                .selected_item
                .as_ref()
                .map(|item| item.id.clone())
        }),
        Some(selected_before)
    );
    let offset_after = world.view(cx, |palette| {
        palette.list_scroll.0.borrow().base_handle.offset().y
    });
    assert_eq!(offset_after, offset_before, "root scroll offset restored");

    // Clearing the query returns to normal root browsing.
    cx.simulate_keystrokes("ctrl-a backspace");
    world.draw(cx);
    assert_eq!(world.view(cx, |palette| palette.state.query.clone()), "");
    let ids = row_ids(cx, &world);
    assert!(
        ids.iter()
            .any(|id| id == "script:C:/synthetic/report-00.ps1")
    );
    assert!(
        ids.iter()
            .all(|id| !id.starts_with("fallback:") && !id.starts_with("file:"))
    );
}

#[gpui::test]
fn inline_file_rows_cap_at_three_and_show_all_enters_scope_without_prefix(cx: &mut TestAppContext) {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let (world, cx) = open_world(cx, Vec::new());
    world.show(cx);
    world.draw(cx);
    let barrier = world.files.hold_inline();
    world.files.set_inline_paths(
        &[
            "C:/a/invoice.pdf",
            "C:/b/invoice.pdf",
            "C:/c/invoice.pdf",
            "C:/d/invoice.pdf",
        ],
        false,
    );
    cx.simulate_input("invoice");
    assert!(barrier.wait_entered(Duration::from_secs(2)));
    world.draw(cx);
    barrier.release();
    world.wait_until(cx, |palette| palette.state.inline_files.is_some());
    world.draw(cx);
    let ids = row_ids(cx, &world);
    let file_count = ids.iter().filter(|id| id.starts_with("file:")).count();
    assert_eq!(file_count, 3, "inline file rows capped: {ids:?}");
    assert!(
        ids.iter().any(|id| id == "fallback:show-all-files"),
        "show all row present: {ids:?}"
    );
    let show_all = Some(ItemId::from("fallback:show-all-files"));
    let mut selected = world.view(cx, |palette| {
        palette
            .vm
            .selected_item
            .as_ref()
            .map(|item| item.id.clone())
    });
    for _ in 0..8 {
        if selected == show_all {
            break;
        }
        cx.simulate_keystrokes("down");
        world.draw(cx);
        selected = world.view(cx, |palette| {
            palette
                .vm
                .selected_item
                .as_ref()
                .map(|item| item.id.clone())
        });
    }
    assert_eq!(selected, show_all, "rows={:?}", row_ids(cx, &world));
    cx.simulate_keystrokes("enter");
    world.wait_until(cx, |palette| palette.state.root_scope.is_some());
    world.draw(cx);
    assert_eq!(
        world.view(cx, |palette| palette
            .state
            .root_scope
            .as_ref()
            .map(|s| s.kind)),
        Some(RootScopeKind::Files)
    );
    assert_eq!(
        world.view(cx, |palette| palette.state.query.clone()),
        "invoice"
    );
    assert!(world.view(cx, |palette| palette.state.at_mode().find_mode));
}

#[gpui::test]
fn late_provider_and_file_rows_never_steal_stationary_pointer_or_keyboard_selection(
    cx: &mut TestAppContext,
) {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let (world, cx) = open_world(
        cx,
        vec![
            script("Qwerty Alpha", "C:/synthetic/qwerty-a.ps1"),
            script("Qwerty Beta", "C:/synthetic/qwerty-b.ps1"),
        ],
    );
    world.show(cx);
    world.wait_until(cx, |palette| palette.vm.rows.len() >= 2);
    world.draw(cx);
    let barrier = world.files.hold_inline();
    world.files.set_inline_paths(&["C:/Docs/qwerty.pdf"], false);
    cx.simulate_input("qwerty");
    assert!(barrier.wait_entered(Duration::from_secs(2)));
    world.draw(cx);
    cx.simulate_keystrokes("down");
    world.draw(cx);
    let selected = world.view(cx, |palette| {
        palette
            .vm
            .selected_item
            .as_ref()
            .map(|item| item.id.clone())
    });
    // Move the pointer onto the selected row, then let new rows arrive under
    // it without any further pointer movement.
    let rect = cx.debug_bounds("result-row-1").expect("row bounds");
    cx.simulate_mouse_move(rect.center(), None, Modifiers::default());
    world.draw(cx);
    barrier.release();
    world.wait_until(cx, |palette| palette.state.inline_files.is_some());
    world.draw(cx);
    assert_eq!(
        world.view(cx, |palette| palette
            .vm
            .selected_item
            .as_ref()
            .map(|item| item.id.clone())),
        selected
    );
    assert_eq!(world.view(cx, |palette| palette.state.selected_index), 1);
}

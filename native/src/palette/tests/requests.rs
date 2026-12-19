//! Palette theme, typed UI request and activation-intent tests.

use std::{sync::mpsc::sync_channel, time::Duration};

use commandeer_core::palette::SETTINGS_COMMAND_ID;
use commandeer_engine::{UiReply, UiRequest};
use commandeer_providers::ToastTone;
use gpui::TestAppContext;

use super::support::*;
use crate::{
    palette::{PaletteIntent, layout_calc},
    theme,
};

#[gpui::test]
fn theme_preview_applies_while_hidden_and_reverts(cx: &mut TestAppContext) {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let (world, cx) = open_world(cx, Vec::new());
    let choices = world.view(cx, |palette| palette.theme_choices.clone());
    let light = theme::resolve(Some("Light"), &choices);
    let tokyo = theme::resolve(None, &choices);
    assert_ne!(light.background, tokyo.background);
    let result = with_reply(&world, cx, |reply| UiRequest::PreviewTheme {
        name: "Light".into(),
        reply,
    });
    assert_eq!(result, Ok(()));
    assert_eq!(
        world.view(cx, |palette| palette.theme.background),
        light.background
    );
    let result = with_reply(&world, cx, |reply| UiRequest::ApplyThemeByName {
        name: Some("Tokyo Night".into()),
        reply,
    });
    assert_eq!(result, Ok(()));
    assert_eq!(
        world.view(cx, |palette| palette.theme.background),
        tokyo.background
    );
    let result = with_reply(&world, cx, |reply| UiRequest::ApplyTheme {
        name: "Nord".into(),
        reply,
    });
    assert_eq!(result, Ok(()));
}

#[gpui::test]
fn themes_added_after_startup_can_be_previewed(cx: &mut TestAppContext) {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let (world, cx) = open_world(cx, Vec::new());
    let mut custom: commandeer_services::Theme = serde_json::from_value(serde_json::json!({
        "name": "Fixture",
        "variables": { "--bg": "#010203" },
    }))
    .unwrap();
    for background in ["#010203", "#040506"] {
        custom
            .variables
            .insert("--bg".to_owned(), background.to_owned());
        let themes = vec![custom.clone()];
        let result = with_reply(&world, cx, |reply| UiRequest::SetUserThemes {
            themes,
            reply,
        });
        assert_eq!(result, Ok(()));
        let result = with_reply(&world, cx, |reply| UiRequest::PreviewTheme {
            name: "Fixture".into(),
            reply,
        });
        assert_eq!(result, Ok(()));
        let expected = theme::resolve(Some("Fixture"), &theme::choices(vec![custom.clone()]));
        assert_eq!(
            world.view(cx, |palette| palette.theme.background),
            expected.background
        );
        assert_ne!(
            expected.background,
            theme::resolve(None, &Vec::new()).background
        );
    }
}

#[gpui::test]
fn ui_requests_reply_once_and_apply_state(cx: &mut TestAppContext) {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let (world, cx) = open_world(cx, Vec::new());
    assert!(
        with_reply(&world, cx, |reply| UiRequest::SetGlobalHotkey {
            hotkey: "Ctrl+Space".into(),
            game_hotkey: "Alt+Space".into(),
            game_mode: false,
            reply,
        })
        .is_err()
    );
    assert!(
        with_reply(&world, cx, |reply| UiRequest::SetScreenshotHotkey {
            hotkey: "Insert".into(),
            reply,
        })
        .is_err()
    );
    assert!(
        with_reply(&world, cx, |reply| UiRequest::SetCommandHotkey {
            command_id: "script:x".into(),
            hotkey: Some("Ctrl+Alt+X".into()),
            reply,
        })
        .is_err()
    );
    assert!(
        with_reply(&world, cx, |reply| UiRequest::SetGameMode {
            enabled: true,
            reply,
        })
        .is_err()
    );
    assert_eq!(
        with_reply(&world, cx, |reply| UiRequest::ApplyStyle {
            style: Some("Onix".into()),
            reply,
        }),
        Ok(())
    );
    assert_eq!(
        with_reply(&world, cx, |reply| UiRequest::SetWindowTransparency {
            transparency: 0.25,
            reply,
        }),
        Ok(())
    );
    assert_eq!(world.view(cx, |palette| palette.transparency), Some(0.25));
    assert_eq!(
        with_reply(&world, cx, |reply| UiRequest::SetPaletteScale {
            scale: 2.0,
            reply,
        }),
        Ok(())
    );
    assert_eq!(world.view(cx, |palette| palette.scale), 1.5);
    assert_eq!(
        with_reply(&world, cx, |reply| UiRequest::SetPaletteScale {
            scale: 0.1,
            reply,
        }),
        Ok(())
    );
    assert_eq!(world.view(cx, |palette| palette.scale), 0.5);
    assert_eq!(
        with_reply(&world, cx, |reply| UiRequest::SetPaletteScale {
            scale: 1.0,
            reply,
        }),
        Ok(())
    );
    assert_eq!(layout_calc::set_scale(1.0), 1.0);
    assert_eq!(
        with_reply(&world, cx, |reply| UiRequest::Toast {
            message: "Saved".into(),
            tone: ToastTone::Success,
            reply,
        }),
        Ok(())
    );
    assert_eq!(world.view(cx, |palette| palette.toasts.len()), 1);
    assert_eq!(
        with_reply(&world, cx, |reply| UiRequest::ReloadCurrentStep { reply }),
        Ok(())
    );
    assert_eq!(
        with_reply(&world, cx, |reply| UiRequest::RefreshCommands { reply }),
        Ok(())
    );
    assert!(
        with_reply(&world, cx, |reply| UiRequest::PasteToPrevious {
            text: "hello".into(),
            reply,
        })
        .is_err()
    );
    assert_eq!(
        with_reply(&world, cx, |reply| UiRequest::HidePalette { reply }),
        Ok(())
    );
    assert!(!world.view(cx, |palette| palette.visible));

    // StartScreenshot without an overlay replies with one failure after its
    // timer task runs.
    let (tx, rx) = sync_channel(1);
    let request = UiRequest::StartScreenshot {
        delay_ms: Some(0),
        reply: UiReply::new(tx),
    };
    cx.update(|window, cx| {
        world.palette.update(cx, |palette, cx| {
            palette.handle_ui_request(request, window, cx);
        });
    });
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    let reply = loop {
        cx.run_until_parked();
        match rx.try_recv() {
            Ok(reply) => break reply,
            Err(std::sync::mpsc::TryRecvError::Empty) if std::time::Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(error) => panic!("StartScreenshot did not reply: {error}"),
        }
    };
    assert!(reply.is_err());
    assert!(rx.try_recv().is_err());

    // HUD appears, then its one-second timer hides the palette and clears it.
    world.show(cx);
    assert_eq!(
        with_reply(&world, cx, |reply| UiRequest::ShowHud {
            message: "Copied".into(),
            icon: Some("copy".into()),
            reply,
        }),
        Ok(())
    );
    assert!(world.view(cx, |palette| palette.hud.is_some()));
    world.wait_until(cx, |palette| palette.hud.is_none() && !palette.visible);
}

#[gpui::test]
fn command_hotkey_and_deep_link_from_hidden_and_visible(cx: &mut TestAppContext) {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let (world, cx) = open_world(cx, vec![script("Alpha", "C:/synthetic/alpha.ps1")]);
    world.wait_until(cx, |palette| {
        palette
            .engine
            .catalog()
            .find("script:C:/synthetic/alpha.ps1")
            .is_some()
    });
    world
        .intents
        .try_send(PaletteIntent::CommandHotkey(
            "script:C:/synthetic/alpha.ps1".into(),
        ))
        .unwrap();
    world.wait_until(cx, |_| !world.scripts.runs.lock().unwrap().is_empty());
    world.wait_until(cx, |palette| !palette.visible);
    assert_eq!(
        world.scripts.runs.lock().unwrap().as_slice(),
        ["C:/synthetic/alpha.ps1"]
    );
    world.scripts.runs.lock().unwrap().clear();
    world
        .intents
        .try_send(PaletteIntent::CommandHotkey(SETTINGS_COMMAND_ID.into()))
        .unwrap();
    world.wait_until(cx, |palette| {
        palette.visible && palette.state.step_stack.len() == 1
    });
    world.draw(cx);
    assert!(world.view(cx, |palette| {
        palette
            .state
            .current_step()
            .is_some_and(|step| step.id.as_str() == "settings:root")
    }));
    // Hide again through the toggle intent.
    world.intents.try_send(PaletteIntent::Toggle).unwrap();
    world.wait_until(cx, |palette| !palette.visible);
    world.scripts.runs.lock().unwrap().clear();
    // Deep link navigates to a one-row confirmation step while hidden; Enter
    // is required before the leaf action runs.
    world
        .intents
        .try_send(PaletteIntent::NavigateCommand(
            "script:C:/synthetic/alpha.ps1".into(),
        ))
        .unwrap();
    world.wait_until(cx, |palette| {
        palette.visible && palette.state.step_stack.len() == 1 && palette.vm.rows.len() == 1
    });
    world.draw(cx);
    assert!(world.scripts.runs.lock().unwrap().is_empty());
    cx.simulate_keystrokes("enter");
    world.wait_until(cx, |_| !world.scripts.runs.lock().unwrap().is_empty());
    assert_eq!(
        world.scripts.runs.lock().unwrap().as_slice(),
        ["C:/synthetic/alpha.ps1"]
    );
    // Deep link while the palette is already visible also navigates.
    world.wait_until(cx, |palette| !palette.visible);
    world.show(cx);
    world.draw(cx);
    world
        .intents
        .try_send(PaletteIntent::NavigateCommand(
            "script:C:/synthetic/alpha.ps1".into(),
        ))
        .unwrap();
    world.wait_until(cx, |palette| {
        palette.state.step_stack.len() == 1 && palette.vm.rows.len() == 1
    });
    assert!(world.view(cx, |palette| palette.visible));
}

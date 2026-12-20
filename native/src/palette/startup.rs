//! Startup composition root. Profile loading, resident workers and engine
//! construction run off the UI thread; the hidden palette window is prewarmed
//! before hotkeys/tray are attached. Optional shell integrations never abort
//! startup.

use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

use commandeer_core::perf::{self, Mark};
use commandeer_engine::{AutostartBackend, Engine, EngineEvent, HostServices};
use commandeer_preferences::VisibilityPreferences;
use commandeer_runtime::{
    focus::AutoHidePolicy, identity::ProfileIdentity, intent::ActivationIntent,
    single_instance::PrimaryInstance, tray::TrayIntent,
};
use commandeer_services::{AppConfig, AppPaths, ConfigService};
use global_hotkey::{GlobalHotKeyEvent, HotKeyState};
use gpui::{
    AnyWindowHandle, App, AppContext, Bounds, TaskExt, WindowBackgroundAppearance, WindowBounds,
    WindowKind, WindowOptions, px, size,
};

use crate::{
    autostart::Autostart,
    capture,
    hotkeys::{HotkeyRoutes, HotkeyTarget, Hotkeys},
    mixer,
    palette::{
        Palette, PaletteInit, PaletteIntent, RuntimeShared, events::tray_intent, layout_calc,
    },
    profile::{PreferenceStartupStatus, Profile, ProfileMode},
    residents::Residents,
    shell, theme,
    tray::Tray,
    usage_panels::UsagePanels,
    views,
};

struct UnavailableAutostart;

impl AutostartBackend for UnavailableAutostart {
    fn get_autostart(&self) -> Result<bool, String> {
        Err("Autostart is unavailable for this profile".to_string())
    }

    fn set_autostart(&self, _enabled: bool) -> Result<(), String> {
        Err("Autostart is unavailable for this profile".to_string())
    }
}

struct Loaded {
    profile: Profile,
    usage_session: commandeer_usage::UsageSession,
    engine: Engine,
    engine_events: async_channel::Receiver<EngineEvent>,
    residents: Arc<Mutex<Option<Residents>>>,
    autostart: Option<Arc<Autostart>>,
    autostart_enabled: Arc<AtomicBool>,
}

fn fallback_profile(identity: &ProfileIdentity, error: &str) -> Profile {
    let themes = theme::choices(Vec::new());
    let theme = theme::resolve(None, &themes);
    Profile {
        mode: if identity.is_production() {
            ProfileMode::Production
        } else if identity.is_preview() {
            ProfileMode::Preview
        } else {
            ProfileMode::Isolated
        },
        config: AppConfig::default(),
        command_overrides: HashMap::new(),
        theme,
        theme_name: theme::current_name(None).to_owned(),
        themes,
        frecency: commandeer_core::ranking::FrecencyStore::new(),
        game_mode: false,
        visibility: VisibilityPreferences::default(),
        last_command: None,
        suppressed: Vec::new(),
        overrides: HashMap::new(),
        preference_status: PreferenceStartupStatus::Failed(error.to_owned()),
        preference_recovery: None,
    }
}

fn load_background(
    paths: AppPaths,
    identity: ProfileIdentity,
    quit_tx: async_channel::Sender<PaletteIntent>,
) -> Loaded {
    let profile = match Profile::load(paths.clone()) {
        Ok(profile) => profile,
        Err(error) => {
            eprintln!("Commandeer profile load failed: {error}");
            fallback_profile(&identity, &error.to_string())
        }
    };

    let config_service = Arc::new(ConfigService::new(paths.clone()));
    let residents = Residents::start(paths.clone(), identity.clone(), config_service);
    let quit_tx_for_update = quit_tx.clone();
    residents.set_update_installed_handler(move || {
        let _ = quit_tx_for_update.try_send(PaletteIntent::Quit);
    });
    let clipboard = residents.clipboard_handle();
    let residents = Arc::new(Mutex::new(Some(residents)));

    let autostart_impl = match Autostart::new(&identity) {
        Ok(autostart) => Some(Arc::new(autostart)),
        Err(error) => {
            eprintln!("Autostart unavailable: {error:#}");
            None
        }
    };
    let autostart_backend: Arc<dyn AutostartBackend> = match autostart_impl.as_ref() {
        Some(autostart) => autostart.clone(),
        None => Arc::new(UnavailableAutostart),
    };
    let services = HostServices::windows(paths.clone(), autostart_backend, clipboard);
    services.files.warm();
    let usage_session = UsagePanels::open_session(&paths);
    let (engine, engine_events) = Engine::new(services);
    Loaded {
        profile,
        usage_session,
        engine,
        engine_events,
        residents,
        autostart: autostart_impl,
        autostart_enabled: Arc::new(AtomicBool::new(false)),
    }
}

pub fn start(
    paths: AppPaths,
    identity: ProfileIdentity,
    instance: PrimaryInstance,
    initial_intent: ActivationIntent,
    cx: &mut App,
) {
    views::bind_keys(cx);
    mixer::bind_keys(cx);
    theme::configure_monospace_font(cx.text_system().as_ref());
    let opening_capture = capture::open(cx);

    let (intent_tx, intent_rx) = async_channel::unbounded::<PaletteIntent>();
    let load_tx = intent_tx.clone();
    let load_paths = paths.clone();
    let load_identity = identity.clone();
    let load_task = cx
        .background_executor()
        .spawn(async move { load_background(load_paths, load_identity, load_tx) });

    let orchestration = cx.spawn(async move |cx| -> anyhow::Result<()> {
        let loaded = load_task.await;
        let Loaded {
            profile,
            usage_session,
            engine,
            engine_events,
            residents,
            autostart,
            autostart_enabled,
        } = loaded;
        let scale = layout_calc::set_scale(profile.config.palette_scale.unwrap_or(1.0));
        let transparency = profile.config.transparency;
        let overlay_handle = opening_capture
            .await
            .inspect_err(|error| eprintln!("Screenshot overlay: {error:#}"))
            .ok();
        let runtime = Arc::new(RuntimeShared::new(scale));
        let auto_hide = AutoHidePolicy::from_process_env();

        let startup_notice = matches!(
            profile.preference_status,
            PreferenceStartupStatus::Failed(_)
        )
        .then(|| "Saved settings could not be read, so defaults are in use".to_owned());

        let init = PaletteInit {
            usage_session,
            engine,
            engine_events,
            intent_rx,
            theme: profile.theme,
            theme_choices: profile.themes.clone(),
            suppressed_keys: profile.suppressed.clone(),
            transparency,
            scale,
            residents,
            autostart: autostart.clone(),
            autostart_enabled: autostart_enabled.clone(),
            runtime: Arc::clone(&runtime),
            overlay_handle,
            startup_notice,
            enable_icons: true,
            os_shell: true,
            auto_hide,
        };
        let dimensions = size(px(shell::WIDTH as f32), px(230.0));
        let bounds = cx.update(|cx| Bounds::centered(None, dimensions, cx));
        let opening = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                kind: WindowKind::PopUp,
                show: false,
                focus: false,
                titlebar: None,
                is_resizable: false,
                is_minimizable: false,
                window_background: WindowBackgroundAppearance::Blurred,
                ..Default::default()
            },
            move |window, cx| cx.new(|cx| Palette::new(window, init, cx)),
        );
        let window = opening.await?;
        // Draw once while hidden so the first show has no construction cost.
        // Through the untyped handle: the typed one would hold the palette while
        // drawing needs it.
        let _ = AnyWindowHandle::from(window).update(cx, |_, window, cx| {
            window.draw(cx).clear(cx);
        });

        // Global hotkeys. Failure is non-fatal: the palette still opens via
        // tray / single instance.
        let routes: HotkeyRoutes = Arc::default();
        let hotkeys = match Hotkeys::new(
            Arc::clone(&routes),
            profile.config.clone(),
            profile.command_overrides.clone(),
        ) {
            Ok(mut hotkeys) => {
                if let Err(error) = hotkeys.reload(profile.game_mode) {
                    eprintln!("Hotkey registration failed: {error}");
                }
                Some(hotkeys)
            }
            Err(error) => {
                eprintln!("Global hotkeys unavailable: {error:#}");
                None
            }
        };
        let hotkey_runtime = Arc::clone(&runtime);
        let hotkey_tx = intent_tx.clone();
        GlobalHotKeyEvent::set_event_handler(Some(move |event: GlobalHotKeyEvent| {
            if event.state != HotKeyState::Pressed {
                return;
            }
            let target = routes
                .read()
                .unwrap_or_else(|error| error.into_inner())
                .get(&event.id)
                .cloned();
            match target {
                Some(HotkeyTarget::Palette) => {
                    perf::mark(Mark::Hotkey, 0, 0);
                    let window_id = hotkey_runtime.window_id();
                    if window_id == 0 {
                        return;
                    }
                    if shell::is_visible(window_id) {
                        let _ = hotkey_tx.try_send(PaletteIntent::Toggle);
                    } else {
                        match shell::show_scaled(
                            window_id,
                            hotkey_runtime.height(),
                            hotkey_runtime.scale(),
                        ) {
                            Ok((previous, _)) => {
                                hotkey_runtime.set_pending_show(previous);
                                let _ = hotkey_tx.try_send(PaletteIntent::Shown(previous));
                            }
                            Err(error) => eprintln!("Could not show palette: {error:#}"),
                        }
                    }
                }
                Some(HotkeyTarget::Screenshot) => {
                    let _ = hotkey_tx.try_send(PaletteIntent::Screenshot(None));
                }
                Some(HotkeyTarget::Command(command_id)) => {
                    let _ = hotkey_tx.try_send(PaletteIntent::CommandHotkey(command_id));
                }
                None => {}
            }
        }));

        // Tray icon. Failure is non-fatal.
        let tray_enabled = autostart_enabled.load(Ordering::SeqCst);
        let tray_tx = intent_tx.clone();
        let tray_state = Arc::clone(&autostart_enabled);
        let tray = match Tray::new_with_identity(&identity, tray_enabled, move |item| {
            let intent = tray_intent(item, tray_state.load(Ordering::SeqCst));
            let mapped = match intent {
                TrayIntent::TogglePalette => PaletteIntent::Toggle,
                TrayIntent::SetAutostart(enabled) => PaletteIntent::TraySetAutostart(enabled),
                TrayIntent::Quit => PaletteIntent::Quit,
            };
            let _ = tray_tx.try_send(mapped);
        }) {
            Ok(tray) => Some(tray),
            Err(error) => {
                eprintln!("System tray unavailable: {error:#}");
                None
            }
        };
        let _ = window.update(cx, |palette, _, _| {
            palette.attach_shell(hotkeys, tray);
        });

        // Query the persisted autostart state on a worker after the tray exists
        // and reflect it in the menu check mark.
        let enabled = match autostart.as_ref() {
            Some(autostart) => {
                let autostart = Arc::clone(autostart);
                cx.background_executor()
                    .spawn(async move { autostart.is_enabled().unwrap_or(false) })
                    .await
            }
            None => false,
        };
        autostart_enabled.store(enabled, Ordering::SeqCst);
        let _ = window.update(cx, |palette, _, _| {
            if let Some(tray) = palette.tray.as_ref() {
                tray.set_autostart_checked(enabled);
            }
        });

        // Single-instance forwarding: a second launch toggles the palette or
        // navigates to a deep-linked command.
        instance.mark_ready();
        let forwarded = instance.receiver().clone();
        let ipc_tx = intent_tx.clone();
        let ipc = cx.spawn(async move |_cx| {
            let _instance = instance;
            while let Ok(intent) = forwarded.recv().await {
                for mapped in PaletteIntent::from_activation(&intent) {
                    if ipc_tx.send(mapped).await.is_err() {
                        return;
                    }
                }
            }
        });
        ipc.detach();

        if !matches!(initial_intent, ActivationIntent::TogglePalette) {
            for mapped in PaletteIntent::from_activation(&initial_intent) {
                let _ = intent_tx.try_send(mapped);
            }
        }
        anyhow::Ok(())
    });
    orchestration.detach_and_log_err(cx);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fallback_profile_stays_usable_when_profile_loading_fails() {
        let profile = fallback_profile(&ProfileIdentity::preview(), "broken state");
        assert_eq!(profile.theme_name, "Tokyo Night");
        assert!(profile.themes.iter().any(|(name, _)| name == "Tokyo Night"));
        assert!(matches!(
            profile.preference_status,
            PreferenceStartupStatus::Failed(_)
        ));
        assert!(!profile.game_mode);
    }

    #[test]
    fn unavailable_autostart_is_an_error_but_constructs() {
        let backend = UnavailableAutostart;
        assert!(backend.get_autostart().is_err());
        assert!(backend.set_autostart(true).is_err());
    }
}

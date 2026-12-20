//! Palette runtime types shared across lifecycle, startup and tests.

use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicIsize, Ordering},
};

use async_channel::Receiver;
use commandeer_core::palette::{StepId, StepInstanceId, StepKind};
use commandeer_engine::{Engine, EngineEvent};
use commandeer_runtime::focus::AutoHidePolicy;
use commandeer_usage::UsageSession;
use commandeer_windows::stats::SystemStats;
use gpui::WindowHandle;

use crate::{
    autostart::Autostart,
    capture::Overlay,
    palette::{
        detail::DetailLoader,
        open::{HotkeyBridge, OpenRoute},
    },
    residents::Residents,
    theme::{PaletteTheme, ThemeChoices},
};

/// Shared state read by the Win32 hotkey callback, which must not touch GPUI.
pub(crate) struct RuntimeShared {
    window_id: AtomicIsize,
    hotkey_bridge: Mutex<Option<Arc<HotkeyBridge>>>,
}

impl RuntimeShared {
    pub fn new() -> Self {
        Self {
            window_id: AtomicIsize::new(0),
            hotkey_bridge: Mutex::new(None),
        }
    }

    pub(crate) fn install_hotkey_bridge(&self, bridge: Arc<HotkeyBridge>) {
        *self
            .hotkey_bridge
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = Some(bridge);
    }

    pub(crate) fn try_hotkey_toggle(&self) -> bool {
        let bridge = self
            .hotkey_bridge
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone();
        bridge.is_some_and(|bridge| bridge.try_route(OpenRoute::Toggle))
    }

    pub(crate) fn uninstall_hotkey_bridge(&self) {
        let bridge = self
            .hotkey_bridge
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .take();
        if let Some(bridge) = bridge {
            bridge.shutdown();
        }
    }

    pub fn window_id(&self) -> isize {
        self.window_id.load(Ordering::SeqCst)
    }

    pub fn set_window_id(&self, id: isize) {
        self.window_id.store(id, Ordering::SeqCst);
    }
}

/// Activation work queued from the hotkey/tray/single-instance boundaries.
pub(crate) enum PaletteIntent {
    Toggle,
    Open,
    NavigateCommand(String),
    Screenshot(Option<u64>),
    CommandHotkey(String),
    TraySetAutostart(bool),
    Quit,
}

impl PaletteIntent {
    pub fn from_activation(intent: &commandeer_runtime::intent::ActivationIntent) -> Vec<Self> {
        use commandeer_runtime::intent::ActivationIntent;
        match intent {
            ActivationIntent::TogglePalette => vec![Self::Toggle],
            ActivationIntent::OpenPalette => vec![Self::Open],
            ActivationIntent::NavigateCommand { command_id } => {
                vec![Self::NavigateCommand(command_id.clone())]
            }
            ActivationIntent::StartScreenshot => vec![Self::Screenshot(None)],
        }
    }
}

pub(crate) struct PaletteInit {
    pub usage_session: UsageSession,
    pub engine: Engine,
    pub engine_events: Receiver<EngineEvent>,
    pub intent_rx: Receiver<PaletteIntent>,
    pub theme: PaletteTheme,
    pub theme_choices: ThemeChoices,
    pub suppressed_keys: Vec<String>,
    pub transparency: Option<f64>,
    pub scale: f64,
    pub residents: Arc<Mutex<Option<Residents>>>,
    pub autostart: Option<Arc<Autostart>>,
    pub autostart_enabled: Arc<AtomicBool>,
    pub runtime: Arc<RuntimeShared>,
    pub overlay_handle: Option<WindowHandle<Overlay>>,
    /// A startup problem to show once, the first time the palette opens.
    pub startup_notice: Option<String>,
    pub enable_icons: bool,
    pub os_shell: bool,
    pub auto_hide: AutoHidePolicy,
    pub native_open: Option<Arc<dyn crate::palette::open::NativeOpen>>,
    /// Optional synthetic source for the System Stats usage panel.
    pub stats_source: Option<Arc<dyn Fn() -> SystemStats + Send + Sync>>,
    /// Optional synthetic detail-pane loader for tests.
    pub detail_loader: Option<DetailLoader>,
}

#[derive(Clone)]
pub(crate) struct HudState {
    pub message: String,
    pub icon: Option<String>,
}

pub(crate) struct ActiveStep {
    pub(super) id: StepId,
    pub(super) instance: StepInstanceId,
    pub(super) kind: StepKind,
}

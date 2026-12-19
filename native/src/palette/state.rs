//! Palette runtime types shared across lifecycle, startup and tests.

use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicI32, AtomicIsize, AtomicU32, Ordering},
};

use async_channel::Receiver;
use commandeer_core::palette::{StepId, StepInstanceId, StepKind};
use commandeer_engine::{Engine, EngineEvent};
use commandeer_runtime::focus::AutoHidePolicy;
use commandeer_usage::UsageSession;
use gpui::WindowHandle;

use crate::{
    autostart::Autostart,
    capture::Overlay,
    residents::Residents,
    shell::Foreground,
    theme::{PaletteTheme, ThemeChoices},
};

/// Shared state read by the Win32 hotkey callback, which must not touch GPUI.
pub(crate) struct RuntimeShared {
    window_id: AtomicIsize,
    overlay_id: AtomicIsize,
    height: AtomicI32,
    scale_bits: AtomicU32,
    pending_show: Mutex<Option<Option<Foreground>>>,
}

impl RuntimeShared {
    pub fn new(scale: f64) -> Self {
        Self {
            window_id: AtomicIsize::new(0),
            overlay_id: AtomicIsize::new(0),
            height: AtomicI32::new(200),
            scale_bits: AtomicU32::new((scale as f32).to_bits()),
            pending_show: Mutex::new(None),
        }
    }

    pub fn window_id(&self) -> isize {
        self.window_id.load(Ordering::SeqCst)
    }

    pub fn set_window_id(&self, id: isize) {
        self.window_id.store(id, Ordering::SeqCst);
    }

    pub fn overlay_id(&self) -> isize {
        self.overlay_id.load(Ordering::SeqCst)
    }

    pub fn set_overlay_id(&self, id: isize) {
        self.overlay_id.store(id, Ordering::SeqCst);
    }

    pub fn height(&self) -> i32 {
        self.height.load(Ordering::SeqCst)
    }

    pub fn set_height(&self, height: i32) {
        self.height.store(height, Ordering::SeqCst);
    }

    pub fn scale(&self) -> f64 {
        f64::from(f32::from_bits(self.scale_bits.load(Ordering::SeqCst)))
    }

    pub fn set_scale(&self, scale: f64) {
        self.scale_bits
            .store((scale as f32).to_bits(), Ordering::SeqCst);
    }

    pub fn set_pending_show(&self, previous: Option<Foreground>) {
        *self
            .pending_show
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = Some(previous);
    }

    pub fn take_pending_show(&self) -> Option<Option<Foreground>> {
        self.pending_show
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .take()
    }
}

/// Activation work queued from the hotkey/tray/single-instance boundaries.
pub(crate) enum PaletteIntent {
    Toggle,
    Open,
    NavigateCommand(String),
    Screenshot(Option<u64>),
    CommandHotkey(String),
    /// The palette window was already shown and focused synchronously from the
    /// hotkey callback so the very first keystrokes reach the input.
    Shown(Option<Foreground>),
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
    pub enable_icons: bool,
    pub os_shell: bool,
    pub auto_hide: AutoHidePolicy,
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

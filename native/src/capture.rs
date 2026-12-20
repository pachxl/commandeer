//! Native virtual-desktop capture, selection, and annotation.
//!
//! Coordinates and interaction rules mirror `ScreenshotOverlay.tsx`; capture,
//! save naming, crop clamping, clipboard, and the Win32 window lifecycle
//! mirror the Windows paths of `src-tauri/src/commands/screenshot.rs`.

mod frame;
mod geometry;
mod platform;
mod raster;
mod state;
#[cfg(test)]
mod tests;
mod ui;

use std::{ffi::OsString, os::windows::ffi::OsStringExt, path::PathBuf, sync::Arc, time::Duration};

use gpui::{
    App, Bounds, Context, FocusHandle, KeyBinding, KeyDownEvent, KeyUpEvent, ModifiersChangedEvent,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Point, Subscription, Task, Window,
    WindowHandle, WindowKind, WindowOptions, actions, prelude::*,
};
use windows::Win32::{
    System::Com::CoTaskMemFree,
    UI::Shell::{FOLDERID_Pictures, KNOWN_FOLDER_FLAG, SHGetKnownFolderPath},
};

use crate::shell;
use frame::DesktopFrame;
use state::{DownAction, FinishSnapshot, OverlayState};

actions!(capture, [Cancel, Undo, Finish]);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Region {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

#[derive(Clone, Debug)]
pub struct StrokeAnnotation {
    pub points: Vec<[f64; 2]>,
    pub stroke: f64,
}

pub(super) struct FinishJob {
    pub frame: DesktopFrame,
    pub region: Region,
    pub annotations: Vec<StrokeAnnotation>,
    pub copy_color: Option<String>,
}

type SaveFn = Arc<dyn Fn(FinishJob) -> Result<PathBuf, String> + Send + Sync>;
type CaptureFn = Arc<dyn Fn() -> anyhow::Result<DesktopFrame> + Send + Sync>;

struct RestoreSnapshot {
    frame: DesktopFrame,
    selection: Bounds<Pixels>,
    strokes: Vec<Vec<Point<Pixels>>>,
    copy_color: Option<String>,
}

pub struct Overlay {
    focus: FocusHandle,
    frame: Option<DesktopFrame>,
    state: OverlayState,
    capturing: bool,
    generation: u64,
    presentation: u64,
    revealed: u64,
    restore: Option<RestoreSnapshot>,
    save: SaveFn,
    capture: CaptureFn,
    alt_tx: async_channel::Sender<platform::AltSignal>,
    _alt_task: Task<()>,
    _subscriptions: Vec<Subscription>,
    was_active: bool,
}

impl Overlay {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::create(
            window,
            cx,
            None,
            default_save(),
            Arc::new(frame::capture_desktop),
        )
    }

    fn create(
        window: &mut Window,
        cx: &mut Context<Self>,
        frame: Option<DesktopFrame>,
        save: SaveFn,
        capture: CaptureFn,
    ) -> Self {
        let focus = cx.focus_handle();
        let (alt_tx, alt_rx) = async_channel::unbounded();
        let alt_task = cx.spawn_in(window, async move |this, cx| {
            while let Ok(signal) = alt_rx.recv().await {
                let _ = this.update_in(cx, |this, window, cx| match signal {
                    platform::AltSignal::Down => this.set_alt(true, window, cx),
                    platform::AltSignal::Up => this.set_alt(false, window, cx),
                });
            }
        });
        let activation = cx.observe_window_activation(window, |this, window, cx| {
            this.window_activation_changed(window, cx);
        });
        let blur = cx.on_blur(&focus, window, |this, _window, cx| {
            this.clear_alt(cx);
        });
        let view = cx.weak_entity();
        window.on_window_should_close(cx, move |window, cx| {
            let _ = view.update(cx, |this, cx| this.cancel(window, cx));
            false
        });
        Self {
            focus,
            frame,
            state: OverlayState::new(),
            capturing: false,
            generation: 0,
            presentation: 0,
            revealed: 0,
            restore: None,
            save,
            capture,
            alt_tx,
            _alt_task: alt_task,
            _subscriptions: vec![activation, blur],
            was_active: false,
        }
    }

    #[cfg(test)]
    pub(super) fn new_for_test(
        window: &mut Window,
        cx: &mut Context<Self>,
        frame: DesktopFrame,
        save: SaveFn,
    ) -> Self {
        let overlay = Self::create(
            window,
            cx,
            Some(frame),
            save,
            Arc::new(|| -> anyhow::Result<DesktopFrame> {
                anyhow::bail!("unexpected real capture in test")
            }),
        );
        window.focus(&overlay.focus, cx);
        overlay
    }

    #[cfg(test)]
    pub(super) fn new_for_test_with_capture(
        window: &mut Window,
        cx: &mut Context<Self>,
        frame: DesktopFrame,
        save: SaveFn,
        capture: CaptureFn,
    ) -> Self {
        let overlay = Self::create(window, cx, Some(frame), save, capture);
        window.focus(&overlay.focus, cx);
        overlay
    }

    /// Trigger a fresh capture after `delay_ms`, as the reference
    /// `start_screenshot(delay_ms)` command does. A re-trigger supersedes any
    /// pending save, restored failure state, or older frame once the previous
    /// capture is no longer in flight. When the overlay itself was visible, the
    /// delay is raised to 220 ms so the compositor can unmap it before GDI
    /// freezes the screen; the palette does the same for its own window.
    pub fn start_after(&mut self, delay_ms: u64, window: &mut Window, cx: &mut Context<Self>) {
        if self.capturing {
            return;
        }
        let was_visible = self.frame.is_some()
            || self.restore.is_some()
            || shell::window_id(window).is_ok_and(shell::is_visible);
        self.generation = self.generation.wrapping_add(1);
        self.presentation = self.presentation.wrapping_add(1);
        let pointer = self.state.pointer;
        self.state.reset_for_new_capture();
        self.state.pointer = pointer;
        self.restore = None;
        self.frame = None;
        self.capturing = true;
        shell::hide(window);
        cx.notify();

        let delay_ms = if was_visible {
            delay_ms.max(220)
        } else {
            delay_ms
        };
        let generation = self.generation;
        let executor = cx.background_executor().clone();
        let capture = self.capture.clone();
        let worker = cx.background_executor().spawn(async move {
            if delay_ms > 0 {
                executor.timer(Duration::from_millis(delay_ms)).await;
            }
            capture()
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = worker.await;
            let _ = this.update_in(cx, |this, window, cx| {
                if this.generation != generation {
                    return;
                }
                this.capturing = false;
                match result {
                    Ok(frame) => {
                        this.frame = Some(frame);
                        this.show_overlay(window, cx);
                    }
                    Err(error) => eprintln!("screenshot capture: {error:#}"),
                }
            });
        })
        .detach();
    }

    /// Map and focus the overlay behind DWM cloaking, then reveal only after
    /// two frames when the surface still belongs to this presentation.
    fn show_overlay(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(frame) = self.frame.clone() else {
            return;
        };
        self.presentation = self.presentation.wrapping_add(1);
        let presentation = self.presentation;
        let generation = self.generation;
        window.focus(&self.focus, cx);
        cx.notify();
        let Ok(id) = shell::window_id(window) else {
            return;
        };
        platform::set_alt_sender(self.alt_tx.clone());
        if let Err(error) = platform::show_cloaked(id, &frame) {
            eprintln!("screenshot show: {error:#}");
            return;
        }
        // show_cloaked's SetWindowPos synchronously delivers WM_SIZE and
        // WM_DPICHANGED while the App is borrowed, so GPUI's resize callback
        // drops its nested update and leaves viewport_size stale. Re-read the
        // scale factor and content size after this update settles, before the
        // two-frame reveal is scheduled.
        window.defer(cx, |window, cx| window.bounds_changed(cx));
        self.schedule_reveal(window, cx, id, generation, presentation);
    }

    fn schedule_reveal(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        id: isize,
        generation: u64,
        presentation: u64,
    ) {
        let view = cx.entity().downgrade();
        window.on_next_frame(move |window, _| {
            window.on_next_frame(move |_, cx| {
                let _ = view.update(cx, |view, _| view.reveal(id, generation, presentation));
            });
        });
        // A cloaked window is invisible but still takes input, so never leave
        // one behind when the frame callbacks do not arrive.
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(1500))
                .await;
            let _ = this.update(cx, |view, _| view.reveal(id, generation, presentation));
        })
        .detach();
    }

    fn reveal(&mut self, id: isize, generation: u64, presentation: u64) {
        if self.generation == generation
            && self.presentation == presentation
            && self.revealed != presentation
            && self.frame.is_some()
            && !self.state.saving
        {
            self.revealed = presentation;
            platform::reveal(id);
        }
    }

    fn cancel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.state.saving || self.frame.is_none() {
            return;
        }
        self.generation = self.generation.wrapping_add(1);
        self.presentation = self.presentation.wrapping_add(1);
        self.state.reset();
        self.restore = None;
        self.frame = None;
        shell::hide(window);
        cx.notify();
    }

    fn finish(&mut self, copy_color: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        if self.state.saving {
            return;
        }
        let Some(frame) = self.frame.clone() else {
            return;
        };
        let Some(snapshot) = self.state.begin_finish() else {
            return;
        };
        let viewport = window.viewport_size();
        let region = geometry::region_from_selection(
            snapshot.selection,
            viewport,
            frame.width,
            frame.height,
        );
        let annotations = geometry::annotations_from_strokes(
            &snapshot.strokes,
            viewport,
            frame.width,
            frame.height,
        );
        let generation = self.generation;
        self.presentation = self.presentation.wrapping_add(1);
        self.restore = Some(RestoreSnapshot {
            frame: frame.clone(),
            selection: snapshot.selection,
            strokes: snapshot.strokes,
            copy_color: copy_color.clone(),
        });
        self.frame = None;
        shell::hide(window);
        cx.notify();

        let save = self.save.clone();
        let job = FinishJob {
            frame,
            region,
            annotations,
            copy_color,
        };
        let worker = cx.background_executor().spawn(async move { save(job) });
        cx.spawn_in(window, async move |this, cx| {
            let result = worker.await;
            let _ = this.update_in(cx, |this, window, cx| {
                if this.generation != generation {
                    return;
                }
                this.complete_finish(result, window, cx);
            });
        })
        .detach();
    }

    fn complete_finish(
        &mut self,
        result: Result<PathBuf, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match result {
            Ok(_) => {
                self.state.finish_succeeded();
                self.restore = None;
                cx.notify();
            }
            Err(error) => {
                let Some(restore) = self.restore.take() else {
                    self.state.finish_succeeded();
                    return;
                };
                let snapshot = FinishSnapshot {
                    selection: restore.selection,
                    strokes: restore.strokes,
                };
                self.state
                    .finish_failed(snapshot, &error, restore.copy_color);
                self.frame = Some(restore.frame);
                self.show_overlay(window, cx);
                cx.notify();
            }
        }
    }

    fn undo_action(&mut self, cx: &mut Context<Self>) {
        self.state.undo();
        cx.notify();
    }

    fn mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.frame.is_none() || self.state.saving {
            return;
        }
        match self.state.mouse_down(event.position, event.modifiers.alt) {
            DownAction::SampleAndFinish(position) => {
                if let Some(frame) = self.frame.clone() {
                    let (x, y) = geometry::sample_pixel(
                        position,
                        window.viewport_size(),
                        frame.width,
                        frame.height,
                    );
                    let color = frame.color(x, y);
                    self.finish(Some(color), window, cx);
                }
            }
            DownAction::StartDrag | DownAction::StartStroke => cx.notify(),
            DownAction::Ignored => {}
        }
    }

    fn mouse_move(&mut self, event: &MouseMoveEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.state.mouse_move(event.position, event.modifiers.alt);
        if self.state.needs_sample() {
            self.sample_picker(window);
        }
        cx.notify();
    }

    fn mouse_up(&mut self, event: &MouseUpEvent, _window: &mut Window, cx: &mut Context<Self>) {
        self.state.mouse_up(event.position);
        cx.notify();
    }

    fn modifiers_changed(
        &mut self,
        event: &ModifiersChangedEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.set_alt(event.modifiers.alt, window, cx);
    }

    fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if event.keystroke.key == "alt" {
            window.prevent_default();
            if !event.is_held {
                self.set_alt(true, window, cx);
            }
        }
    }

    fn key_up(&mut self, event: &KeyUpEvent, window: &mut Window, cx: &mut Context<Self>) {
        if event.keystroke.key == "alt" {
            self.set_alt(false, window, cx);
        }
    }

    fn set_alt(&mut self, held: bool, window: &Window, cx: &mut Context<Self>) {
        if held {
            if self.frame.is_some() {
                let sample = self.state.alt_down();
                if sample {
                    self.sample_picker(window);
                }
                cx.notify();
            }
        } else if self.state.alt_held {
            self.state.alt_up();
            cx.notify();
        }
    }

    fn clear_alt(&mut self, cx: &mut Context<Self>) {
        if self.state.alt_held {
            self.state.alt_up();
            cx.notify();
        }
    }

    fn sample_picker(&mut self, window: &Window) {
        let Some(pointer) = self.state.pointer else {
            return;
        };
        let Some(frame) = self.frame.as_ref() else {
            return;
        };
        let (x, y) =
            geometry::sample_pixel(pointer, window.viewport_size(), frame.width, frame.height);
        self.state.pick_color = Some(frame.color(x, y));
    }

    fn window_activation_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if window.is_window_active() {
            self.was_active = true;
            return;
        }
        let was_active = std::mem::replace(&mut self.was_active, false);
        let had_alt = self.state.alt_held;
        self.state.alt_up();
        if was_active
            && self.frame.is_some()
            && !self.state.saving
            && std::env::var_os("COMMANDEER_NO_AUTOHIDE").is_none()
        {
            self.cancel(window, cx);
        } else if had_alt {
            cx.notify();
        }
    }
}

/// Overlay key bindings. Ctrl+C finishes exactly like Enter: it copies the
/// annotated region (or the Alt-picked colour), saves it and dismisses.
pub(crate) fn key_bindings() -> [KeyBinding; 5] {
    [
        KeyBinding::new("escape", Cancel, Some("Screenshot")),
        KeyBinding::new("backspace", Undo, Some("Screenshot")),
        KeyBinding::new("ctrl-z", Undo, Some("Screenshot")),
        KeyBinding::new("enter", Finish, Some("Screenshot")),
        KeyBinding::new("ctrl-c", Finish, Some("Screenshot")),
    ]
}

pub fn open(cx: &mut App) -> Task<anyhow::Result<WindowHandle<Overlay>>> {
    cx.bind_keys(key_bindings());
    cx.open_window(
        WindowOptions {
            kind: WindowKind::PopUp,
            show: false,
            focus: false,
            titlebar: None,
            is_resizable: false,
            is_minimizable: false,
            ..Default::default()
        },
        |window, cx| cx.new(|cx| Overlay::new(window, cx)),
    )
}

fn default_save() -> SaveFn {
    Arc::new(|job: FinishJob| {
        let directory = screenshot_directory().map_err(|error| error.to_string())?;
        job.frame
            .save_and_copy(job.region, &job.annotations, job.copy_color, &directory)
            .map_err(|error| error.to_string())
    })
}

fn screenshot_directory() -> anyhow::Result<PathBuf> {
    if let Some(path) = std::env::var_os("COMMANDEER_CAPTURE_DIR") {
        return Ok(path.into());
    }
    unsafe {
        let wide = SHGetKnownFolderPath(&FOLDERID_Pictures, KNOWN_FOLDER_FLAG(0), None)?;
        let path = OsString::from_wide(wide.as_wide());
        CoTaskMemFree(Some(wide.0.cast()));
        Ok(PathBuf::from(path).join("Screenshots"))
    }
}

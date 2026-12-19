//! Native virtual-desktop capture, selection, and annotation.

mod frame;
mod raster;

use std::{ffi::OsString, os::windows::ffi::OsStringExt, path::PathBuf};

use gpui::{
    App, Bounds, Context, CursorStyle, FocusHandle, KeyBinding, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, ObjectFit, PathBuilder, Pixels, Point, Task, Window,
    WindowHandle, WindowKind, WindowOptions, actions, canvas, div, fill, img, point, prelude::*,
    px, rgb, rgba,
};
use windows::Win32::{
    Foundation::HWND,
    Graphics::Dwm::{DWMWA_CLOAK, DwmSetWindowAttribute},
    System::Com::CoTaskMemFree,
    UI::{
        Shell::{FOLDERID_Pictures, KNOWN_FOLDER_FLAG, SHGetKnownFolderPath},
        WindowsAndMessaging::{
            HWND_TOPMOST, SWP_NOACTIVATE, SWP_SHOWWINDOW, SetForegroundWindow, SetWindowPos,
        },
    },
};

use crate::shell;
use frame::DesktopFrame;

actions!(capture, [Cancel, Undo, Finish]);

#[derive(Clone, Copy)]
struct Region {
    x: u32,
    y: u32,
    width: u32,
    height: u32,
}

#[derive(Clone)]
struct StrokeAnnotation {
    points: Vec<[f64; 2]>,
    stroke: f64,
}

pub struct Overlay {
    focus: FocusHandle,
    frame: Option<DesktopFrame>,
    origin: Option<Point<Pixels>>,
    pointer: Point<Pixels>,
    selection: Option<Bounds<Pixels>>,
    strokes: Vec<Vec<Point<Pixels>>>,
    drawing: bool,
    alt: bool,
    saving: bool,
    capturing: bool,
    generation: u64,
    error: Option<String>,
}

impl Overlay {
    fn new(cx: &mut Context<Self>) -> Self {
        Self {
            focus: cx.focus_handle(),
            frame: None,
            origin: None,
            pointer: Point::default(),
            selection: None,
            strokes: Vec::new(),
            drawing: false,
            alt: false,
            saving: false,
            capturing: false,
            generation: 0,
            error: None,
        }
    }

    pub fn start(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.capturing || self.saving {
            return;
        }
        self.cancel(window, cx);
        self.capturing = true;
        let generation = self.generation;
        let worker = cx
            .background_executor()
            .spawn(async { frame::capture_desktop() });
        cx.spawn_in(window, async move |this, cx| {
            let result = worker.await;
            let _ = this.update_in(cx, |this, window, cx| {
                if this.generation != generation {
                    return;
                }
                this.capturing = false;
                match result.and_then(|frame| show_cloaked(window, &frame).map(|id| (frame, id))) {
                    Ok((frame, id)) => {
                        this.frame = Some(frame);
                        window.focus(&this.focus, cx);
                        cx.notify();
                        // The first mapped draw runs behind the cloak. A second
                        // tick reveals only the capture still owning this surface.
                        let view = cx.entity().downgrade();
                        window.on_next_frame(move |window, _| {
                            window.on_next_frame(move |_, cx| {
                                if view
                                    .read_with(cx, |view, _| {
                                        view.generation == generation && view.frame.is_some()
                                    })
                                    .unwrap_or(false)
                                {
                                    if let Err(error) = cloak(id, false) {
                                        eprintln!("screenshot reveal: {error:#}");
                                    }
                                    unsafe {
                                        let _ = SetForegroundWindow(HWND(id as *mut _));
                                    }
                                }
                            });
                        });
                    }
                    Err(error) => eprintln!("screenshot capture: {error:#}"),
                }
            });
        })
        .detach();
    }

    fn cancel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.saving {
            return;
        }
        self.generation = self.generation.wrapping_add(1);
        self.frame = None;
        self.origin = None;
        self.selection = None;
        self.strokes.clear();
        self.drawing = false;
        self.capturing = false;
        self.alt = false;
        self.error = None;
        shell::hide(window);
        cx.notify();
    }

    fn mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.saving || self.frame.is_none() {
            return;
        }
        self.pointer = event.position;
        if let Some(selection) = self.selection {
            if selection.contains(&event.position) {
                if event.modifiers.alt {
                    let color = self.color(window);
                    self.finish(color, window, cx);
                } else {
                    self.drawing = true;
                    self.strokes.push(vec![event.position]);
                }
            }
        } else {
            self.origin = Some(event.position);
        }
        cx.notify();
    }

    fn mouse_move(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        self.pointer = event.position;
        self.alt = event.modifiers.alt;
        if self.drawing
            && let Some(stroke) = self.strokes.last_mut()
        {
            stroke.push(event.position);
        }
        cx.notify();
    }

    fn mouse_up(&mut self, event: &MouseUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        self.pointer = event.position;
        if let Some(origin) = self.origin.take() {
            let bounds = rectangle(origin, self.pointer);
            if bounds.size.width >= px(2.) && bounds.size.height >= px(2.) {
                self.selection = Some(bounds);
            }
        }
        self.drawing = false;
        cx.notify();
    }

    fn color(&self, window: &Window) -> Option<String> {
        let frame = self.frame.as_ref()?;
        let [x, y] = frame_point(self.pointer, window, frame);
        Some(frame.color(x as u32, y as u32))
    }

    fn finish(&mut self, color: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(frame), Some(selection)) = (self.frame.clone(), self.selection) else {
            return;
        };
        if self.saving {
            return;
        }
        let [x, y] = frame_point(selection.origin, window, &frame);
        let [right, bottom] = frame_point(selection.bottom_right(), window, &frame);
        let region = Region {
            x: x.floor() as u32,
            y: y.floor() as u32,
            width: (right.ceil() - x.floor()) as u32,
            height: (bottom.ceil() - y.floor()) as u32,
        };
        let strokes: Vec<_> = self
            .strokes
            .iter()
            .map(|points| StrokeAnnotation {
                points: points
                    .iter()
                    .map(|p| frame_point(*p, window, &frame))
                    .collect(),
                stroke: 4.0,
            })
            .collect();
        self.saving = true;
        self.error = None;
        cx.notify();
        let worker = cx.background_executor().spawn(async move {
            let dir = screenshot_directory()?;
            frame.save_and_copy(region, &strokes, color, &dir)
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = worker.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.saving = false;
                match result {
                    Ok(_) => this.cancel(window, cx),
                    Err(error) => {
                        this.error = Some(error.to_string());
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }
}

impl Render for Overlay {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let frame = self.frame.as_ref().map(|frame| frame.image.clone());
        let selection = self
            .selection
            .or_else(|| self.origin.map(|origin| rectangle(origin, self.pointer)));
        let strokes = self.strokes.clone();
        let picker = (self.alt && self.selection.is_some())
            .then(|| self.color(window))
            .flatten();
        div()
            .id("screenshot")
            .key_context("Screenshot")
            .track_focus(&self.focus)
            .size_full()
            .relative()
            .overflow_hidden()
            .cursor(CursorStyle::Crosshair)
            .on_action(cx.listener(|this, _: &Cancel, window, cx| this.cancel(window, cx)))
            .on_action(cx.listener(|this, _: &Undo, _, cx| {
                this.strokes.pop();
                this.drawing = false;
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &Finish, window, cx| this.finish(None, window, cx)))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::mouse_down))
            .on_mouse_move(cx.listener(Self::mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::mouse_up))
            .on_modifiers_changed(cx.listener(
                |this, event: &gpui::ModifiersChangedEvent, _, cx| {
                    this.alt = event.modifiers.alt;
                    cx.notify();
                },
            ))
            .children(frame.map(|frame| {
                img(frame)
                    .absolute()
                    .size_full()
                    .object_fit(ObjectFit::Fill)
            }))
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, (), window, _| {
                        let veil = rgba(0x00000068);
                        if let Some(selection) = selection {
                            for panel in [
                                rectangle(bounds.origin, point(bounds.right(), selection.top())),
                                rectangle(
                                    point(bounds.left(), selection.bottom()),
                                    bounds.bottom_right(),
                                ),
                                rectangle(
                                    point(bounds.left(), selection.top()),
                                    point(selection.left(), selection.bottom()),
                                ),
                                rectangle(
                                    point(selection.right(), selection.top()),
                                    point(bounds.right(), selection.bottom()),
                                ),
                            ] {
                                window.paint_quad(fill(panel, veil));
                            }
                            window.with_content_mask(
                                Some(gpui::ContentMask { bounds: selection }),
                                |window| {
                                    for stroke in &strokes {
                                        let Some((&first, rest)) = stroke.split_first() else {
                                            continue;
                                        };
                                        let mut builder = PathBuilder::stroke(px(4.));
                                        builder.move_to(first);
                                        for point in rest {
                                            builder.line_to(*point);
                                        }
                                        if rest.is_empty() {
                                            builder.line_to(first + point(px(0.1), px(0.1)));
                                        }
                                        if let Ok(path) = builder.build() {
                                            window.paint_path(path, rgb(0xff3b30));
                                        }
                                    }
                                },
                            );
                        } else {
                            window.paint_quad(fill(bounds, veil));
                        }
                    },
                )
                .absolute()
                .size_full(),
            )
            .children(picker.map(|color| {
                div()
                    .absolute()
                    .left(self.pointer.x + px(12.))
                    .top(self.pointer.y + px(14.))
                    .bg(rgb(0x171821))
                    .text_color(rgb(0xffffff))
                    .p(px(6.))
                    .child(color)
            }))
            .children(self.selection.map(|region| {
                div()
                    .id("capture-toolbar")
                    .absolute()
                    .flex()
                    .gap(px(8.))
                    .p(px(6.))
                    .top((region.bottom() + px(6.)).min(window.viewport_size().height - px(37.)))
                    .left((region.right() - px(145.)).max(px(0.)))
                    .rounded(px(5.))
                    .bg(rgb(0x1a1b26))
                    .text_color(rgb(0xffffff))
                    .text_size(px(12.))
                    .child(
                        div()
                            .id("save")
                            .cursor_pointer()
                            .child(if self.saving {
                                "Saving…"
                            } else {
                                "Save  ↵"
                            })
                            .on_click(
                                cx.listener(|this, _, window, cx| this.finish(None, window, cx)),
                            ),
                    )
                    .child(
                        div()
                            .id("undo")
                            .cursor_pointer()
                            .child("Undo")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.strokes.pop();
                                cx.notify();
                            })),
                    )
                    .child(
                        div()
                            .id("cancel")
                            .cursor_pointer()
                            .child("Cancel")
                            .on_click(cx.listener(|this, _, window, cx| this.cancel(window, cx))),
                    )
            }))
            .children(self.error.clone().map(|error| {
                div()
                    .absolute()
                    .top(px(16.))
                    .left(px(16.))
                    .p(px(10.))
                    .bg(rgb(0x41202a))
                    .text_color(rgb(0xffffff))
                    .child(error)
            }))
    }
}

pub fn open(cx: &mut App) -> Task<anyhow::Result<WindowHandle<Overlay>>> {
    cx.bind_keys([
        KeyBinding::new("escape", Cancel, Some("Screenshot")),
        KeyBinding::new("backspace", Undo, Some("Screenshot")),
        KeyBinding::new("ctrl-z", Undo, Some("Screenshot")),
        KeyBinding::new("enter", Finish, Some("Screenshot")),
    ]);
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
        |_, cx| cx.new(Overlay::new),
    )
}

fn rectangle(a: Point<Pixels>, b: Point<Pixels>) -> Bounds<Pixels> {
    Bounds::from_corners(
        point(a.x.min(b.x), a.y.min(b.y)),
        point(a.x.max(b.x), a.y.max(b.y)),
    )
}

fn frame_point(pointer: Point<Pixels>, window: &Window, frame: &DesktopFrame) -> [f64; 2] {
    let viewport = window.viewport_size();
    [
        f64::from((pointer.x / viewport.width).clamp(0., 1.)) * f64::from(frame.width),
        f64::from((pointer.y / viewport.height).clamp(0., 1.)) * f64::from(frame.height),
    ]
}

fn cloak(id: isize, hidden: bool) -> anyhow::Result<()> {
    let state = u32::from(hidden);
    unsafe {
        DwmSetWindowAttribute(
            HWND(id as *mut _),
            DWMWA_CLOAK,
            (&raw const state).cast(),
            4,
        )?;
    }
    Ok(())
}

fn show_cloaked(window: &Window, frame: &DesktopFrame) -> anyhow::Result<isize> {
    let id = shell::window_id(window)?;
    cloak(id, true)?;
    unsafe {
        SetWindowPos(
            HWND(id as *mut _),
            Some(HWND_TOPMOST),
            frame.origin.0,
            frame.origin.1,
            frame.width as i32,
            frame.height as i32,
            SWP_SHOWWINDOW | SWP_NOACTIVATE,
        )?;
    }
    Ok(id)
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

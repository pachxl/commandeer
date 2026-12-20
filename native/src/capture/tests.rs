//! Headless GPUI tests for the capture overlay state flow. They use a
//! synthetic in-memory frame and an injected save function, so they never
//! touch the screen, the clipboard, or the Pictures folder.

use std::{
    collections::VecDeque,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use gpui::{
    Action as _, AnyWindowHandle, Bounds, Entity, Modifiers, MouseButton, Pixels, Point,
    RenderImage, TestAppContext, VisualTestContext, point, px, size,
};
use image::{Frame as ImageFrame, RgbaImage};

use super::{
    Cancel, CaptureFn, DesktopFrame, Finish, FinishJob, Overlay, Region, SaveFn, StrokeAnnotation,
    Undo, geometry,
};

#[derive(Clone, Debug)]
struct RecordedJob {
    region: Region,
    annotations: Vec<StrokeAnnotation>,
    copy_color: Option<String>,
}

struct SaveQueue {
    results: Mutex<VecDeque<Result<PathBuf, String>>>,
    jobs: Mutex<Vec<RecordedJob>>,
}

impl SaveQueue {
    fn new(results: Vec<Result<PathBuf, String>>) -> Arc<Self> {
        Arc::new(Self {
            results: Mutex::new(results.into()),
            jobs: Mutex::new(Vec::new()),
        })
    }

    fn save_fn(self: &Arc<Self>) -> SaveFn {
        let queue = self.clone();
        Arc::new(move |job: FinishJob| {
            queue.jobs.lock().unwrap().push(RecordedJob {
                region: job.region,
                annotations: job.annotations,
                copy_color: job.copy_color,
            });
            queue
                .results
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or_else(|| Ok(PathBuf::from("C:/synthetic/Screenshot-test.png")))
        })
    }

    fn jobs(&self) -> Vec<RecordedJob> {
        self.jobs.lock().unwrap().clone()
    }
}

fn synthetic_frame(width: u32, height: u32) -> DesktopFrame {
    // RenderImage bytes are BGRA. R encodes x, G encodes y, B is constant, so
    // the Alt picker has a deterministic hex value per frame pixel.
    let mut pixels = vec![0u8; width as usize * height as usize * 4];
    for y in 0..height {
        for x in 0..width {
            let index = ((y * width + x) * 4) as usize;
            pixels[index] = 0x40;
            pixels[index + 1] = (y & 0xFF) as u8;
            pixels[index + 2] = (x & 0xFF) as u8;
            pixels[index + 3] = 0xFF;
        }
    }
    let image = RgbaImage::from_raw(width, height, pixels).unwrap();
    DesktopFrame {
        origin: (-1280, -200),
        width,
        height,
        image: Arc::new(RenderImage::new([ImageFrame::new(image)])),
    }
}

fn open_overlay(
    cx: &mut TestAppContext,
    frame: DesktopFrame,
    queue: &Arc<SaveQueue>,
) -> (Entity<Overlay>, VisualTestContext) {
    let window = cx.open_window(size(px(800.), px(600.)), |window, cx| {
        Overlay::new_for_test(window, cx, frame, queue.save_fn())
    });
    let overlay = window.root(cx).unwrap();
    let any: AnyWindowHandle = window.into();
    let visual = VisualTestContext::from_window(any, cx);
    (overlay, visual)
}

fn p(x: f32, y: f32) -> Point<Pixels> {
    point(px(x), px(y))
}

fn drag(visual: &mut VisualTestContext, from: Point<Pixels>, to: Point<Pixels>) {
    let modifiers = Modifiers::none();
    visual.simulate_mouse_move(from, None, modifiers);
    visual.simulate_mouse_down(from, MouseButton::Left, modifiers);
    visual.simulate_mouse_move(to, Some(MouseButton::Left), modifiers);
    visual.simulate_mouse_up(to, MouseButton::Left, modifiers);
}

fn draw_stroke(visual: &mut VisualTestContext, points: &[Point<Pixels>]) {
    let modifiers = Modifiers::none();
    let first = points[0];
    visual.simulate_mouse_move(first, None, modifiers);
    visual.simulate_mouse_down(first, MouseButton::Left, modifiers);
    for point in points.iter().skip(1) {
        visual.simulate_mouse_move(*point, Some(MouseButton::Left), modifiers);
    }
    visual.simulate_mouse_up(*points.last().unwrap(), MouseButton::Left, modifiers);
}

fn selection(overlay: &Entity<Overlay>, visual: &mut VisualTestContext) -> Option<Bounds<Pixels>> {
    visual.update(|_, app| overlay.read(app).state.selection)
}

fn visible_box(
    overlay: &Entity<Overlay>,
    visual: &mut VisualTestContext,
) -> Option<Bounds<Pixels>> {
    visual.update(|_, app| overlay.read(app).state.visible_box())
}

fn frame_present(overlay: &Entity<Overlay>, visual: &mut VisualTestContext) -> bool {
    visual.update(|_, app| overlay.read(app).frame.is_some())
}

fn stroke_count(overlay: &Entity<Overlay>, visual: &mut VisualTestContext) -> usize {
    visual.update(|_, app| overlay.read(app).state.strokes.len())
}

fn saved_error(overlay: &Entity<Overlay>, visual: &mut VisualTestContext) -> Option<String> {
    visual.update(|_, app| overlay.read(app).state.error.clone())
}

fn retry_color(overlay: &Entity<Overlay>, visual: &mut VisualTestContext) -> Option<String> {
    visual.update(|_, app| overlay.read(app).state.retry_copy_color.clone())
}

#[test]
fn selection_stroke_undo_and_finish_request_match_reference_scaling() {
    let mut cx = TestAppContext::single();
    let queue = SaveQueue::new(vec![Ok(PathBuf::from("C:/synthetic/out.png"))]);
    let (overlay, mut visual) = open_overlay(
        &mut cx,
        synthetic_frame(1000, 750), // 125% over the 800x600 logical viewport
        &queue,
    );

    // Live drag shows a live box, but nothing commits below 4 px.
    drag(&mut visual, p(100., 100.), p(103., 130.));
    assert!(selection(&overlay, &mut visual).is_none());
    assert!(visible_box(&overlay, &mut visual).is_none());

    // Reverse drag commits the normalized 200x100 selection.
    drag(&mut visual, p(300., 200.), p(100., 100.));
    let committed = selection(&overlay, &mut visual).unwrap();
    assert_eq!(committed.origin, p(100., 100.));
    assert_eq!(committed.size, size(px(200.), px(100.)));

    // A stroke can start outside the selection; sub-2 px jitter is dropped.
    let modifiers = Modifiers::none();
    visual.simulate_mouse_move(p(10., 10.), None, modifiers);
    visual.simulate_mouse_down(p(10., 10.), MouseButton::Left, modifiers);
    visual.simulate_mouse_move(p(11., 10.), Some(MouseButton::Left), modifiers);
    visual.simulate_mouse_move(p(30., 10.), Some(MouseButton::Left), modifiers);
    visual.simulate_mouse_move(p(70., 50.), Some(MouseButton::Left), modifiers);
    visual.simulate_mouse_up(p(70., 50.), MouseButton::Left, modifiers);
    assert_eq!(stroke_count(&overlay, &mut visual), 1);

    // A tiny stroke is discarded.
    draw_stroke(&mut visual, &[p(10., 10.), p(13., 10.)]);
    assert_eq!(stroke_count(&overlay, &mut visual), 1);
    let first_stroke_len = visual.update(|_, app| overlay.read(app).state.strokes[0].len());
    assert_eq!(first_stroke_len, 3);

    // Draw a second stroke, then undo it from the keyboard action.
    draw_stroke(&mut visual, &[p(40., 40.), p(80., 40.), p(120., 40.)]);
    assert_eq!(stroke_count(&overlay, &mut visual), 2);
    visual.dispatch_action(Undo);
    assert_eq!(stroke_count(&overlay, &mut visual), 1);

    // Finish hides immediately and saves with the reference's rounded region
    // and 125% scaled annotations.
    visual.dispatch_action(Finish);
    assert!(!frame_present(&overlay, &mut visual));
    assert!(selection(&overlay, &mut visual).is_none());
    let jobs = queue.jobs();
    assert_eq!(jobs.len(), 1);
    assert_eq!(
        jobs[0].region,
        Region {
            x: 125,
            y: 125,
            width: 250,
            height: 125,
        }
    );
    assert_eq!(jobs[0].copy_color, None);
    assert_eq!(jobs[0].annotations.len(), 1);
    assert!((jobs[0].annotations[0].stroke - 3.75).abs() < 1e-4);
    assert_eq!(jobs[0].annotations[0].points.len(), 3);
    assert!((jobs[0].annotations[0].points[0][0] - 12.5).abs() < 1e-4);
    assert!((jobs[0].annotations[0].points[0][1] - 12.5).abs() < 1e-4);
}

#[test]
fn finish_hides_before_save_and_double_enter_saves_once() {
    let mut cx = TestAppContext::single();
    let queue = SaveQueue::new(vec![Ok(PathBuf::from("C:/synthetic/out.png"))]);
    let (overlay, mut visual) = open_overlay(&mut cx, synthetic_frame(800, 600), &queue);

    drag(&mut visual, p(100., 100.), p(300., 200.));
    draw_stroke(&mut visual, &[p(120., 110.), p(160., 110.)]);

    // Dispatch two Enter actions before the background save is drained.
    visual.update(|window, cx| {
        window.dispatch_action(Finish.boxed_clone(), cx);
        window.dispatch_action(Finish.boxed_clone(), cx);
    });
    // The overlay UI state is cleared and hidden right away, while the save
    // is still pending.
    assert!(!frame_present(&overlay, &mut visual));
    assert!(selection(&overlay, &mut visual).is_none());
    assert!(visual.update(|_, app| overlay.read(app).state.saving));
    assert!(queue.jobs().is_empty());

    visual.run_until_parked();
    assert_eq!(queue.jobs().len(), 1);
    assert!(!visual.update(|_, app| overlay.read(app).state.saving));
}

#[test]
fn ctrl_c_copies_the_selection_and_dismisses_like_enter() {
    let mut cx = TestAppContext::single();
    cx.update(|cx| cx.bind_keys(super::key_bindings()));
    let queue = SaveQueue::new(vec![Ok(PathBuf::from("C:/synthetic/ctrl-c.png"))]);
    let (overlay, mut visual) = open_overlay(&mut cx, synthetic_frame(800, 600), &queue);

    // Before a region is selected Ctrl+C does nothing.
    visual.simulate_keystrokes("ctrl-c");
    visual.run_until_parked();
    assert!(queue.jobs().is_empty());
    assert!(frame_present(&overlay, &mut visual));

    drag(&mut visual, p(100., 100.), p(300., 200.));
    visual.simulate_keystrokes("ctrl-c");
    assert!(!frame_present(&overlay, &mut visual));
    visual.run_until_parked();
    let jobs = queue.jobs();
    assert_eq!(jobs.len(), 1);
    assert!(jobs[0].copy_color.is_none());
}

#[test]
fn save_failure_restores_state_enter_retries_with_picked_colour_and_escape_cancels() {
    let mut cx = TestAppContext::single();
    let queue = SaveQueue::new(vec![
        Err("disk full".into()),
        Err("clipboard busy".into()),
        Ok(PathBuf::from("C:/synthetic/retry.png")),
    ]);
    let (overlay, mut visual) = open_overlay(&mut cx, synthetic_frame(1000, 750), &queue);

    drag(&mut visual, p(100., 100.), p(300., 200.));
    draw_stroke(&mut visual, &[p(20., 20.), p(60., 20.)]);

    // Alt+click samples the exact click pixel, copies that hex (instead of
    // the image), and still saves the annotated crop.
    let alt = Modifiers {
        alt: true,
        ..Modifiers::none()
    };
    visual.simulate_mouse_move(p(150., 150.), None, alt);
    visual.simulate_mouse_down(p(150., 150.), MouseButton::Left, alt);
    visual.simulate_mouse_up(p(150., 150.), MouseButton::Left, alt);

    let jobs = queue.jobs();
    assert_eq!(jobs.len(), 1);
    // 150 * 1.25 = 187.5 -> 188; frame pixel is R=188, G=188, B=0x40.
    assert_eq!(jobs[0].copy_color.as_deref(), Some("#BCBC40"));
    // Failure restores the frame, selection, strokes, error banner state and
    // the picked colour for Enter's retry.
    assert!(frame_present(&overlay, &mut visual));
    assert!(selection(&overlay, &mut visual).is_some());
    assert_eq!(stroke_count(&overlay, &mut visual), 1);
    assert_eq!(
        saved_error(&overlay, &mut visual).as_deref(),
        Some("Screenshot failed: disk full")
    );
    assert_eq!(
        retry_color(&overlay, &mut visual).as_deref(),
        Some("#BCBC40")
    );

    // A second failure keeps the error updated and the colour for retry.
    visual.dispatch_action(Finish);
    assert_eq!(queue.jobs().len(), 2);
    assert_eq!(queue.jobs()[1].copy_color.as_deref(), Some("#BCBC40"));
    assert!(frame_present(&overlay, &mut visual));
    assert_eq!(
        saved_error(&overlay, &mut visual).as_deref(),
        Some("Screenshot failed: clipboard busy")
    );

    // Enter retries with the picked colour and succeeds, clearing everything.
    visual.dispatch_action(Finish);
    assert_eq!(queue.jobs().len(), 3);
    assert_eq!(queue.jobs()[2].copy_color.as_deref(), Some("#BCBC40"));
    assert!(!frame_present(&overlay, &mut visual));
    assert!(selection(&overlay, &mut visual).is_none());
    assert_eq!(stroke_count(&overlay, &mut visual), 0);
    assert!(saved_error(&overlay, &mut visual).is_none());
    assert!(retry_color(&overlay, &mut visual).is_none());
}

#[test]
fn escape_cancels_without_selection_and_after_failure() {
    let mut cx = TestAppContext::single();
    let queue = SaveQueue::new(vec![]);
    let (overlay, mut visual) = open_overlay(&mut cx, synthetic_frame(800, 600), &queue);

    assert!(frame_present(&overlay, &mut visual));
    // Escape before any selection cancels the capture.
    visual.dispatch_action(Cancel);
    assert!(!frame_present(&overlay, &mut visual));
    assert!(selection(&overlay, &mut visual).is_none());

    // Reopen for the failure path: failure restores, then Escape cancels.
    let mut cx = TestAppContext::single();
    let queue = SaveQueue::new(vec![Err("nope".into())]);
    let (overlay, mut visual) = open_overlay(&mut cx, synthetic_frame(800, 600), &queue);
    drag(&mut visual, p(100., 100.), p(300., 200.));
    visual.dispatch_action(Finish);
    assert!(frame_present(&overlay, &mut visual));
    assert!(saved_error(&overlay, &mut visual).is_some());
    visual.dispatch_action(Cancel);
    assert!(!frame_present(&overlay, &mut visual));
    assert!(saved_error(&overlay, &mut visual).is_none());
    assert!(retry_color(&overlay, &mut visual).is_none());
}

#[test]
fn alt_picker_shows_on_alt_press_before_mouse_moves_and_clamps() {
    let mut cx = TestAppContext::single();
    let queue = SaveQueue::new(vec![]);
    let (overlay, mut visual) = open_overlay(&mut cx, synthetic_frame(1000, 750), &queue);

    drag(&mut visual, p(100., 100.), p(300., 200.));
    // Move the cursor before Alt is pressed; this becomes the last cursor.
    visual.simulate_mouse_move(p(150., 150.), None, Modifiers::none());
    visual.simulate_modifiers_change(Modifiers {
        alt: true,
        ..Modifiers::none()
    });
    let (alt_held, pick_color, picker_visible) = visual.update(|_, app| {
        let overlay = overlay.read(app);
        (
            overlay.state.alt_held,
            overlay.state.pick_color.clone(),
            overlay.state.picker_visible(),
        )
    });
    assert!(alt_held);
    assert!(picker_visible);
    assert_eq!(pick_color.as_deref(), Some("#BCBC40"));

    // Moving without Alt clears the picker visibility.
    visual.simulate_mouse_move(p(151., 151.), None, Modifiers::none());
    let (alt_held, picker_visible) = visual.update(|_, app| {
        let overlay = overlay.read(app);
        (overlay.state.alt_held, overlay.state.picker_visible())
    });
    assert!(!alt_held);
    assert!(!picker_visible);

    // Clamp near the bottom-right corner.
    visual.simulate_mouse_move(p(795., 595.), None, Modifiers::none());
    visual.simulate_modifiers_change(Modifiers {
        alt: true,
        ..Modifiers::none()
    });
    let picker_pos = visual.update(|window, app| {
        let overlay = overlay.read(app);
        let cursor = overlay.state.pointer.unwrap();
        geometry::picker_origin(cursor, window.viewport_size())
    });
    assert_eq!(picker_pos, p(800. - 104., 600. - 32.));
}

fn redraw(visual: &mut VisualTestContext) {
    visual.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
}

fn center(bounds: Bounds<Pixels>) -> Point<Pixels> {
    point(
        bounds.origin.x + bounds.size.width * 0.5,
        bounds.origin.y + bounds.size.height * 0.5,
    )
}

#[test]
fn toolbar_buttons_undo_copy_and_clicks_never_start_a_stroke() {
    let mut cx = TestAppContext::single();
    let queue = SaveQueue::new(vec![Ok(PathBuf::from("C:/synthetic/copy.png"))]);
    let (overlay, mut visual) = open_overlay(&mut cx, synthetic_frame(800, 600), &queue);
    drag(&mut visual, p(100., 100.), p(300., 200.));
    draw_stroke(&mut visual, &[p(20., 20.), p(80., 20.)]);
    assert_eq!(stroke_count(&overlay, &mut visual), 1);

    redraw(&mut visual);
    let toolbar = visual.debug_bounds("capture-toolbar").unwrap();
    let undo = visual.debug_bounds("undo").unwrap();
    let copy = visual.debug_bounds("copy").unwrap();
    assert!(toolbar.contains(&undo.origin));
    assert!(toolbar.contains(&copy.origin));

    // Clicking the toolbar margin never starts a stroke.
    let margin = point(toolbar.origin.x + px(2.), toolbar.origin.y + px(2.));
    visual.simulate_click(margin, Modifiers::none());
    let live = visual.update(|_, app| overlay.read(app).state.live_stroke.clone());
    assert!(live.is_none());
    assert_eq!(stroke_count(&overlay, &mut visual), 1);

    // The Undo button pops the stroke; once empty it is disabled/inert.
    visual.simulate_click(center(undo), Modifiers::none());
    assert_eq!(stroke_count(&overlay, &mut visual), 0);
    redraw(&mut visual);
    let undo = visual.debug_bounds("undo").unwrap();
    visual.simulate_click(center(undo), Modifiers::none());
    assert_eq!(stroke_count(&overlay, &mut visual), 0);

    // The red Copy button finishes without a picked colour.
    redraw(&mut visual);
    let copy = visual.debug_bounds("copy").unwrap();
    visual.simulate_click(center(copy), Modifiers::none());
    assert!(!frame_present(&overlay, &mut visual));
    let jobs = queue.jobs();
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0].copy_color, None);
}

#[test]
fn new_capture_supersedes_pending_failure_and_honors_hide_delay() {
    let mut cx = TestAppContext::single();
    let queue = SaveQueue::new(vec![Err("old capture".into())]);
    let capture_calls = Arc::new(AtomicUsize::new(0));
    let capture: CaptureFn = {
        let capture_calls = capture_calls.clone();
        Arc::new(move || {
            capture_calls.fetch_add(1, Ordering::SeqCst);
            Ok(synthetic_frame(640, 480))
        })
    };
    let window = cx.open_window(size(px(800.), px(600.)), |window, cx| {
        Overlay::new_for_test_with_capture(
            window,
            cx,
            synthetic_frame(800, 600),
            queue.save_fn(),
            capture,
        )
    });
    let overlay = window.root(&mut cx).unwrap();
    let any: AnyWindowHandle = window.into();
    let mut visual = VisualTestContext::from_window(any, &cx);

    drag(&mut visual, p(100., 100.), p(300., 200.));
    visual.dispatch_action(Finish);
    assert!(frame_present(&overlay, &mut visual));
    assert!(saved_error(&overlay, &mut visual).is_some());

    // A new capture immediately clears the pending failure state. Because the
    // overlay was visible, it is hidden and the capture waits 220 ms.
    visual.update(|window, cx| {
        overlay.update(cx, |overlay, cx| overlay.start_after(0, window, cx));
    });
    assert!(!frame_present(&overlay, &mut visual));
    assert!(saved_error(&overlay, &mut visual).is_none());
    assert!(selection(&overlay, &mut visual).is_none());
    visual.run_until_parked();
    assert_eq!(capture_calls.load(Ordering::SeqCst), 0);

    visual
        .background_executor
        .advance_clock(Duration::from_millis(219));
    visual.run_until_parked();
    assert_eq!(capture_calls.load(Ordering::SeqCst), 0);
    visual
        .background_executor
        .advance_clock(Duration::from_millis(1));
    visual.run_until_parked();
    assert_eq!(capture_calls.load(Ordering::SeqCst), 1);
    assert!(frame_present(&overlay, &mut visual));
    let dims = visual.update(|_, app| {
        let overlay = overlay.read(app);
        overlay
            .frame
            .as_ref()
            .map(|frame| (frame.width, frame.height))
    });
    assert_eq!(dims, Some((640, 480)));
}

#[test]
fn window_deactivation_clears_the_picker_and_cancels() {
    let mut cx = TestAppContext::single();
    let queue = SaveQueue::new(vec![]);
    let (overlay, mut visual) = open_overlay(&mut cx, synthetic_frame(800, 600), &queue);
    visual.update(|window, _| window.activate_window());
    visual.run_until_parked();

    drag(&mut visual, p(100., 100.), p(300., 200.));
    visual.simulate_mouse_move(p(150., 150.), None, Modifiers::none());
    visual.simulate_modifiers_change(Modifiers {
        alt: true,
        ..Modifiers::none()
    });
    assert!(visual.update(|_, app| overlay.read(app).state.picker_visible()));

    visual.deactivate_window();
    let (frame_present, alt_held, picker_visible) = visual.update(|_, app| {
        let overlay = overlay.read(app);
        (
            overlay.frame.is_some(),
            overlay.state.alt_held,
            overlay.state.picker_visible(),
        )
    });
    // The reference's Windows click-away cancels the overlay; the picker is
    // cleared either way.
    assert!(!frame_present);
    assert!(!alt_held);
    assert!(!picker_visible);
}

#[test]
fn close_request_cancels_overlay_without_closing_window_and_ignores_saving() {
    let mut cx = TestAppContext::single();
    let queue = SaveQueue::new(vec![Ok(PathBuf::from("C:/synthetic/next.png"))]);
    let capture_calls = Arc::new(AtomicUsize::new(0));
    let capture: CaptureFn = {
        let capture_calls = capture_calls.clone();
        Arc::new(move || {
            capture_calls.fetch_add(1, Ordering::SeqCst);
            Ok(synthetic_frame(800, 600))
        })
    };
    let window = cx.open_window(size(px(800.), px(600.)), |window, cx| {
        Overlay::new_for_test_with_capture(
            window,
            cx,
            synthetic_frame(800, 600),
            queue.save_fn(),
            capture,
        )
    });
    let overlay = window.root(&mut cx).unwrap();
    let any: AnyWindowHandle = window.into();
    let mut visual = VisualTestContext::from_window(any, &cx);

    assert!(frame_present(&overlay, &mut visual));
    // Alt+F4 (WM_CLOSE) cancels like Escape, but the window survives.
    assert!(!visual.simulate_close());
    assert!(!frame_present(&overlay, &mut visual));
    assert!(!visual.simulate_close());

    // The surviving window accepts a new capture.
    visual.update(|window, cx| {
        overlay.update(cx, |overlay, cx| overlay.start_after(0, window, cx));
    });
    visual.run_until_parked();
    assert_eq!(capture_calls.load(Ordering::SeqCst), 1);
    assert!(frame_present(&overlay, &mut visual));

    // A close request while saving is ignored and lets the save complete.
    drag(&mut visual, p(100., 100.), p(300., 200.));
    assert!(selection(&overlay, &mut visual).is_some());
    visual.update(|window, cx| {
        window.dispatch_action(Finish.boxed_clone(), cx);
    });
    assert!(visual.update(|_, app| overlay.read(app).state.saving));
    assert!(!visual.simulate_close());
    assert!(visual.update(|_, app| overlay.read(app).state.saving));
    visual.run_until_parked();
    assert!(!visual.update(|_, app| overlay.read(app).state.saving));
    assert_eq!(queue.jobs().len(), 1);
}

#[test]
fn toolbar_clicks_never_start_a_stroke() {
    let mut cx = TestAppContext::single();
    let queue = SaveQueue::new(vec![]);
    let (overlay, mut visual) = open_overlay(&mut cx, synthetic_frame(800, 600), &queue);

    drag(&mut visual, p(100., 100.), p(300., 200.));
    let committed = selection(&overlay, &mut visual).unwrap();
    let toolbar = geometry::toolbar_origin(committed, size(px(800.), px(600.)));
    let click = point(toolbar.x + px(10.), toolbar.y + px(10.));
    visual.simulate_mouse_move(click, None, Modifiers::none());
    visual.simulate_mouse_down(click, MouseButton::Left, Modifiers::none());
    let moved = point(click.x + px(40.), click.y);
    visual.simulate_mouse_move(moved, Some(MouseButton::Left), Modifiers::none());
    visual.simulate_mouse_up(moved, MouseButton::Left, Modifiers::none());

    let (live, strokes) = visual.update(|_, app| {
        let overlay = overlay.read(app);
        (
            overlay.state.live_stroke.clone(),
            overlay.state.strokes.len(),
        )
    });
    assert!(live.is_none());
    assert_eq!(strokes, 0);
}

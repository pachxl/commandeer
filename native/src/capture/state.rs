//! Pure overlay interaction state: selection/stroke transitions, Alt picker
//! visibility, finish snapshots, and failure restoration.

use gpui::{Bounds, Pixels, Point};

use super::geometry;

#[derive(Clone)]
pub struct FinishSnapshot {
    pub selection: Bounds<Pixels>,
    pub strokes: Vec<Vec<Point<Pixels>>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DownAction {
    Ignored,
    StartDrag,
    StartStroke,
    SampleAndFinish(Point<Pixels>),
}

#[derive(Default)]
pub struct OverlayState {
    pub selection: Option<Bounds<Pixels>>,
    pub drag_origin: Option<Point<Pixels>>,
    /// Last known cursor position (the reference's `cursorRef`). It survives
    /// resets so Alt pressed after a failed save can still sample immediately.
    pub pointer: Option<Point<Pixels>>,
    pub strokes: Vec<Vec<Point<Pixels>>>,
    pub live_stroke: Option<Vec<Point<Pixels>>>,
    pub alt_held: bool,
    pub pick_color: Option<String>,
    pub error: Option<String>,
    pub retry_copy_color: Option<String>,
    pub saving: bool,
}

impl OverlayState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn reset_for_new_capture(&mut self) {
        let pointer = self.pointer;
        *self = Self::default();
        self.pointer = pointer;
    }

    pub fn reset(&mut self) {
        let pointer = self.pointer;
        *self = Self::default();
        self.pointer = pointer;
    }

    pub fn visible_box(&self) -> Option<Bounds<Pixels>> {
        self.selection.or_else(|| {
            self.drag_origin
                .zip(self.pointer)
                .map(|(origin, end)| geometry::normalize_drag(origin, end))
        })
    }

    /// Committed strokes plus the live stroke once it has more than one point
    /// (matching the reference preview).
    pub fn preview_strokes(&self) -> Vec<Vec<Point<Pixels>>> {
        let mut strokes = self.strokes.clone();
        if let Some(live) = self.live_stroke.as_ref()
            && live.len() > 1
        {
            strokes.push(live.clone());
        }
        strokes
    }

    pub fn can_undo(&self) -> bool {
        !self.strokes.is_empty()
    }

    pub fn mouse_down(&mut self, position: Point<Pixels>, alt: bool) -> DownAction {
        self.pointer = Some(position);
        if self.saving {
            return DownAction::Ignored;
        }
        if self.selection.is_some() {
            if alt {
                return DownAction::SampleAndFinish(position);
            }
            self.live_stroke = Some(vec![position]);
            DownAction::StartStroke
        } else {
            self.drag_origin = Some(position);
            DownAction::StartDrag
        }
    }

    pub fn mouse_move(&mut self, position: Point<Pixels>, alt: bool) {
        self.pointer = Some(position);
        if self.saving {
            return;
        }
        if self.selection.is_some() {
            // Track from the event modifiers too, so a missed key-up cannot
            // leave a stuck picker.
            self.alt_held = alt;
        }
        if let Some(stroke) = self.live_stroke.as_mut()
            && let Some(&last) = stroke.last()
            && geometry::should_append_stroke_point(last, position)
        {
            stroke.push(position);
        }
    }

    pub fn mouse_up(&mut self, position: Point<Pixels>) {
        self.pointer = Some(position);
        if self.saving {
            return;
        }
        if self.selection.is_none() {
            if let Some(origin) = self.drag_origin.take() {
                self.selection = geometry::selection_from_drag(origin, position);
            }
            return;
        }
        if let Some(live) = self.live_stroke.take()
            && let Some(stroke) = geometry::commit_stroke(live)
        {
            self.strokes.push(stroke);
        }
    }

    pub fn undo(&mut self) {
        self.live_stroke = None;
        self.strokes.pop();
    }

    /// Alt pressed in the annotate stage; returns whether the picker should be
    /// sampled now (a cursor position is already known).
    pub fn alt_down(&mut self) -> bool {
        if self.selection.is_some() && !self.saving {
            self.alt_held = true;
            self.pointer.is_some()
        } else {
            false
        }
    }

    pub fn alt_up(&mut self) {
        self.alt_held = false;
    }

    pub fn needs_sample(&self) -> bool {
        !self.saving && self.selection.is_some() && self.alt_held && self.pointer.is_some()
    }

    pub fn picker_visible(&self) -> bool {
        !self.saving
            && self.selection.is_some()
            && self.alt_held
            && self.pointer.is_some()
            && self.pick_color.is_some()
    }

    /// Start a finish: guards double commits, snapshots the committed
    /// selection/strokes, and resets the visible UI immediately.
    pub fn begin_finish(&mut self) -> Option<FinishSnapshot> {
        if self.saving {
            return None;
        }
        let selection = self.selection?;
        let snapshot = FinishSnapshot {
            selection,
            strokes: self.strokes.clone(),
        };
        let pointer = self.pointer;
        *self = Self::default();
        self.pointer = pointer;
        self.saving = true;
        Some(snapshot)
    }

    pub fn finish_succeeded(&mut self) {
        self.saving = false;
    }

    pub fn finish_failed(
        &mut self,
        snapshot: FinishSnapshot,
        error: &str,
        copy_color: Option<String>,
    ) {
        let pointer = self.pointer;
        *self = Self::default();
        self.pointer = pointer;
        self.selection = Some(snapshot.selection);
        self.strokes = snapshot.strokes;
        self.error = Some(format!("Screenshot failed: {error}"));
        self.retry_copy_color = copy_color;
    }
}

pub fn error_banner_text(finish_error: &str) -> String {
    format!("{finish_error} — press Enter to retry or Esc to cancel.")
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{point, px};

    fn p(x: f32, y: f32) -> Point<Pixels> {
        point(px(x), px(y))
    }

    fn select(state: &mut OverlayState, x0: f32, y0: f32, x1: f32, y1: f32) {
        state.mouse_down(p(x0, y0), false);
        state.mouse_move(p(x1, y1), false);
        state.mouse_up(p(x1, y1));
    }

    #[test]
    fn selection_stroke_undo_transitions() {
        let mut state = OverlayState::new();
        // Stray click: below the 4 px threshold never commits a selection.
        select(&mut state, 10., 10., 13., 30.);
        assert!(state.selection.is_none());
        assert!(state.visible_box().is_none());

        // Reverse drag commits the normalized box.
        select(&mut state, 200., 150., 100., 50.);
        let selection = state.selection.unwrap();
        assert_eq!(selection.origin, p(100., 50.));
        assert_eq!(selection.size.width, px(100.));
        assert_eq!(selection.size.height, px(100.));

        // A drag may start anywhere; it is not restricted to the selection.
        assert_eq!(state.mouse_down(p(0., 0.), false), DownAction::StartStroke);
        // Sub-2 px movement is dropped.
        state.mouse_move(p(1., 0.), false);
        assert_eq!(state.live_stroke.as_ref().unwrap().len(), 1);
        state.mouse_move(p(2., 0.), false);
        assert_eq!(state.live_stroke.as_ref().unwrap().len(), 2);
        state.mouse_move(p(2.5, 0.), false);
        assert_eq!(state.live_stroke.as_ref().unwrap().len(), 2);
        state.mouse_move(p(20., 0.), false);
        state.mouse_up(p(20., 0.));
        assert_eq!(state.strokes.len(), 1);
        assert!(state.can_undo());

        // A tiny stroke is discarded on mouse up.
        state.mouse_down(p(5., 5.), false);
        state.mouse_move(p(8., 5.), false);
        state.mouse_up(p(8., 5.));
        assert_eq!(state.strokes.len(), 1);

        state.undo();
        assert!(state.strokes.is_empty());
        assert!(!state.can_undo());
        state.undo();
        assert!(state.strokes.is_empty());
    }

    #[test]
    fn undo_clears_an_in_progress_stroke() {
        let mut state = OverlayState::new();
        select(&mut state, 0., 0., 100., 100.);
        state.mouse_down(p(10., 10.), false);
        state.mouse_move(p(50., 10.), false);
        state.undo();
        assert!(state.live_stroke.is_none());
        state.mouse_up(p(50., 10.));
        assert!(state.strokes.is_empty());
    }

    #[test]
    fn alt_picker_state_and_blur_clearing() {
        let mut state = OverlayState::new();
        // Before selection, Alt does not arm the picker.
        state.mouse_move(p(50., 50.), true);
        assert!(!state.alt_down());
        assert!(!state.alt_held);

        select(&mut state, 0., 0., 100., 100.);
        // pointer known from the drag -> Alt press needs a sample right away.
        assert!(state.alt_down());
        assert!(state.alt_held);
        assert!(state.needs_sample());
        state.pick_color = Some("#112233".into());
        assert!(state.picker_visible());

        // Blur clears the picker without moving the mouse.
        state.alt_up();
        assert!(!state.alt_held);
        assert!(!state.picker_visible());
        assert!(!state.needs_sample());

        // A mouse move supplies the modifier flag as a fallback.
        state.mouse_move(p(60., 60.), true);
        assert!(state.alt_held);
        assert!(state.needs_sample());
        state.mouse_move(p(60., 60.), false);
        assert!(!state.alt_held);
        assert!(!state.picker_visible());

        // Alt+click in the annotate stage requests a colour pick + finish.
        assert_eq!(
            state.mouse_down(p(60., 60.), true),
            DownAction::SampleAndFinish(p(60., 60.))
        );
    }

    #[test]
    fn alt_press_without_cursor_defers_sampling_until_mouse_moves() {
        let mut state = OverlayState::new();
        // Commit selection directly, without ever seeing a mouse event.
        state.selection = Some(Bounds::from_corners(p(0., 0.), p(100., 100.)));
        assert!(!state.alt_down());
        assert!(state.alt_held);
        assert!(!state.needs_sample());
        assert!(!state.picker_visible());
        state.mouse_move(p(40., 40.), true);
        assert!(state.needs_sample());
        state.pick_color = Some("#AABBCC".into());
        assert!(state.picker_visible());
    }

    #[test]
    fn finish_guards_and_failure_restore() {
        let mut state = OverlayState::new();
        assert!(state.begin_finish().is_none());
        select(&mut state, 10., 20., 110., 120.);
        state.mouse_down(p(30., 30.), false);
        state.mouse_move(p(80., 30.), false);
        state.mouse_up(p(80., 30.));
        assert_eq!(state.strokes.len(), 1);

        let snapshot = state.begin_finish().unwrap();
        assert!(state.saving);
        assert!(state.selection.is_none());
        assert!(state.strokes.is_empty());
        // Double Enter cannot start a second save.
        assert!(state.begin_finish().is_none());
        // Input is inert while saving.
        assert_eq!(state.mouse_down(p(1., 1.), false), DownAction::Ignored);

        state.finish_failed(snapshot, "disk full", Some("#ABCDEF".into()));
        assert!(!state.saving);
        let selection = state.selection.unwrap();
        assert_eq!(selection.origin, p(10., 20.));
        assert_eq!(state.strokes.len(), 1);
        assert_eq!(state.error.as_deref(), Some("Screenshot failed: disk full"));
        assert_eq!(state.retry_copy_color.as_deref(), Some("#ABCDEF"));
        assert_eq!(
            error_banner_text(state.error.as_deref().unwrap()),
            "Screenshot failed: disk full — press Enter to retry or Esc to cancel."
        );

        // Enter retries with the stored colour; the error clears on retry.
        let retry_copy = state.retry_copy_color.clone();
        state.begin_finish().unwrap();
        assert!(state.error.is_none());
        assert!(state.retry_copy_color.is_none());
        assert_eq!(retry_copy.as_deref(), Some("#ABCDEF"));
        state.finish_succeeded();
        assert!(!state.saving);
        assert!(state.selection.is_none());

        // Failure after a plain Copy does not keep an old picked colour.
        select(&mut state, 0., 0., 50., 50.);
        let snapshot = state.begin_finish().unwrap();
        state.finish_failed(snapshot, "clipboard busy", None);
        assert!(state.retry_copy_color.is_none());
    }

    #[test]
    fn cancel_and_new_capture_clear_pending_state() {
        let mut state = OverlayState::new();
        select(&mut state, 0., 0., 100., 100.);
        state.error = Some("old".into());
        state.retry_copy_color = Some("#000000".into());
        state.alt_held = true;
        state.pick_color = Some("#111111".into());
        state.reset();
        assert!(state.selection.is_none());
        assert!(state.strokes.is_empty());
        assert!(state.error.is_none());
        assert!(state.retry_copy_color.is_none());
        assert!(!state.alt_held);
        assert!(state.pick_color.is_none());
        assert!(!state.saving);

        // A new capture supersedes even an in-flight finish guard.
        select(&mut state, 0., 0., 100., 100.);
        state.begin_finish().unwrap();
        assert!(state.saving);
        state.reset_for_new_capture();
        assert!(!state.saving);
        assert!(state.begin_finish().is_none());
    }
}

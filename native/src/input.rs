//! Palette text editing adapted from the GPUI input example.
//! Zed Industries, Apache-2.0, revision 531fd5df2f7fb9c6f8406f885c5254dfa5755ba9.
//! Commandeer customizes the editing surface, accessibility, and Windows bindings.

use std::{ops::Range, time::Duration};

use crate::views::{a11y::ActiveDescendant, layout::scaled_px as px};
use gpui::{
    App, Bounds, ClipboardItem, ContentMask, Context, CursorStyle, ElementId, ElementInputHandler,
    Entity, EntityInputHandler, FocusHandle, Focusable, Font, GlobalElementId, Hsla, KeyBinding,
    LayoutId, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PaintQuad, Pixels, Point,
    Role, ShapedLine, SharedString, Style, TextAlign, TextRun, UTF16Selection, UnderlineStyle,
    Window, actions, div, fill, point, prelude::*, relative, rgb, rgba, size,
};
use unicode_segmentation::*;

const CLIPBOARD_TEXT_ATTEMPTS: usize = 3;
const CLIPBOARD_RETRY_DELAY: Duration = Duration::from_millis(1);

actions!(
    text_input,
    [
        Backspace,
        Delete,
        WordBackspace,
        WordDelete,
        Left,
        Right,
        WordLeft,
        WordRight,
        SelectLeft,
        SelectRight,
        SelectWordLeft,
        SelectWordRight,
        SelectAll,
        Home,
        End,
        SelectHome,
        SelectEnd,
        ShowCharacterPalette,
        Paste,
        Cut,
        Copy,
        Newline,
        MoveUp,
        MoveDown,
        Undo,
        Redo,
    ]
);

#[derive(Clone)]
struct EditSnapshot {
    content: SharedString,
    selected_range: Range<usize>,
    selection_reversed: bool,
}

#[derive(Clone, Copy)]
enum DragSelection {
    Character,
    Range { start: usize, end: usize },
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ClusterClass {
    Whitespace,
    Punctuation,
    Word,
    Symbol,
}

#[derive(Clone, Copy)]
struct Cluster {
    start: usize,
    end: usize,
    class: ClusterClass,
}

pub struct TextInput {
    focus_handle: FocusHandle,
    content: SharedString,
    placeholder: SharedString,
    aria_label: SharedString,
    active_descendant: Option<ActiveDescendant>,
    selected_range: Range<usize>,
    selection_reversed: bool,
    marked_range: Option<Range<usize>>,
    last_lines: Vec<ShapedLine>,
    last_line_starts: Vec<usize>,
    last_shaped_content: SharedString,
    last_shaped_placeholder: SharedString,
    last_shaped_marked_range: Option<Range<usize>>,
    last_shaped_font: Option<Font>,
    last_shaped_font_size: Pixels,
    last_shaped_color: Option<Hsla>,
    last_bounds: Option<Bounds<Pixels>>,
    last_line_height: Pixels,
    scroll_offset: Pixels,
    is_selecting: bool,
    drag_selection: Option<DragSelection>,
    multiline: bool,
    font_size: f32,
    line_height: Pixels,
    caret_color: Hsla,
    selection_color: Hsla,
    placeholder_color: Hsla,
    undo_stack: Vec<EditSnapshot>,
    redo_stack: Vec<EditSnapshot>,
}

impl TextInput {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self {
            focus_handle: cx.focus_handle(),
            content: "".into(),
            placeholder: "Search commands…".into(),
            aria_label: "Search commands".into(),
            active_descendant: None,
            selected_range: 0..0,
            selection_reversed: false,
            marked_range: None,
            last_lines: Vec::new(),
            last_line_starts: Vec::new(),
            last_shaped_content: "".into(),
            last_shaped_placeholder: "".into(),
            last_shaped_marked_range: None,
            last_shaped_font: None,
            last_shaped_font_size: px(15.),
            last_shaped_color: None,
            last_bounds: None,
            last_line_height: px(20.),
            scroll_offset: px(0.),
            is_selecting: false,
            drag_selection: None,
            multiline: false,
            font_size: 15.,
            line_height: px(20.),
            caret_color: rgb(0xc0caf5).into(),
            selection_color: rgba(0x7aa2f750).into(),
            placeholder_color: rgb(0x858ba5).into(),
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
        }
    }

    /// Configure a freshly constructed input without waking observers.
    pub fn configure(
        &mut self,
        multiline: bool,
        placeholder: &str,
        font_size: f32,
        line_height: Pixels,
        aria_label: &str,
    ) {
        self.multiline = multiline;
        self.placeholder = placeholder.to_owned().into();
        self.font_size = font_size;
        self.line_height = line_height;
        self.last_line_height = line_height;
        self.aria_label = aria_label.to_owned().into();
    }

    pub fn query(&self) -> &str {
        &self.content
    }

    pub fn composing(&self) -> bool {
        self.marked_range.is_some()
    }

    pub fn active_descendant(&self) -> Option<&ActiveDescendant> {
        self.active_descendant.as_ref()
    }

    pub fn set_active_descendant(
        &mut self,
        active_descendant: Option<ActiveDescendant>,
        cx: &mut Context<Self>,
    ) {
        if self.active_descendant != active_descendant {
            self.active_descendant = active_descendant;
            cx.notify();
        }
    }

    pub fn set_text_metrics(
        &mut self,
        font_size: f32,
        line_height: Pixels,
        cx: &mut Context<Self>,
    ) {
        if self.font_size == font_size && self.line_height == line_height {
            return;
        }
        self.font_size = font_size;
        self.line_height = line_height;
        self.last_line_height = line_height;
        cx.notify();
    }

    pub fn set_colors(
        &mut self,
        placeholder: Hsla,
        caret: Hsla,
        selection: Hsla,
        cx: &mut Context<Self>,
    ) {
        if self.placeholder_color == placeholder
            && self.caret_color == caret
            && self.selection_color == selection
        {
            return;
        }
        self.placeholder_color = placeholder;
        self.caret_color = caret;
        self.selection_color = selection;
        cx.notify();
    }

    pub fn set_placeholder(&mut self, value: &str, cx: &mut Context<Self>) {
        if self.placeholder.as_ref() == value {
            return;
        }
        self.placeholder = value.to_owned().into();
        cx.notify();
    }

    /// Cancel any in-flight double/triple-click drag anchor. Its byte offsets
    /// belong to the content that existed when the drag started.
    fn cancel_drag_anchor(&mut self) {
        self.is_selecting = false;
        self.drag_selection = None;
    }

    fn clamp_range(&self, range: Range<usize>) -> Range<usize> {
        clamp_text_range(&self.content, range)
    }

    fn debug_assert_ranges_valid(&self) {
        assert_range_valid("selected_range", &self.content, &self.selected_range);
        if let Some(marked) = &self.marked_range {
            assert_range_valid("marked_range", &self.content, marked);
        }
        if let Some(DragSelection::Range { start, end }) = self.drag_selection {
            assert_range_valid("drag_selection", &self.content, &(start..end));
        }
    }

    /// Set the initial/current value without touching the platform input
    /// handler. Useful when constructing a form field before it is mounted.
    pub fn set_initial_value(&mut self, value: &str) {
        self.content = value.to_owned().into();
        self.selected_range = self.content.len()..self.content.len();
        self.selection_reversed = false;
        self.marked_range = None;
        self.last_lines.clear();
        self.last_line_starts.clear();
        self.last_shaped_content = "".into();
        self.scroll_offset = px(0.);
        self.cancel_drag_anchor();
        self.undo_stack.clear();
        self.redo_stack.clear();
        self.debug_assert_ranges_valid();
    }

    pub fn set_query(&mut self, query: String, window: &mut Window, cx: &mut Context<Self>) {
        self.cancel_drag_anchor();
        self.selected_range = 0..self.content.len();
        self.marked_range = None;
        self.replace_text_in_range(None, &query, window, cx);
        self.debug_assert_ranges_valid();
    }

    fn left(&mut self, _: &Left, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.move_to(self.previous_boundary(self.cursor_offset()), window, cx);
        } else {
            self.move_to(self.selected_range.start, window, cx)
        }
    }

    fn right(&mut self, _: &Right, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.move_to(self.next_boundary(self.selected_range.end), window, cx);
        } else {
            self.move_to(self.selected_range.end, window, cx)
        }
    }

    fn word_left(&mut self, _: &WordLeft, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.move_to(
                previous_word_boundary(&self.content, self.cursor_offset()),
                window,
                cx,
            );
        } else {
            self.move_to(self.selected_range.start, window, cx);
        }
    }

    fn word_right(&mut self, _: &WordRight, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.move_to(
                next_word_boundary(&self.content, self.cursor_offset()),
                window,
                cx,
            );
        } else {
            self.move_to(self.selected_range.end, window, cx);
        }
    }

    fn select_left(&mut self, _: &SelectLeft, window: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.previous_boundary(self.cursor_offset()), window, cx);
    }

    fn select_right(&mut self, _: &SelectRight, window: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.next_boundary(self.cursor_offset()), window, cx);
    }

    fn select_word_left(
        &mut self,
        _: &SelectWordLeft,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.select_to(
            previous_word_boundary(&self.content, self.cursor_offset()),
            window,
            cx,
        );
    }

    fn select_word_right(
        &mut self,
        _: &SelectWordRight,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.select_to(
            next_word_boundary(&self.content, self.cursor_offset()),
            window,
            cx,
        );
    }

    fn select_all(&mut self, _: &SelectAll, window: &mut Window, cx: &mut Context<Self>) {
        self.set_selection(0..self.content.len(), false, window, cx);
    }

    fn home_offset(&self) -> usize {
        if self.multiline {
            self.line_bounds(self.cursor_offset()).0
        } else {
            0
        }
    }

    fn end_offset(&self) -> usize {
        if self.multiline {
            self.line_bounds(self.cursor_offset()).1
        } else {
            self.content.len()
        }
    }

    fn home(&mut self, _: &Home, window: &mut Window, cx: &mut Context<Self>) {
        self.move_to(self.home_offset(), window, cx);
    }

    fn end(&mut self, _: &End, window: &mut Window, cx: &mut Context<Self>) {
        self.move_to(self.end_offset(), window, cx);
    }

    fn select_home(&mut self, _: &SelectHome, window: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.home_offset(), window, cx);
    }

    fn select_end(&mut self, _: &SelectEnd, window: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.end_offset(), window, cx);
    }

    fn newline(&mut self, _: &Newline, window: &mut Window, cx: &mut Context<Self>) {
        if self.multiline {
            self.replace_text_in_range(None, "\n", window, cx);
        }
    }

    fn move_up(&mut self, _: &MoveUp, window: &mut Window, cx: &mut Context<Self>) {
        if self.multiline {
            self.move_vertical(-1, window, cx);
        }
    }

    fn move_down(&mut self, _: &MoveDown, window: &mut Window, cx: &mut Context<Self>) {
        if self.multiline {
            self.move_vertical(1, window, cx);
        }
    }

    fn move_vertical(&mut self, delta: isize, window: &mut Window, cx: &mut Context<Self>) {
        let offset = self.cursor_offset();
        let (line_start, line_end) = self.line_bounds(offset);
        let target_start = if delta < 0 {
            if line_start == 0 {
                return;
            }
            self.content[..line_start - 1]
                .rfind('\n')
                .map(|index| index + 1)
                .unwrap_or(0)
        } else {
            if line_end >= self.content.len() {
                return;
            }
            line_end + 1
        };
        let target_end = self.content[target_start..]
            .find('\n')
            .map(|index| target_start + index)
            .unwrap_or(self.content.len());
        let column = offset.saturating_sub(line_start);
        let max_column = target_end.saturating_sub(target_start);
        let clamped = column.min(max_column);
        let mut target = target_start + clamped;
        while target > target_start && !self.content.is_char_boundary(target) {
            target -= 1;
        }
        self.move_to(target, window, cx);
    }

    fn undo(&mut self, _: &Undo, window: &mut Window, cx: &mut Context<Self>) {
        let Some(previous) = self.undo_stack.pop() else {
            return;
        };
        self.redo_stack.push(self.snapshot());
        self.restore(previous, window, cx);
    }

    fn redo(&mut self, _: &Redo, window: &mut Window, cx: &mut Context<Self>) {
        let Some(next) = self.redo_stack.pop() else {
            return;
        };
        self.undo_stack.push(self.snapshot());
        self.restore(next, window, cx);
    }

    fn snapshot(&self) -> EditSnapshot {
        EditSnapshot {
            content: self.content.clone(),
            selected_range: self.selected_range.clone(),
            selection_reversed: self.selection_reversed,
        }
    }

    fn push_undo(&mut self) {
        self.undo_stack.push(self.snapshot());
        if self.undo_stack.len() > 200 {
            self.undo_stack.remove(0);
        }
        self.redo_stack.clear();
    }

    fn restore(&mut self, snapshot: EditSnapshot, window: &mut Window, cx: &mut Context<Self>) {
        self.cancel_drag_anchor();
        self.content = snapshot.content;
        self.selected_range = self.clamp_range(snapshot.selected_range);
        self.selection_reversed = snapshot.selection_reversed;
        self.marked_range = None;
        self.last_lines.clear();
        self.last_line_starts.clear();
        window.notify_text_input_changed(&self.focus_handle);
        window.notify_text_selection_changed(&self.focus_handle);
        self.debug_assert_ranges_valid();
        cx.notify();
    }

    fn line_bounds(&self, offset: usize) -> (usize, usize) {
        let offset = clamp_to_char_boundary(&self.content, offset);
        let start = self.content[..offset]
            .rfind('\n')
            .map(|index| index + 1)
            .unwrap_or(0);
        let end = self.content[offset..]
            .find('\n')
            .map(|index| offset + index)
            .unwrap_or(self.content.len());
        (start, end)
    }

    fn backspace(&mut self, _: &Backspace, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            let prev = self.previous_boundary(self.cursor_offset());
            if self.cursor_offset() == prev {
                if self.content.is_empty() {
                    cx.propagate();
                }
                return;
            }
            self.select_to(prev, window, cx)
        }
        self.replace_text_in_range(None, "", window, cx)
    }

    fn delete(&mut self, _: &Delete, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            let next = self.next_boundary(self.cursor_offset());
            if self.cursor_offset() == next {
                window.play_system_bell();
                return;
            }
            self.select_to(next, window, cx)
        }
        self.replace_text_in_range(None, "", window, cx)
    }

    fn word_backspace(&mut self, _: &WordBackspace, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            let cursor = self.cursor_offset();
            let target = previous_word_boundary(&self.content, cursor);
            if target == cursor {
                return;
            }
            self.select_to(target, window, cx);
        }
        self.replace_text_in_range(None, "", window, cx)
    }

    fn word_delete(&mut self, _: &WordDelete, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            let cursor = self.cursor_offset();
            let target = next_word_boundary(&self.content, cursor);
            if target == cursor {
                return;
            }
            self.select_to(target, window, cx);
        }
        self.replace_text_in_range(None, "", window, cx)
    }

    fn on_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let index = self.index_for_mouse_position(event.position);
        self.is_selecting = true;
        window.request_virtual_keyboard();

        match event.click_count {
            0 | 1 => {
                if event.modifiers.shift {
                    self.select_to(index, window, cx);
                } else {
                    self.move_to(index, window, cx);
                }
                self.drag_selection = Some(DragSelection::Character);
            }
            2 => {
                let range = word_range_at(&self.content, index);
                let (start, end) = (range.start, range.end);
                self.set_selection(range, false, window, cx);
                self.drag_selection = Some(DragSelection::Range { start, end });
            }
            _ => {
                let range = if self.multiline {
                    let (start, end) = self.line_bounds(index);
                    start..end
                } else {
                    0..self.content.len()
                };
                let (start, end) = (range.start, range.end);
                self.set_selection(range, false, window, cx);
                self.drag_selection = Some(DragSelection::Range { start, end });
            }
        }
    }

    fn on_mouse_up(&mut self, _: &MouseUpEvent, _window: &mut Window, _cx: &mut Context<Self>) {
        self.is_selecting = false;
        self.drag_selection = None;
    }

    fn on_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_selecting {
            let index = self.index_for_mouse_position(event.position);
            match self.drag_selection {
                Some(DragSelection::Range { start, end }) => {
                    let (range, reversed) = if index < start {
                        (index..end, true)
                    } else if index > end {
                        (start..index, false)
                    } else {
                        (start..end, false)
                    };
                    self.set_selection(range, reversed, window, cx);
                }
                _ => self.select_to(index, window, cx),
            }
        }
    }

    fn show_character_palette(
        &mut self,
        _: &ShowCharacterPalette,
        window: &mut Window,
        _: &mut Context<Self>,
    ) {
        window.show_character_palette();
    }

    fn paste(&mut self, _: &Paste, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = read_clipboard_text(cx) {
            if self.multiline {
                let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
                self.replace_text_in_range(None, &normalized, window, cx);
            } else {
                let single_line = text.replace("\r\n", " ").replace(['\r', '\n'], " ");
                self.replace_text_in_range(None, &single_line, window, cx);
            }
        }
    }

    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        let range = self.clamp_range(self.selected_range.clone());
        if !range.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(self.content[range].to_string()));
        }
    }
    fn cut(&mut self, _: &Cut, window: &mut Window, cx: &mut Context<Self>) {
        let range = self.clamp_range(self.selected_range.clone());
        if !range.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(self.content[range].to_string()));
            self.replace_text_in_range(None, "", window, cx)
        }
    }

    fn set_selection(
        &mut self,
        range: Range<usize>,
        reversed: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let range = self.clamp_range(range);
        if self.selected_range == range && self.selection_reversed == reversed {
            return;
        }
        self.selected_range = range;
        self.selection_reversed = reversed;
        self.debug_assert_ranges_valid();
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify()
    }

    fn move_to(&mut self, offset: usize, window: &Window, cx: &mut Context<Self>) {
        self.set_selection(offset..offset, false, window, cx);
    }

    fn cursor_offset(&self) -> usize {
        if self.selection_reversed {
            self.selected_range.start
        } else {
            self.selected_range.end
        }
    }

    fn line_index_for_offset(&self, offset: usize) -> usize {
        if self.last_line_starts.is_empty() {
            return 0;
        }
        let offset = offset.min(self.content.len());
        match self.last_line_starts.binary_search(&offset) {
            Ok(index) => index,
            Err(index) => index.saturating_sub(1),
        }
    }

    fn offset_x(&self, offset: usize) -> Option<(usize, Pixels)> {
        let line_index = self
            .line_index_for_offset(offset)
            .min(self.last_lines.len().saturating_sub(1));
        let line = self.last_lines.get(line_index)?;
        let start = self.last_line_starts.get(line_index).copied().unwrap_or(0);
        let relative = offset.saturating_sub(start).min(line.text.len());
        let mut relative = relative.min(line.text.len());
        while relative > 0 && !line.text.is_char_boundary(relative) {
            relative -= 1;
        }
        Some((line_index, line.x_for_index(relative)))
    }

    fn index_for_mouse_position(&self, position: Point<Pixels>) -> usize {
        if self.content.is_empty() {
            return 0;
        }
        let (Some(bounds), Some(line)) = (self.last_bounds.as_ref(), self.last_lines.first())
        else {
            return self.cursor_offset();
        };
        if self.last_shaped_content != self.content {
            return self.cursor_offset();
        }
        if !self.multiline {
            if position.y < bounds.top() {
                return 0;
            }
            if position.y > bounds.bottom() {
                return self.content.len();
            }
            return line.closest_index_for_x(position.x - bounds.left() + self.scroll_offset);
        }
        if position.y < bounds.top() {
            return 0;
        }
        let line_height = self.last_line_height.max(px(1.));
        let relative_y = (position.y - bounds.top()).max(px(0.));
        let line_index =
            ((relative_y / line_height) as usize).min(self.last_lines.len().saturating_sub(1));
        let Some(line) = self.last_lines.get(line_index) else {
            return self.cursor_offset();
        };
        let start = self.last_line_starts.get(line_index).copied().unwrap_or(0);
        let relative = line.closest_index_for_x((position.x - bounds.left()).max(px(0.)));
        (start + relative).min(self.content.len())
    }

    fn select_to(&mut self, offset: usize, window: &Window, cx: &mut Context<Self>) {
        let (mut start, mut end) = (self.selected_range.start, self.selected_range.end);
        let mut reversed = self.selection_reversed;
        if reversed {
            start = offset;
        } else {
            end = offset;
        }
        if end < start {
            reversed = !reversed;
            std::mem::swap(&mut start, &mut end);
        }
        self.set_selection(start..end, reversed, window, cx);
    }

    fn offset_from_utf16(&self, offset: usize) -> usize {
        let mut utf8_offset = 0;
        let mut utf16_count = 0;

        for ch in self.content.chars() {
            if utf16_count >= offset {
                break;
            }
            utf16_count += ch.len_utf16();
            utf8_offset += ch.len_utf8();
        }

        utf8_offset
    }

    fn offset_to_utf16(&self, offset: usize) -> usize {
        let mut utf16_offset = 0;
        let mut utf8_count = 0;

        for ch in self.content.chars() {
            if utf8_count >= offset {
                break;
            }
            utf8_count += ch.len_utf8();
            utf16_offset += ch.len_utf16();
        }

        utf16_offset
    }

    fn range_to_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.offset_to_utf16(range.start)..self.offset_to_utf16(range.end)
    }

    fn range_from_utf16(&self, range_utf16: &Range<usize>) -> Range<usize> {
        self.offset_from_utf16(range_utf16.start)..self.offset_from_utf16(range_utf16.end)
    }

    fn previous_boundary(&self, offset: usize) -> usize {
        self.content
            .grapheme_indices(true)
            .rev()
            .find_map(|(idx, _)| (idx < offset).then_some(idx))
            .unwrap_or(0)
    }

    fn next_boundary(&self, offset: usize) -> usize {
        self.content
            .grapheme_indices(true)
            .find_map(|(idx, _)| (idx > offset).then_some(idx))
            .unwrap_or(self.content.len())
    }

    pub fn reset(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.content = "".into();
        self.selected_range = 0..0;
        self.selection_reversed = false;
        self.marked_range = None;
        self.last_lines.clear();
        self.last_line_starts.clear();
        self.last_shaped_content = "".into();
        self.last_shaped_marked_range = None;
        self.last_bounds = None;
        self.scroll_offset = px(0.);
        self.cancel_drag_anchor();
        self.undo_stack.clear();
        self.redo_stack.clear();
        self.debug_assert_ranges_valid();
        window.notify_text_input_changed(&self.focus_handle);
        cx.notify();
    }
}

fn clamp_to_char_boundary(text: &str, offset: usize) -> usize {
    let mut offset = offset.min(text.len());
    while offset > 0 && !text.is_char_boundary(offset) {
        offset -= 1;
    }
    offset
}

fn clamp_text_range(text: &str, range: Range<usize>) -> Range<usize> {
    let start = clamp_to_char_boundary(text, range.start);
    let mut end = clamp_to_char_boundary(text, range.end);
    if end < start {
        end = start;
    }
    start..end
}

fn assert_range_valid(name: &str, content: &str, range: &Range<usize>) {
    debug_assert!(
        range.start <= range.end,
        "{name} is reversed: {range:?} for content len {}",
        content.len()
    );
    debug_assert!(
        range.end <= content.len(),
        "{name} is past content end {}: {range:?}",
        content.len()
    );
    debug_assert!(
        content.is_char_boundary(range.start) && content.is_char_boundary(range.end),
        "{name} is not on character boundaries: {range:?}"
    );
}

fn read_unicode_text_with_retry(
    mut read: impl FnMut() -> Result<String, arboard::Error>,
) -> Option<String> {
    for attempt in 0..CLIPBOARD_TEXT_ATTEMPTS {
        match read() {
            Ok(text) => return Some(text),
            Err(arboard::Error::ClipboardOccupied) if attempt + 1 < CLIPBOARD_TEXT_ATTEMPTS => {
                std::thread::sleep(CLIPBOARD_RETRY_DELAY);
            }
            Err(_) => return None,
        }
    }
    None
}

#[cfg(not(test))]
fn read_system_clipboard_text() -> Option<String> {
    read_unicode_text_with_retry(|| {
        let mut clipboard = arboard::Clipboard::new()?;
        clipboard.get_text()
    })
}

#[cfg(test)]
fn read_clipboard_text(cx: &mut Context<TextInput>) -> Option<String> {
    cx.read_from_clipboard().and_then(|item| item.text())
}

#[cfg(not(test))]
fn read_clipboard_text(_cx: &mut Context<TextInput>) -> Option<String> {
    read_system_clipboard_text()
}

fn is_punctuation_char(c: char) -> bool {
    if c.is_ascii() {
        return c.is_ascii_punctuation() && c != '_';
    }
    matches!(
        c,
        '\u{00A1}'..='\u{00BF}'
            | '\u{2010}'..='\u{2027}'
            | '\u{2030}'..='\u{205E}'
            | '\u{3001}'..='\u{3003}'
            | '\u{3008}'..='\u{3011}'
            | '\u{3014}'..='\u{301F}'
            | '\u{FE10}'..='\u{FE19}'
            | '\u{FE30}'..='\u{FE52}'
            | '\u{FE54}'..='\u{FE66}'
            | '\u{FE68}'..='\u{FE6B}'
            | '\u{FF01}'..='\u{FF0F}'
            | '\u{FF1A}'..='\u{FF20}'
            | '\u{FF3B}'..='\u{FF40}'
            | '\u{FF5B}'..='\u{FF65}'
    )
}

fn cluster_class(cluster: &str) -> ClusterClass {
    let mut has_word = false;
    let mut has_symbol = false;
    let mut has_punctuation = false;
    for ch in cluster.chars() {
        if ch.is_whitespace() {
            continue;
        }
        if is_punctuation_char(ch) {
            has_punctuation = true;
        } else if ch.is_alphanumeric() || ch == '_' {
            has_word = true;
        } else {
            has_symbol = true;
        }
    }
    if has_word {
        ClusterClass::Word
    } else if has_symbol {
        ClusterClass::Symbol
    } else if has_punctuation {
        ClusterClass::Punctuation
    } else {
        ClusterClass::Whitespace
    }
}

fn clusters(text: &str) -> Vec<Cluster> {
    text.grapheme_indices(true)
        .map(|(start, grapheme)| Cluster {
            start,
            end: start + grapheme.len(),
            class: cluster_class(grapheme),
        })
        .collect()
}

fn previous_word_boundary(text: &str, offset: usize) -> usize {
    let offset = offset.min(text.len());
    if offset == 0 || text.is_empty() {
        return 0;
    }
    let clusters = clusters(text);
    let mut index = clusters.iter().take_while(|c| c.start < offset).count();
    while index > 0
        && matches!(
            clusters[index - 1].class,
            ClusterClass::Whitespace | ClusterClass::Punctuation
        )
    {
        index -= 1;
    }
    if index == 0 {
        return 0;
    }
    let target = clusters[index - 1].class;
    while index > 0 && clusters[index - 1].class == target {
        index -= 1;
    }
    clusters.get(index).map(|c| c.start).unwrap_or(0)
}

fn next_word_boundary(text: &str, offset: usize) -> usize {
    let offset = offset.min(text.len());
    if offset >= text.len() || text.is_empty() {
        return text.len();
    }
    let clusters = clusters(text);
    let mut index = clusters.iter().take_while(|c| c.start < offset).count();
    if index < clusters.len()
        && matches!(
            clusters[index].class,
            ClusterClass::Word | ClusterClass::Symbol
        )
    {
        let target = clusters[index].class;
        while index < clusters.len() && clusters[index].class == target {
            index += 1;
        }
    }
    while index < clusters.len()
        && matches!(
            clusters[index].class,
            ClusterClass::Whitespace | ClusterClass::Punctuation
        )
    {
        index += 1;
    }
    clusters.get(index).map(|c| c.start).unwrap_or(text.len())
}

fn word_range_at(text: &str, offset: usize) -> Range<usize> {
    let clusters = clusters(text);
    if clusters.is_empty() {
        return 0..0;
    }
    let offset = offset.min(text.len());
    let mut index = if offset >= text.len() {
        clusters.len() - 1
    } else {
        clusters
            .iter()
            .position(|c| c.start >= offset)
            .map(|i| {
                if clusters[i].start == offset {
                    i
                } else {
                    i.saturating_sub(1)
                }
            })
            .unwrap_or(clusters.len() - 1)
    };
    let word_class =
        |class: ClusterClass| matches!(class, ClusterClass::Word | ClusterClass::Symbol);
    if offset < text.len()
        && clusters[index].start == offset
        && !word_class(clusters[index].class)
        && index > 0
        && word_class(clusters[index - 1].class)
    {
        index -= 1;
    }
    let class = clusters[index].class;
    let mut start = index;
    while start > 0 && clusters[start - 1].class == class {
        start -= 1;
    }
    let mut end = index + 1;
    while end < clusters.len() && clusters[end].class == class {
        end += 1;
    }
    clusters[start].start..clusters[end - 1].end
}

fn compute_scroll_offset(
    content_width: Pixels,
    caret_x: Pixels,
    viewport_width: Pixels,
    current: Pixels,
    caret_width: Pixels,
) -> Pixels {
    // The caret needs room after the last character too.
    let max_offset = content_width + caret_width - viewport_width;
    if max_offset <= px(0.) || viewport_width <= px(0.) {
        return px(0.);
    }
    let mut offset = current.max(px(0.)).min(max_offset);
    if caret_x < offset {
        offset = caret_x;
    } else if caret_x + caret_width > offset + viewport_width {
        offset = caret_x + caret_width - viewport_width;
    }
    offset.max(px(0.)).min(max_offset)
}

fn utf8_offset_from_utf16(text: &str, offset_utf16: usize) -> usize {
    let mut utf8_offset = 0;
    let mut utf16_count = 0;
    for ch in text.chars() {
        if utf16_count >= offset_utf16 {
            break;
        }
        utf16_count += ch.len_utf16();
        utf8_offset += ch.len_utf8();
    }
    utf8_offset
}

impl EntityInputHandler for TextInput {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        actual_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let range = self.clamp_range(self.range_from_utf16(&range_utf16));
        actual_range.replace(self.range_to_utf16(&range));
        Some(self.content[range].to_string())
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let range = self.clamp_range(self.selected_range.clone());
        Some(UTF16Selection {
            range: self.range_to_utf16(&range),
            reversed: self.selection_reversed,
        })
    }

    fn set_selected_text_range(
        &mut self,
        range_utf16: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = self.range_from_utf16(&range_utf16);
        self.set_selection(range, false, window, cx);
    }

    fn text_length_utf16(
        &mut self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        Some(self.content.encode_utf16().count())
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        self.marked_range
            .as_ref()
            .map(|range| self.range_to_utf16(&self.clamp_range(range.clone())))
    }

    fn unmark_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.marked_range.take().is_none() {
            return;
        }
        self.debug_assert_ranges_valid();
        window.notify_text_input_changed(&self.focus_handle);
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.debug_assert_ranges_valid();
        let range = range_utf16
            .as_ref()
            .map(|range_utf16| self.range_from_utf16(range_utf16))
            .or(self.marked_range.clone())
            .unwrap_or(self.selected_range.clone());
        let range = self.clamp_range(range);

        let next = self.content[0..range.start].to_owned() + new_text + &self.content[range.end..];
        let new_cursor = range.start + new_text.len();
        let new_range = new_cursor..new_cursor;
        let content_changed = next != self.content.as_ref();
        let had_marked = self.marked_range.is_some();
        let selection_changed = self.selected_range != new_range || self.selection_reversed;
        if !content_changed && !had_marked && !selection_changed {
            return;
        }
        if content_changed || had_marked {
            self.cancel_drag_anchor();
        }
        if content_changed {
            if !had_marked {
                self.push_undo();
            }
            self.content = next.into();
        }
        self.selected_range = self.clamp_range(new_range);
        self.selection_reversed = false;
        self.marked_range = None;
        self.debug_assert_ranges_valid();
        if content_changed || had_marked {
            window.notify_text_input_changed(&self.focus_handle);
        }
        if selection_changed {
            window.notify_text_selection_changed(&self.focus_handle);
        }
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.debug_assert_ranges_valid();
        let range = range_utf16
            .as_ref()
            .map(|range_utf16| self.range_from_utf16(range_utf16))
            .or(self.marked_range.clone())
            .unwrap_or(self.selected_range.clone());
        let range = self.clamp_range(range);

        let next = self.content[0..range.start].to_owned() + new_text + &self.content[range.end..];
        let new_marked = if new_text.is_empty() {
            None
        } else {
            Some(range.start..range.start + new_text.len())
        };
        let insertion_start_utf16 = self.offset_to_utf16(range.start);
        let inserted_length_utf16 = new_text.encode_utf16().count();
        let new_selected = new_selected_range_utf16
            .map(|selected| {
                let start_utf16 = insertion_start_utf16 + selected.start.min(inserted_length_utf16);
                let end_utf16 = insertion_start_utf16 + selected.end.min(inserted_length_utf16);
                utf8_offset_from_utf16(&next, start_utf16)..utf8_offset_from_utf16(&next, end_utf16)
            })
            .unwrap_or_else(|| range.start + new_text.len()..range.start + new_text.len());
        let content_changed = next != self.content.as_ref();
        let marked_changed = self.marked_range != new_marked;
        let selection_changed = self.selected_range != new_selected || self.selection_reversed;
        if !content_changed && !marked_changed && !selection_changed {
            return;
        }
        self.cancel_drag_anchor();
        if self.marked_range.is_none() && content_changed {
            self.push_undo();
        }
        if content_changed {
            self.content = next.into();
        }
        self.marked_range = new_marked.map(|range| self.clamp_range(range));
        self.selected_range = self.clamp_range(new_selected);
        self.selection_reversed = false;
        self.debug_assert_ranges_valid();

        if content_changed || marked_changed {
            window.notify_text_input_changed(&self.focus_handle);
        }
        if selection_changed {
            window.notify_text_selection_changed(&self.focus_handle);
        }
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        if self.content.is_empty() || self.last_shaped_content != self.content {
            if self.content.is_empty() {
                return Some(Bounds::from_corners(
                    bounds.origin,
                    point(bounds.left(), bounds.bottom()),
                ));
            }
            return None;
        }
        let range = self.clamp_range(self.range_from_utf16(&range_utf16));
        let line_height = self.last_line_height;
        let (start_line, start_x) = self.offset_x(range.start)?;
        let (end_line, end_x) = self.offset_x(range.end)?;
        let line_end_x = self
            .last_lines
            .get(start_line)
            .map(|line| line.x_for_index(line.text.len()))
            .unwrap_or(start_x);
        let width_end = if end_line == start_line {
            end_x.max(start_x)
        } else {
            line_end_x.max(start_x)
        };
        let scroll = self.scroll_offset;
        let clamp_x = |x: Pixels| x.max(bounds.left()).min(bounds.right());
        let start = clamp_x(bounds.left() + start_x - scroll);
        let end = clamp_x(bounds.left() + width_end - scroll);
        let top = bounds.top() + line_height * start_line as f32;
        Some(Bounds::from_corners(
            point(start, top),
            point(end.max(start), top + line_height),
        ))
    }

    fn selection_bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Vec<Bounds<Pixels>> {
        if self.content.is_empty() || self.last_shaped_content != self.content {
            return self
                .bounds_for_range(range_utf16, bounds, _window, _cx)
                .into_iter()
                .collect();
        }
        let range = self.clamp_range(self.range_from_utf16(&range_utf16));
        let line_height = self.last_line_height;
        let scroll = self.scroll_offset;
        let mut rects = Vec::new();
        for (line_index, line) in self.last_lines.iter().enumerate() {
            let start = self.last_line_starts.get(line_index).copied().unwrap_or(0);
            let end = start + line.text.len();
            let low = range.start.max(start);
            let high = range.end.min(end);
            if low >= high {
                continue;
            }
            let low = clamp_to_char_boundary(&line.text, low - start);
            let high = clamp_to_char_boundary(&line.text, high - start);
            if low >= high {
                continue;
            }
            let x1 = (bounds.left() + line.x_for_index(low) - scroll).max(bounds.left());
            let x2 = (bounds.left() + line.x_for_index(high) - scroll).min(bounds.right());
            if x2 <= x1 || x1 >= bounds.right() || x2 <= bounds.left() {
                continue;
            }
            let top = bounds.top() + line_height * line_index as f32;
            rects.push(Bounds::from_corners(
                point(x1, top),
                point(x2, top + line_height),
            ));
        }
        rects
    }

    fn character_index_for_point(
        &mut self,
        point: gpui::Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        let bounds = self.last_bounds?;
        let local = bounds.localize(&point)?;
        if self.content.is_empty() || self.last_shaped_content != self.content {
            return Some(0);
        }
        if !self.multiline {
            let line = self.last_lines.first()?;
            let utf8_index = line.closest_index_for_x(local.x + self.scroll_offset);
            return Some(self.offset_to_utf16(utf8_index));
        }
        let line_height = self.last_line_height.max(px(1.));
        let line_index = ((local.y.max(px(0.)) / line_height) as usize)
            .min(self.last_lines.len().saturating_sub(1));
        let line = self.last_lines.get(line_index)?;
        let start = self.last_line_starts.get(line_index).copied().unwrap_or(0);
        let relative = line.closest_index_for_x(local.x.max(px(0.)));
        Some(self.offset_to_utf16((start + relative).min(self.content.len())))
    }
}

struct TextElement {
    input: Entity<TextInput>,
}

struct PrepaintState {
    lines: Vec<ShapedLine>,
    line_starts: Vec<usize>,
    selections: Vec<PaintQuad>,
    cursor: Option<PaintQuad>,
    line_height: Pixels,
    content: SharedString,
    placeholder: SharedString,
    marked_range: Option<Range<usize>>,
    font: Font,
    font_size: Pixels,
    text_color: Hsla,
    scroll_offset: Pixels,
    bounds: Bounds<Pixels>,
}

impl Element for TextElement {
    type RequestLayoutState = ();
    type PrepaintState = PrepaintState;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let multiline = self.input.read(cx).multiline;
        let line_height = self.input.read(cx).line_height;
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        if multiline {
            style.size.height = relative(1.).into();
        } else {
            style.size.height = line_height.into();
        }
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let input = self.input.read(cx);
        let content = input.content.clone();
        let placeholder = input.placeholder.clone();
        let selected_range = input.selected_range.clone();
        let selection_reversed = input.selection_reversed;
        let cursor = input.cursor_offset();
        let multiline = input.multiline;
        let line_height = input.line_height;
        let font_size_raw = input.font_size;
        let font_size = px(font_size_raw);
        let marked_range = input.marked_range.clone();
        let caret_color = input.caret_color;
        let selection_color = input.selection_color;
        let placeholder_color = input.placeholder_color;
        let current_scroll = input.scroll_offset;
        let style = window.text_style();
        let font = style.font();
        let text_color = if content.is_empty() {
            placeholder_color
        } else {
            style.color
        };

        let cache_valid = !input.last_lines.is_empty()
            && input.last_shaped_content == content
            && input.last_shaped_marked_range == marked_range
            && input.last_shaped_font_size == font_size
            && input.last_shaped_font.as_ref() == Some(&font)
            && input.last_shaped_color == Some(text_color)
            && (!content.is_empty() || input.last_shaped_placeholder == placeholder);
        let (mut lines, mut line_starts) = if cache_valid {
            (input.last_lines.clone(), input.last_line_starts.clone())
        } else {
            (Vec::new(), Vec::new())
        };

        if !cache_valid {
            let base_run = TextRun {
                len: 0,
                font: font.clone(),
                color: text_color,
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            let mut shape_line =
                |window: &mut Window, line_start: usize, line_text: SharedString| {
                    let line_end = line_start + line_text.len();
                    line_starts.push(line_start);
                    let mut runs = Vec::new();
                    if line_end > line_start {
                        let mut run_cursor = line_start;
                        if let Some(marked) = marked_range.as_ref() {
                            let marked_start = marked.start.max(line_start).min(line_end);
                            let marked_end = marked.end.max(line_start).min(line_end);
                            if marked_start < marked_end {
                                if marked_start > run_cursor {
                                    runs.push(TextRun {
                                        len: marked_start - run_cursor,
                                        ..base_run.clone()
                                    });
                                }
                                runs.push(TextRun {
                                    len: marked_end - marked_start,
                                    underline: Some(UnderlineStyle {
                                        color: Some(base_run.color),
                                        thickness: px(1.0),
                                        wavy: false,
                                    }),
                                    ..base_run.clone()
                                });
                                run_cursor = marked_end;
                            }
                        }
                        if run_cursor < line_end {
                            runs.push(TextRun {
                                len: line_end - run_cursor,
                                ..base_run.clone()
                            });
                        }
                    }
                    let line = window
                        .text_system()
                        .shape_line(line_text, font_size, &runs, None);
                    lines.push(line);
                };

            if content.is_empty() {
                shape_line(window, 0, placeholder.clone());
            } else if multiline {
                let mut start = 0usize;
                for line in content.split('\n') {
                    let shared = if line.len() == content.len() {
                        content.clone()
                    } else {
                        SharedString::from(line.to_owned())
                    };
                    shape_line(window, start, shared);
                    start += line.len() + 1;
                }
            } else {
                shape_line(window, 0, content.clone());
            }
        }

        let offset_x = |offset: usize| -> Pixels {
            let line_index = match line_starts.binary_search(&offset) {
                Ok(index) => index,
                Err(index) => index.saturating_sub(1),
            };
            let line_index = line_index.min(lines.len().saturating_sub(1));
            let line = &lines[line_index];
            let start = line_starts.get(line_index).copied().unwrap_or(0);
            let mut relative = offset.saturating_sub(start).min(line.text.len());
            while relative > 0 && !line.text.is_char_boundary(relative) {
                relative -= 1;
            }
            line.x_for_index(relative)
        };

        let cursor_x = if content.is_empty() {
            px(0.)
        } else {
            offset_x(cursor)
        };
        let scroll_offset = if multiline || content.is_empty() {
            px(0.)
        } else {
            let line_width = lines.first().map(|line| line.width()).unwrap_or(px(0.));
            compute_scroll_offset(
                line_width,
                cursor_x,
                bounds.size.width,
                current_scroll,
                px(2.),
            )
        };

        let mut selections = Vec::new();
        if !selected_range.is_empty() {
            let low = selected_range.start.min(selected_range.end);
            let high = selected_range.start.max(selected_range.end);
            for (line_index, line) in lines.iter().enumerate() {
                let start = line_starts.get(line_index).copied().unwrap_or(0);
                let end = start + line.text.len();
                let seg_low = low.max(start);
                let seg_high = high.min(end);
                if seg_high < seg_low {
                    continue;
                }
                if seg_high == seg_low && !(low <= start && high >= end && start < end) {
                    continue;
                }
                let x1 = line.x_for_index(seg_low - start);
                let x2 = line.x_for_index(seg_high - start);
                let top = bounds.top() + line_height * line_index as f32;
                selections.push(fill(
                    Bounds::from_corners(
                        point(bounds.left() + x1 - scroll_offset, top),
                        point(
                            bounds.left() + x2.max(x1 + px(1.)) - scroll_offset,
                            top + line_height,
                        ),
                    ),
                    selection_color,
                ));
            }
        }

        let cursor_line = if content.is_empty() {
            0
        } else {
            match line_starts.binary_search(&cursor) {
                Ok(index) => index,
                Err(index) => index.saturating_sub(1),
            }
            .min(lines.len().saturating_sub(1))
        };
        let cursor = if selected_range.is_empty() {
            let top = bounds.top() + line_height * cursor_line as f32;
            Some(fill(
                Bounds::new(
                    point(bounds.left() + cursor_x - scroll_offset, top),
                    size(px(2.), line_height),
                ),
                caret_color,
            ))
        } else {
            let _ = selection_reversed;
            None
        };

        PrepaintState {
            lines,
            line_starts,
            selections,
            cursor,
            line_height,
            content,
            placeholder,
            marked_range,
            font,
            font_size,
            text_color,
            scroll_offset,
            bounds,
        }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let focus_handle = self.input.read(cx).focus_handle.clone();
        window.handle_input(
            &focus_handle,
            ElementInputHandler::new(bounds, self.input.clone()),
            cx,
        );
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            for selection in prepaint.selections.drain(..) {
                window.paint_quad(selection);
            }
            let mut origin = point(bounds.left() - prepaint.scroll_offset, bounds.top());
            for line in &prepaint.lines {
                line.paint(
                    origin,
                    prepaint.line_height,
                    TextAlign::Left,
                    None,
                    window,
                    cx,
                )
                .unwrap();
                origin.y += prepaint.line_height;
            }
            if focus_handle.is_focused(window)
                && let Some(cursor) = prepaint.cursor.take()
            {
                window.paint_quad(cursor);
            }
        });
        let lines = std::mem::take(&mut prepaint.lines);
        let line_starts = std::mem::take(&mut prepaint.line_starts);
        let line_height = prepaint.line_height;
        let content = prepaint.content.clone();
        let placeholder = prepaint.placeholder.clone();
        let marked_range = prepaint.marked_range.clone();
        let font = prepaint.font.clone();
        let font_size = prepaint.font_size;
        let text_color = prepaint.text_color;
        let scroll_offset = prepaint.scroll_offset;
        let bounds = prepaint.bounds;
        self.input.update(cx, |input, _cx| {
            input.last_lines = lines;
            input.last_line_starts = line_starts;
            input.last_shaped_content = content;
            input.last_shaped_placeholder = placeholder;
            input.last_shaped_marked_range = marked_range;
            input.last_shaped_font = Some(font);
            input.last_shaped_font_size = font_size;
            input.last_shaped_color = Some(text_color);
            input.last_bounds = Some(bounds);
            input.last_line_height = line_height;
            input.scroll_offset = scroll_offset;
        });
    }
}

impl Render for TextInput {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let multiline = self.multiline;
        let line_height = self.line_height;
        let font_size = self.font_size;
        let aria_label = self.aria_label.clone();
        // GPUI's `.aria_active_descendant()` only applies to a descendant of
        // the focused node; the result rows are siblings of this input. Expose
        // the selected item the AccessKit way instead: attach it as a synthetic
        // child of the focused input node and point `active_descendant` at it.
        let active_descendant = if window.is_a11y_active() {
            self.active_descendant.clone()
        } else {
            None
        };
        let root = div()
            .flex()
            .id(if multiline {
                "text-input-multiline"
            } else {
                "query"
            })
            .role(Role::TextInput)
            .aria_label(aria_label)
            .aria_value(self.content.clone())
            .size_full()
            .min_w(px(0.))
            .overflow_hidden()
            .key_context(if multiline {
                "MultilineTextInput"
            } else {
                "TextInput"
            })
            .track_focus(&self.focus_handle(cx))
            .cursor(CursorStyle::IBeam)
            .on_action(cx.listener(Self::backspace))
            .on_action(cx.listener(Self::delete))
            .on_action(cx.listener(Self::word_backspace))
            .on_action(cx.listener(Self::word_delete))
            .on_action(cx.listener(Self::left))
            .on_action(cx.listener(Self::right))
            .on_action(cx.listener(Self::word_left))
            .on_action(cx.listener(Self::word_right))
            .on_action(cx.listener(Self::select_left))
            .on_action(cx.listener(Self::select_right))
            .on_action(cx.listener(Self::select_word_left))
            .on_action(cx.listener(Self::select_word_right))
            .on_action(cx.listener(Self::select_all))
            .on_action(cx.listener(Self::home))
            .on_action(cx.listener(Self::end))
            .on_action(cx.listener(Self::select_home))
            .on_action(cx.listener(Self::select_end))
            .on_action(cx.listener(Self::show_character_palette))
            .on_action(cx.listener(Self::paste))
            .on_action(cx.listener(Self::cut))
            .on_action(cx.listener(Self::copy))
            .on_action(cx.listener(Self::newline))
            .on_action(cx.listener(Self::move_up))
            .on_action(cx.listener(Self::move_down))
            .on_action(cx.listener(Self::undo))
            .on_action(cx.listener(Self::redo))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .line_height(line_height)
            .text_size(px(font_size))
            .child(TextElement { input: cx.entity() });
        if let Some(active) = active_descendant {
            root.a11y_synthetic_children(move |builder| {
                let node_id = builder.synthetic_node_id(&active.key);
                let mut node = gpui::accesskit::Node::new(active.role);
                node.set_label(active.label.to_string());
                if let Some(description) = active.description.as_deref() {
                    node.set_description(description.to_string());
                }
                if let Some(keyshortcuts) = active.keyshortcuts.as_deref() {
                    node.set_keyboard_shortcut(keyshortcuts.to_string());
                }
                node.set_selected(true);
                node.set_position_in_set(active.position);
                node.set_size_of_set(active.size);
                if builder.push_child(node_id, node) {
                    builder.parent_node().set_active_descendant(node_id);
                }
            })
        } else {
            root
        }
    }
}

impl Focusable for TextInput {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

pub fn bind_keys(cx: &mut App) {
    let mut bindings = Vec::new();
    for context in ["TextInput", "MultilineTextInput"] {
        bindings.extend([
            KeyBinding::new("backspace", Backspace, Some(context)),
            KeyBinding::new("delete", Delete, Some(context)),
            KeyBinding::new("ctrl-backspace", WordBackspace, Some(context)),
            KeyBinding::new("ctrl-delete", WordDelete, Some(context)),
            KeyBinding::new("left", Left, Some(context)),
            KeyBinding::new("right", Right, Some(context)),
            KeyBinding::new("ctrl-left", WordLeft, Some(context)),
            KeyBinding::new("ctrl-right", WordRight, Some(context)),
            KeyBinding::new("shift-left", SelectLeft, Some(context)),
            KeyBinding::new("shift-right", SelectRight, Some(context)),
            KeyBinding::new("ctrl-shift-left", SelectWordLeft, Some(context)),
            KeyBinding::new("ctrl-shift-right", SelectWordRight, Some(context)),
            KeyBinding::new("ctrl-a", SelectAll, Some(context)),
            KeyBinding::new("ctrl-v", Paste, Some(context)),
            KeyBinding::new("ctrl-c", Copy, Some(context)),
            KeyBinding::new("ctrl-x", Cut, Some(context)),
            KeyBinding::new("ctrl-z", Undo, Some(context)),
            KeyBinding::new("ctrl-y", Redo, Some(context)),
            KeyBinding::new("ctrl-shift-z", Redo, Some(context)),
            KeyBinding::new("home", Home, Some(context)),
            KeyBinding::new("end", End, Some(context)),
            KeyBinding::new("shift-home", SelectHome, Some(context)),
            KeyBinding::new("shift-end", SelectEnd, Some(context)),
            KeyBinding::new("win-.", ShowCharacterPalette, Some(context)),
        ]);
    }
    bindings.extend([
        KeyBinding::new("enter", Newline, Some("MultilineTextInput")),
        KeyBinding::new("shift-enter", Newline, Some("MultilineTextInput")),
        KeyBinding::new("up", MoveUp, Some("MultilineTextInput")),
        KeyBinding::new("down", MoveDown, Some("MultilineTextInput")),
    ]);
    cx.bind_keys(bindings);
}

#[cfg(test)]
#[path = "input/tests.rs"]
mod tests;

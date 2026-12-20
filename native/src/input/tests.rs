use std::cell::Cell;
use std::rc::Rc;

use gpui::{
    Bounds, ClipboardItem, Entity, Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, Pixels,
    Point, TestAppContext, VisualTestContext, Window, div, point,
};

use super::*;

struct TestView {
    input: Entity<TextInput>,
    width: f32,
    height: f32,
}

impl Render for TestView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(
            div()
                .w(px(self.width))
                .h(px(self.height))
                .child(self.input.clone()),
        )
    }
}

fn open_input<'a>(
    cx: &'a mut TestAppContext,
    width: f32,
    multiline: bool,
    initial: &str,
) -> (Entity<TestView>, &'a mut VisualTestContext) {
    open_input_with_counter(cx, width, multiline, initial, None)
}

fn open_input_with_counter<'a>(
    cx: &'a mut TestAppContext,
    width: f32,
    multiline: bool,
    initial: &str,
    notifications: Option<Rc<Cell<usize>>>,
) -> (Entity<TestView>, &'a mut VisualTestContext) {
    cx.update(bind_keys);
    let initial = initial.to_owned();
    cx.add_window_view(move |window, cx| {
        let input = cx.new(|cx| {
            let mut input = TextInput::new(cx);
            input.configure(
                multiline,
                "Search commands…",
                15.,
                px(20.),
                "Search commands",
            );
            input.set_initial_value(&initial);
            input
        });
        let focus = input.focus_handle(cx);
        window.focus(&focus, cx);
        if let Some(notifications) = notifications {
            cx.observe(&input, move |_, _, _| {
                notifications.set(notifications.get() + 1);
            })
            .detach();
        }
        TestView {
            input,
            width,
            height: if multiline { 80. } else { 20. },
        }
    })
}

fn input_entity(cx: &mut VisualTestContext, view: &Entity<TestView>) -> Entity<TextInput> {
    cx.read(|app| view.read(app).input.clone())
}

fn draw(cx: &mut VisualTestContext) {
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    cx.run_until_parked();
}

fn text(cx: &mut VisualTestContext, input: &Entity<TextInput>) -> String {
    cx.read(|app| input.read(app).query().to_owned())
}

fn selected(cx: &mut VisualTestContext, input: &Entity<TextInput>) -> Range<usize> {
    cx.read(|app| input.read(app).selected_range.clone())
}

fn selection_state(cx: &mut VisualTestContext, input: &Entity<TextInput>) -> (Range<usize>, bool) {
    cx.read(|app| {
        let input = input.read(app);
        (input.selected_range.clone(), input.selection_reversed)
    })
}

fn cursor(cx: &mut VisualTestContext, input: &Entity<TextInput>) -> usize {
    cx.read(|app| input.read(app).cursor_offset())
}

fn scroll_offset(cx: &mut VisualTestContext, input: &Entity<TextInput>) -> Pixels {
    cx.read(|app| input.read(app).scroll_offset)
}

fn input_bounds(cx: &mut VisualTestContext, input: &Entity<TextInput>) -> Bounds<Pixels> {
    cx.read(|app| {
        input
            .read(app)
            .last_bounds
            .expect("input must have been painted")
    })
}

fn point_for_offset(
    cx: &mut VisualTestContext,
    input: &Entity<TextInput>,
    offset: usize,
) -> Point<Pixels> {
    let bounds = input_bounds(cx, input);
    cx.read(|app| {
        let input = input.read(app);
        let line_index = input.line_index_for_offset(offset);
        let line = &input.last_lines[line_index];
        let line_start = input.last_line_starts[line_index];
        let mut relative = offset.saturating_sub(line_start).min(line.text.len());
        while relative > 0 && !line.text.is_char_boundary(relative) {
            relative -= 1;
        }
        let x = bounds.left() + line.x_for_index(relative) - input.scroll_offset;
        let y = bounds.top() + input.last_line_height * (line_index as f32 + 0.5);
        point(x, y)
    })
}

fn caret_screen_x(cx: &mut VisualTestContext, input: &Entity<TextInput>) -> Pixels {
    let bounds = input_bounds(cx, input);
    cx.read(|app| {
        let input = input.read(app);
        let cursor = input.cursor_offset();
        let line_index = input.line_index_for_offset(cursor);
        let line = &input.last_lines[line_index];
        let line_start = input.last_line_starts[line_index];
        let mut relative = cursor.saturating_sub(line_start).min(line.text.len());
        while relative > 0 && !line.text.is_char_boundary(relative) {
            relative -= 1;
        }
        bounds.left() + line.x_for_index(relative) - input.scroll_offset
    })
}

fn assert_caret_visible(cx: &mut VisualTestContext, input: &Entity<TextInput>) {
    let bounds = input_bounds(cx, input);
    let x = caret_screen_x(cx, input);
    assert!(
        x >= bounds.left() - px(0.01) && x + px(2.) <= bounds.right() + px(0.01),
        "caret at {x:?} is outside input bounds {bounds:?}"
    );
}

fn mouse_down(
    cx: &mut VisualTestContext,
    position: Point<Pixels>,
    click_count: usize,
    modifiers: Modifiers,
) {
    cx.simulate_event(MouseDownEvent {
        position,
        button: MouseButton::Left,
        modifiers,
        click_count,
        first_mouse: false,
    });
    draw(cx);
}

fn mouse_up(cx: &mut VisualTestContext, position: Point<Pixels>, modifiers: Modifiers) {
    cx.simulate_event(MouseUpEvent {
        position,
        button: MouseButton::Left,
        modifiers,
        click_count: 1,
    });
    draw(cx);
}

fn click_at(
    cx: &mut VisualTestContext,
    position: Point<Pixels>,
    click_count: usize,
    modifiers: Modifiers,
) {
    mouse_down(cx, position, click_count, modifiers);
    mouse_up(cx, position, modifiers);
}

fn click_offset(
    cx: &mut VisualTestContext,
    input: &Entity<TextInput>,
    offset: usize,
    click_count: usize,
    modifiers: Modifiers,
) {
    let position = point_for_offset(cx, input, offset);
    click_at(cx, position, click_count, modifiers);
}

fn shift() -> Modifiers {
    Modifiers {
        shift: true,
        ..Modifiers::default()
    }
}

fn assert_no_control_characters(value: &str) {
    assert!(
        !value.chars().any(char::is_control),
        "unexpected control character in {value:?}"
    );
}

#[test]
fn word_boundaries_follow_windows_word_rules() {
    let text = "hello world";
    assert_eq!(previous_word_boundary(text, 11), 6);
    assert_eq!(previous_word_boundary(text, 6), 0);
    assert_eq!(next_word_boundary(text, 0), 6);
    assert_eq!(next_word_boundary(text, 6), 11);

    let text = "foo-bar";
    assert_eq!(previous_word_boundary(text, 7), 4);
    assert_eq!(previous_word_boundary(text, 4), 0);
    assert_eq!(next_word_boundary(text, 0), 4);
    assert_eq!(next_word_boundary(text, 4), 7);

    let text = "foo.bar/baz_qux";
    assert_eq!(previous_word_boundary(text, 15), 8);
    assert_eq!(previous_word_boundary(text, 8), 4);
    assert_eq!(previous_word_boundary(text, 4), 0);
    assert_eq!(next_word_boundary(text, 0), 4);
    assert_eq!(next_word_boundary(text, 4), 8);
    assert_eq!(next_word_boundary(text, 8), 15);

    let text = "foo   bar   ";
    assert_eq!(previous_word_boundary(text, 12), 6);
    assert_eq!(previous_word_boundary(text, 6), 0);
    assert_eq!(next_word_boundary(text, 0), 6);
    assert_eq!(next_word_boundary(text, 6), 12);
    assert_eq!(&text[6..12], "bar   ");
    assert_eq!(&text[0..6], "foo   ");

    let path = "C:\\Users\\x\\file-name.txt";
    assert_eq!(path.len(), 24);
    assert_eq!(previous_word_boundary(path, 24), 21);
    assert_eq!(previous_word_boundary(path, 21), 16);
    assert_eq!(previous_word_boundary(path, 16), 11);
    assert_eq!(previous_word_boundary(path, 11), 9);
    assert_eq!(previous_word_boundary(path, 9), 3);
    assert_eq!(previous_word_boundary(path, 3), 0);
    assert_eq!(next_word_boundary(path, 0), 3);
    assert_eq!(next_word_boundary(path, 3), 9);
    assert_eq!(next_word_boundary(path, 9), 11);
    assert_eq!(next_word_boundary(path, 11), 16);
    assert_eq!(next_word_boundary(path, 16), 21);
    assert_eq!(next_word_boundary(path, 21), 24);

    let cjk = "你好 世界";
    assert_eq!(cjk.len(), 13);
    assert_eq!(previous_word_boundary(cjk, 13), 7);
    assert_eq!(previous_word_boundary(cjk, 7), 0);
    assert_eq!(next_word_boundary(cjk, 0), 7);
    assert_eq!(next_word_boundary(cjk, 7), 13);

    let cjk_run = "你好世界";
    assert_eq!(previous_word_boundary(cjk_run, cjk_run.len()), 0);
    assert_eq!(next_word_boundary(cjk_run, 0), cjk_run.len());

    let mixed = "abc123_中文456";
    assert_eq!(previous_word_boundary(mixed, mixed.len()), 0);
    assert_eq!(next_word_boundary(mixed, 0), mixed.len());

    let only_separators = "   ---   ";
    assert_eq!(
        previous_word_boundary(only_separators, only_separators.len()),
        0
    );
    assert_eq!(
        next_word_boundary(only_separators, 0),
        only_separators.len()
    );
}

#[test]
fn word_boundaries_preserve_emoji_zwj_and_combining_marks() {
    let family = "👨‍👩‍👧‍👦";
    let text = format!("hi {family}");
    let family_start = 3;
    assert_eq!(previous_word_boundary(&text, text.len()), family_start);
    assert_eq!(previous_word_boundary(&text, family_start), 0);
    assert_eq!(next_word_boundary(&text, 0), family_start);
    assert_eq!(next_word_boundary(&text, family_start), text.len());
    assert_eq!(word_range_at(&text, text.len()), family_start..text.len());
    assert_eq!(&text[family_start..], family);

    let combined = "cafe\u{301} au lait";
    let cafe_end = "cafe\u{301}".len();
    assert_eq!(cafe_end, 6);
    assert_eq!(previous_word_boundary(combined, cafe_end), 0);
    assert_eq!(next_word_boundary(combined, 0), cafe_end + 1);
    assert_eq!(previous_word_boundary(combined, combined.len()), 10);
    assert_eq!(word_range_at(combined, 3), 0..cafe_end);
    assert_eq!(
        word_range_at(combined, 3),
        0..combined.find(' ').expect("space")
    );
    assert!(combined.is_char_boundary(cafe_end));

    let text = "alpha beta gamma";
    assert_eq!(word_range_at(text, 0), 0..5);
    assert_eq!(word_range_at(text, 7), 6..10);
    assert_eq!(word_range_at(text, 11), 11..16);
    assert_eq!(word_range_at(text, text.len()), 11..16);

    let punctuation = "foo---bar";
    assert_eq!(word_range_at(punctuation, 4), 3..6);
    assert_eq!(word_range_at(punctuation, 7), 6..9);

    let cjk = "你好世界";
    assert_eq!(word_range_at(cjk, 3), 0..cjk.len());
}

#[test]
fn scroll_offset_math_is_exact_for_fitting_text() {
    let viewport = px(100.);
    let caret_width = px(2.);
    assert_eq!(
        compute_scroll_offset(px(80.), px(80.), viewport, px(30.), caret_width),
        px(0.)
    );
    assert_eq!(
        compute_scroll_offset(px(97.9), px(10.), viewport, px(5.), caret_width),
        px(0.)
    );
    assert_eq!(
        compute_scroll_offset(px(98.), px(98.), viewport, px(10.), caret_width),
        px(0.)
    );
    // Text that just fits still scrolls enough to show the caret at its end.
    assert_eq!(
        compute_scroll_offset(px(100.), px(100.), viewport, px(0.), caret_width),
        px(2.)
    );
    let end = compute_scroll_offset(px(300.), px(300.), viewport, px(0.), caret_width);
    assert_eq!(end, px(202.));
    assert_eq!(
        compute_scroll_offset(px(300.), px(0.), viewport, end, caret_width),
        px(0.)
    );
    assert_eq!(
        compute_scroll_offset(px(300.), px(150.), viewport, px(150.), caret_width),
        px(150.)
    );
    assert_eq!(
        compute_scroll_offset(px(300.), px(10.), viewport, px(150.), caret_width),
        px(10.)
    );
    assert_eq!(
        compute_scroll_offset(px(300.), px(300.), viewport, px(999.), caret_width),
        px(202.)
    );
}

#[test]
fn clipboard_text_retry_is_bounded_and_retries_busy_clipboard() {
    let calls = Cell::new(0);
    let result = read_unicode_text_with_retry(|| {
        calls.set(calls.get() + 1);
        if calls.get() < 3 {
            Err(arboard::Error::ClipboardOccupied)
        } else {
            Ok("ok".to_owned())
        }
    });
    assert_eq!(result.as_deref(), Some("ok"));
    assert_eq!(calls.get(), 3);

    let calls = Cell::new(0);
    let result = read_unicode_text_with_retry(|| {
        calls.set(calls.get() + 1);
        Err::<String, _>(arboard::Error::ClipboardOccupied)
    });
    assert_eq!(result, None);
    assert_eq!(calls.get(), CLIPBOARD_TEXT_ATTEMPTS);

    let calls = Cell::new(0);
    let result = read_unicode_text_with_retry(|| {
        calls.set(calls.get() + 1);
        Err::<String, _>(arboard::Error::ContentNotAvailable)
    });
    assert_eq!(result, None);
    assert_eq!(calls.get(), 1);
}

#[gpui::test]
fn key_bindings_edit_words_selection_and_undo(cx: &mut TestAppContext) {
    let (view, cx) = open_input(cx, 260., false, "");
    let input = input_entity(cx, &view);
    draw(cx);

    cx.simulate_input("hello world");
    draw(cx);
    assert_eq!(text(cx, &input), "hello world");
    assert_eq!(cursor(cx, &input), 11);

    cx.simulate_keystrokes("ctrl-left");
    assert_eq!(cursor(cx, &input), 6);
    cx.simulate_keystrokes("ctrl-left");
    assert_eq!(cursor(cx, &input), 0);
    cx.simulate_keystrokes("ctrl-right");
    assert_eq!(cursor(cx, &input), 6);
    cx.simulate_keystrokes("ctrl-right");
    assert_eq!(cursor(cx, &input), 11);

    cx.simulate_keystrokes("ctrl-shift-left");
    assert_eq!(selection_state(cx, &input), (6..11, true));
    cx.simulate_keystrokes("ctrl-shift-left");
    assert_eq!(selection_state(cx, &input), (0..11, true));
    cx.simulate_keystrokes("home ctrl-shift-right");
    assert_eq!(selection_state(cx, &input), (0..6, false));

    cx.simulate_keystrokes("end shift-home");
    assert_eq!(selection_state(cx, &input), (0..11, true));
    cx.simulate_keystrokes("home shift-end");
    assert_eq!(selection_state(cx, &input), (0..11, false));
    cx.simulate_keystrokes("home shift-home");
    assert_eq!(selection_state(cx, &input), (0..0, false));

    cx.simulate_keystrokes("end ctrl-backspace");
    assert_eq!(text(cx, &input), "hello ");
    assert_eq!(cursor(cx, &input), 6);
    cx.simulate_keystrokes("ctrl-z");
    assert_eq!(text(cx, &input), "hello world");
    cx.simulate_keystrokes("ctrl-y");
    assert_eq!(text(cx, &input), "hello ");

    cx.simulate_keystrokes("ctrl-z home ctrl-delete");
    assert_eq!(text(cx, &input), "world");
    cx.simulate_keystrokes("ctrl-z");
    assert_eq!(text(cx, &input), "hello world");

    cx.simulate_keystrokes("ctrl-a");
    assert_eq!(selected(cx, &input), 0..11);
    cx.simulate_input("alpha beta gamma");
    assert_eq!(text(cx, &input), "alpha beta gamma");
    assert_eq!(cursor(cx, &input), 16);

    cx.simulate_keystrokes("home ctrl-shift-right ctrl-shift-right");
    assert_eq!(selected(cx, &input), 0..11);
    cx.simulate_keystrokes("ctrl-backspace");
    assert_eq!(text(cx, &input), "gamma");
    assert_eq!(cursor(cx, &input), 0);
    cx.simulate_keystrokes("ctrl-z");
    assert_eq!(text(cx, &input), "alpha beta gamma");

    cx.simulate_keystrokes("home ctrl-shift-right ctrl-delete");
    assert_eq!(text(cx, &input), "beta gamma");
    cx.simulate_keystrokes("ctrl-z");
    assert_eq!(text(cx, &input), "alpha beta gamma");
}

#[gpui::test]
fn word_backspace_at_edges_and_empty_never_inserts_control_characters(cx: &mut TestAppContext) {
    let (view, cx) = open_input(cx, 260., false, "");
    let input = input_entity(cx, &view);
    draw(cx);

    cx.simulate_keystrokes("ctrl-backspace ctrl-delete");
    draw(cx);
    assert_eq!(text(cx, &input), "");
    assert_no_control_characters(&text(cx, &input));

    cx.simulate_input("abc");
    cx.simulate_keystrokes("home ctrl-backspace");
    draw(cx);
    assert_eq!(text(cx, &input), "abc");
    assert_no_control_characters(&text(cx, &input));

    cx.simulate_keystrokes("end ctrl-delete");
    draw(cx);
    assert_eq!(text(cx, &input), "abc");
    assert_no_control_characters(&text(cx, &input));

    cx.simulate_keystrokes("end ctrl-backspace");
    draw(cx);
    assert_eq!(text(cx, &input), "");
    assert_no_control_characters(&text(cx, &input));

    cx.simulate_input("abc");
    cx.simulate_keystrokes("home ctrl-delete");
    draw(cx);
    assert_eq!(text(cx, &input), "");
    assert_no_control_characters(&text(cx, &input));
}

#[gpui::test]
fn mouse_click_count_double_triple_shift_and_double_click_drag(cx: &mut TestAppContext) {
    let (view, cx) = open_input(cx, 300., false, "alpha beta gamma");
    let input = input_entity(cx, &view);
    draw(cx);

    click_offset(cx, &input, 2, 1, Modifiers::default());
    assert_eq!(selection_state(cx, &input), (2..2, false));

    click_offset(cx, &input, 8, 1, shift());
    assert_eq!(selection_state(cx, &input), (2..8, false));

    click_offset(cx, &input, 1, 1, shift());
    assert_eq!(selection_state(cx, &input), (1..2, true));

    click_offset(cx, &input, 6, 2, Modifiers::default());
    assert_eq!(selection_state(cx, &input), (6..10, false));

    click_offset(cx, &input, 7, 3, Modifiers::default());
    assert_eq!(selection_state(cx, &input), (0..16, false));

    let start = point_for_offset(cx, &input, 6);
    mouse_down(cx, start, 2, Modifiers::default());
    assert_eq!(selection_state(cx, &input), (6..10, false));

    let left = point_for_offset(cx, &input, 1);
    cx.simulate_mouse_move(left, Some(MouseButton::Left), Modifiers::default());
    draw(cx);
    assert_eq!(selection_state(cx, &input), (1..10, true));

    let inside = point_for_offset(cx, &input, 8);
    cx.simulate_mouse_move(inside, Some(MouseButton::Left), Modifiers::default());
    draw(cx);
    assert_eq!(selected(cx, &input), 6..10);

    let right = point_for_offset(cx, &input, 14);
    cx.simulate_mouse_move(right, Some(MouseButton::Left), Modifiers::default());
    draw(cx);
    assert_eq!(selection_state(cx, &input), (6..14, false));
    mouse_up(cx, right, Modifiers::default());
    assert!(!cx.read(|app| input.read(app).is_selecting));
}

#[gpui::test]
fn multiline_input_keeps_triple_click_lines_and_vertical_movement(cx: &mut TestAppContext) {
    let initial = "first line\nsecond line";
    let (view, cx) = open_input(cx, 300., true, initial);
    let input = input_entity(cx, &view);
    draw(cx);

    let point = point_for_offset(cx, &input, 13);
    click_at(cx, point, 3, Modifiers::default());
    assert_eq!(selection_state(cx, &input), (11..22, false));

    cx.simulate_keystrokes("home up");
    assert_eq!(cursor(cx, &input), 0);
    cx.simulate_keystrokes("down");
    assert_eq!(cursor(cx, &input), 11);

    cx.simulate_keystrokes("end shift-enter");
    assert_eq!(text(cx, &input), "first line\nsecond line\n");
    cx.simulate_input("third");
    assert_eq!(text(cx, &input), "first line\nsecond line\nthird");
}

#[gpui::test]
fn horizontal_scrolling_keeps_caret_visible_and_maps_clicks(cx: &mut TestAppContext) {
    let long = "the quick brown fox jumps over the lazy dog and keeps running far beyond the edge of the field";
    let (view, cx) = open_input(cx, 120., false, long);
    let input = input_entity(cx, &view);
    draw(cx);

    let bounds = input_bounds(cx, &input);
    assert!(
        bounds.size.width > px(90.) && bounds.size.width < px(150.),
        "{bounds:?}"
    );
    assert!(scroll_offset(cx, &input) > px(0.));
    assert_caret_visible(cx, &input);

    cx.simulate_keystrokes("home");
    draw(cx);
    assert_eq!(scroll_offset(cx, &input), px(0.));
    assert_eq!(caret_screen_x(cx, &input), bounds.left());

    cx.simulate_keystrokes("end");
    draw(cx);
    assert!(scroll_offset(cx, &input) > px(0.));
    assert_caret_visible(cx, &input);
    let end_scroll = scroll_offset(cx, &input);

    cx.simulate_input(" MORE");
    draw(cx);
    assert!(text(cx, &input).ends_with("field MORE"));
    assert!(scroll_offset(cx, &input) > end_scroll);
    assert_caret_visible(cx, &input);

    cx.simulate_keystrokes("backspace");
    draw(cx);
    assert!(text(cx, &input).ends_with("field MOR"));
    assert_caret_visible(cx, &input);

    cx.simulate_keystrokes("ctrl-backspace");
    draw(cx);
    assert!(text(cx, &input).ends_with("field "));
    assert_caret_visible(cx, &input);

    cx.simulate_keystrokes("end");
    draw(cx);
    assert!(scroll_offset(cx, &input) > px(0.));
    let pre_left_scroll = scroll_offset(cx, &input);
    let line = cx.read(|app| input.read(app).last_lines[0].clone());
    let expected_left = line.closest_index_for_x(px(1.) + pre_left_scroll);
    let left_edge = point(bounds.left() + px(1.), bounds.center().y);
    click_at(cx, left_edge, 1, Modifiers::default());
    assert_eq!(selected(cx, &input), cursor(cx, &input)..cursor(cx, &input));
    assert_eq!(cursor(cx, &input), expected_left);
    assert!(expected_left > 0);
    assert_caret_visible(cx, &input);

    let pre_right_scroll = scroll_offset(cx, &input);
    let line = cx.read(|app| input.read(app).last_lines[0].clone());
    let expected_right = line.closest_index_for_x((bounds.size.width - px(1.)) + pre_right_scroll);
    let right_edge = point(bounds.right() - px(1.), bounds.center().y);
    click_at(cx, right_edge, 1, Modifiers::default());
    assert_eq!(cursor(cx, &input), expected_right);
    assert!(expected_right > expected_left);
    assert_caret_visible(cx, &input);

    cx.simulate_keystrokes("ctrl-a");
    draw(cx);
    let utf16_length = cx.read(|app| input.read(app).content.encode_utf16().count());
    let rects = cx.update(|window, cx| {
        input.update(cx, |input, cx| {
            input.selection_bounds_for_range(0..utf16_length, bounds, window, cx)
        })
    });
    assert!(!rects.is_empty());
    for rect in &rects {
        assert!(
            rect.left() >= bounds.left() - px(0.01),
            "{rect:?} {bounds:?}"
        );
        assert!(
            rect.right() <= bounds.right() + px(0.01),
            "{rect:?} {bounds:?}"
        );
        assert!(rect.right() > rect.left(), "{rect:?}");
    }

    cx.simulate_input("short");
    draw(cx);
    assert_eq!(text(cx, &input), "short");
    assert_eq!(scroll_offset(cx, &input), px(0.));
    let text_bounds = bounds_for_range(cx, &input, 0..1, bounds);
    let line = cx.read(|app| input.read(app).last_lines[0].clone());
    assert_eq!(text_bounds.left(), bounds.left() + line.x_for_index(0));
    assert_eq!(scroll_offset(cx, &input), px(0.));

    click_at(cx, left_edge, 1, Modifiers::default());
    assert_eq!(cursor(cx, &input), 0);
    assert_eq!(scroll_offset(cx, &input), px(0.));
    click_at(cx, right_edge, 1, Modifiers::default());
    assert_eq!(cursor(cx, &input), 5);
    assert_eq!(scroll_offset(cx, &input), px(0.));

    cx.simulate_keystrokes("ctrl-a");
    cx.simulate_input(long);
    draw(cx);
    assert!(scroll_offset(cx, &input) > px(0.));
    let mut deletions = 0;
    while scroll_offset(cx, &input) > px(0.) && deletions < 60 {
        let before = text(cx, &input).len();
        cx.simulate_keystrokes("ctrl-backspace");
        draw(cx);
        assert!(text(cx, &input).len() < before);
        assert_caret_visible(cx, &input);
        deletions += 1;
    }
    assert!(deletions > 0 && deletions < 60);
    assert_eq!(scroll_offset(cx, &input), px(0.));
}

fn bounds_for_range(
    cx: &mut VisualTestContext,
    input: &Entity<TextInput>,
    range_utf16: Range<usize>,
    bounds: Bounds<Pixels>,
) -> Bounds<Pixels> {
    cx.update(|window, cx| {
        input
            .update(cx, |input, cx| {
                input.bounds_for_range(range_utf16, bounds, window, cx)
            })
            .expect("input range bounds")
    })
}

#[gpui::test]
fn ime_composition_while_scrolled_keeps_candidate_rect_in_view(cx: &mut TestAppContext) {
    let long = "composing near the end of a long query that overflows the field width";
    let (view, cx) = open_input(cx, 140., false, long);
    let input = input_entity(cx, &view);
    draw(cx);

    assert!(scroll_offset(cx, &input) > px(0.));
    let offset_before = scroll_offset(cx, &input);

    cx.update(|window, cx| {
        input.update(cx, |input, cx| {
            input.replace_and_mark_text_in_range(None, "かな", Some(2..2), window, cx);
        });
    });
    draw(cx);
    assert!(cx.read(|app| input.read(app).composing()));
    assert!(text(cx, &input).ends_with("かな"));
    assert!(scroll_offset(cx, &input) > offset_before);
    assert_caret_visible(cx, &input);

    let bounds = input_bounds(cx, &input);
    let (marked_utf16, cursor_utf16) = cx.read(|app| {
        let input = input.read(app);
        (
            input.range_to_utf16(input.marked_range.as_ref().expect("marked range")),
            input.offset_to_utf16(input.cursor_offset()),
        )
    });
    let candidate = bounds_for_range(cx, &input, marked_utf16.clone(), bounds);
    assert!(
        candidate.left() >= bounds.left() - px(0.01),
        "{candidate:?} {bounds:?}"
    );
    assert!(
        candidate.right() <= bounds.right() + px(0.01),
        "{candidate:?} {bounds:?}"
    );
    assert!(candidate.right() >= candidate.left());

    let rects = cx.update(|window, cx| {
        input.update(cx, |input, cx| {
            input.selection_bounds_for_range(marked_utf16, bounds, window, cx)
        })
    });
    assert!(!rects.is_empty());
    for rect in rects {
        assert!(
            rect.left() >= bounds.left() - px(0.01),
            "{rect:?} {bounds:?}"
        );
        assert!(
            rect.right() <= bounds.right() + px(0.01),
            "{rect:?} {bounds:?}"
        );
    }

    let caret_point = point(caret_screen_x(cx, &input), bounds.center().y);
    let index = cx.update(|window, cx| {
        input
            .update(cx, |input, cx| {
                input.character_index_for_point(caret_point, window, cx)
            })
            .expect("character index")
    });
    assert_eq!(index, cursor_utf16);

    cx.update(|window, cx| {
        input.update(cx, |input, cx| {
            input.replace_and_mark_text_in_range(None, "かな漢", Some(3..3), window, cx);
        });
    });
    draw(cx);
    assert!(cx.read(|app| input.read(app).composing()));
    assert!(text(cx, &input).ends_with("かな漢"));
    assert_caret_visible(cx, &input);

    cx.update(|window, cx| {
        input.update(cx, |input, cx| {
            input.replace_text_in_range(None, "確定", window, cx);
        });
    });
    draw(cx);
    assert!(!cx.read(|app| input.read(app).composing()));
    assert!(text(cx, &input).ends_with("確定"));
    assert_caret_visible(cx, &input);

    cx.simulate_keystrokes("ctrl-z");
    draw(cx);
    assert_eq!(text(cx, &input), long);
    assert!(!cx.read(|app| input.read(app).composing()));
    assert_caret_visible(cx, &input);
}

#[gpui::test]
fn paste_reads_text_synchronously_normalizes_newlines_and_undoes_as_one_step(
    cx: &mut TestAppContext,
) {
    let (view, cx) = open_input(cx, 260., false, "hello");
    let input = input_entity(cx, &view);
    draw(cx);

    cx.simulate_keystrokes("ctrl-v");
    assert_eq!(text(cx, &input), "hello");

    cx.write_to_clipboard(ClipboardItem::new_string(
        "world\r\nnext\rcopy\nend".to_owned(),
    ));
    cx.simulate_keystrokes("ctrl-v");
    draw(cx);
    assert_eq!(text(cx, &input), "helloworld next copy end");
    assert_no_control_characters(&text(cx, &input));

    cx.simulate_keystrokes("ctrl-z");
    assert_eq!(text(cx, &input), "hello");
    cx.simulate_keystrokes("ctrl-y");
    assert_eq!(text(cx, &input), "helloworld next copy end");

    cx.simulate_keystrokes("ctrl-a");
    cx.write_to_clipboard(ClipboardItem::new_string("X".to_owned()));
    cx.simulate_keystrokes("ctrl-v");
    draw(cx);
    assert_eq!(text(cx, &input), "X");
    cx.simulate_keystrokes("ctrl-z");
    assert_eq!(text(cx, &input), "helloworld next copy end");

    cx.simulate_keystrokes("ctrl-a");
    cx.simulate_input("ab");
    cx.write_to_clipboard(ClipboardItem::new_string("MID".to_owned()));
    cx.simulate_keystrokes("ctrl-v");
    cx.simulate_input("cd");
    draw(cx);
    assert_eq!(text(cx, &input), "abMIDcd");

    cx.simulate_keystrokes("home shift-right shift-right");
    assert_eq!(selected(cx, &input), 0..2);
    cx.simulate_input("Z");
    draw(cx);
    assert_eq!(text(cx, &input), "ZMIDcd");
    assert_eq!(scroll_offset(cx, &input), px(0.));
    cx.simulate_keystrokes("ctrl-z");
    assert_eq!(text(cx, &input), "abMIDcd");
}

#[gpui::test]
fn multiline_paste_preserves_newlines(cx: &mut TestAppContext) {
    let (view, cx) = open_input(cx, 260., true, "one");
    let input = input_entity(cx, &view);
    draw(cx);

    cx.write_to_clipboard(ClipboardItem::new_string("two\r\nthree\rfour\n".to_owned()));
    cx.simulate_keystrokes("ctrl-v");
    draw(cx);
    assert_eq!(text(cx, &input), "onetwo\nthree\nfour\n");
    cx.simulate_keystrokes("ctrl-z");
    assert_eq!(text(cx, &input), "one");
}

fn double_click_word_without_release(
    cx: &mut VisualTestContext,
    input: &Entity<TextInput>,
    offset: usize,
) {
    let position = point_for_offset(cx, input, offset);
    mouse_down(cx, position, 2, Modifiers::default());
}

fn assert_stored_ranges_valid(cx: &mut VisualTestContext, input: &Entity<TextInput>) {
    cx.read(|app| {
        let input = input.read(app);
        let content = input.query();
        let check = |name: &str, range: &Range<usize>| {
            assert!(
                range.start <= range.end,
                "{name} reversed {range:?} in {content:?}"
            );
            assert!(
                range.end <= content.len(),
                "{name} past end {range:?} in {content:?}"
            );
            assert!(
                content.is_char_boundary(range.start) && content.is_char_boundary(range.end),
                "{name} off char boundary {range:?} in {content:?}"
            );
        };
        check("selected_range", &input.selected_range);
        if let Some(marked) = &input.marked_range {
            check("marked_range", marked);
        }
        if let Some(DragSelection::Range { start, end }) = input.drag_selection {
            check("drag_selection", &(start..end));
        }
    });
}

fn assert_drag_cancelled(cx: &mut VisualTestContext, input: &Entity<TextInput>) {
    cx.read(|app| {
        let input = input.read(app);
        assert!(
            input.drag_selection.is_none(),
            "drag anchor was not cancelled"
        );
        assert!(!input.is_selecting, "mouse selection stayed active");
    });
}

fn move_while_dragging_and_type(
    cx: &mut VisualTestContext,
    input: &Entity<TextInput>,
    offset: usize,
    typed: &str,
) {
    draw(cx);
    assert_drag_cancelled(cx, input);
    assert_stored_ranges_valid(cx, input);
    let position = point_for_offset(cx, input, offset);
    cx.simulate_mouse_move(position, Some(MouseButton::Left), Modifiers::default());
    draw(cx);
    assert_stored_ranges_valid(cx, input);
    cx.simulate_input(typed);
    draw(cx);
    assert_stored_ranges_valid(cx, input);
}

#[gpui::test]
fn double_click_drag_then_typing_does_not_restore_stale_range(cx: &mut TestAppContext) {
    let (view, cx) = open_input(cx, 300., false, "alpha beta");
    let input = input_entity(cx, &view);
    draw(cx);

    double_click_word_without_release(cx, &input, 7);
    assert_eq!(selected(cx, &input), 6..10);
    cx.simulate_input("x");
    draw(cx);
    assert_eq!(text(cx, &input), "alpha x");
    assert_stored_ranges_valid(cx, &input);

    move_while_dragging_and_type(cx, &input, 1, "y");
    assert_eq!(text(cx, &input), "alpha xy");
}

#[gpui::test]
fn double_click_drag_then_paste_does_not_restore_stale_range(cx: &mut TestAppContext) {
    let (view, cx) = open_input(cx, 300., false, "alpha beta");
    let input = input_entity(cx, &view);
    draw(cx);

    double_click_word_without_release(cx, &input, 7);
    cx.write_to_clipboard(ClipboardItem::new_string("x".to_owned()));
    cx.simulate_keystrokes("ctrl-v");
    draw(cx);
    assert_eq!(text(cx, &input), "alpha x");
    assert_stored_ranges_valid(cx, &input);

    move_while_dragging_and_type(cx, &input, 1, "y");
    assert_eq!(text(cx, &input), "alpha xy");
}

#[gpui::test]
fn double_click_drag_then_ime_mark_and_unmark_does_not_restore_stale_range(
    cx: &mut TestAppContext,
) {
    let (view, cx) = open_input(cx, 300., false, "alpha beta");
    let input = input_entity(cx, &view);
    draw(cx);

    double_click_word_without_release(cx, &input, 7);
    cx.update(|window, cx| {
        input.update(cx, |input, cx| {
            input.replace_and_mark_text_in_range(None, "x", Some(1..1), window, cx);
        });
    });
    draw(cx);
    assert_eq!(text(cx, &input), "alpha x");
    assert!(cx.read(|app| input.read(app).composing()));
    assert_stored_ranges_valid(cx, &input);
    cx.update(|window, cx| {
        input.update(cx, |input, cx| input.unmark_text(window, cx));
    });
    draw(cx);
    assert!(!cx.read(|app| input.read(app).composing()));

    move_while_dragging_and_type(cx, &input, 1, "y");
    assert_eq!(text(cx, &input), "alpha xy");
}

#[gpui::test]
fn double_click_drag_then_ime_mark_delete_does_not_restore_stale_range(cx: &mut TestAppContext) {
    let (view, cx) = open_input(cx, 300., false, "alpha beta");
    let input = input_entity(cx, &view);
    draw(cx);

    double_click_word_without_release(cx, &input, 7);
    cx.update(|window, cx| {
        input.update(cx, |input, cx| {
            input.replace_and_mark_text_in_range(None, "", None, window, cx);
        });
    });
    draw(cx);
    assert_eq!(text(cx, &input), "alpha ");
    assert_stored_ranges_valid(cx, &input);

    move_while_dragging_and_type(cx, &input, 1, "y");
    assert_eq!(text(cx, &input), "alpha y");
}

#[gpui::test]
fn double_click_drag_then_ime_commit_does_not_restore_stale_range(cx: &mut TestAppContext) {
    let (view, cx) = open_input(cx, 300., false, "alpha beta");
    let input = input_entity(cx, &view);
    draw(cx);

    double_click_word_without_release(cx, &input, 7);
    cx.update(|window, cx| {
        input.update(cx, |input, cx| {
            input.replace_text_in_range(None, "x", window, cx);
        });
    });
    draw(cx);
    assert_eq!(text(cx, &input), "alpha x");
    assert_stored_ranges_valid(cx, &input);

    move_while_dragging_and_type(cx, &input, 1, "y");
    assert_eq!(text(cx, &input), "alpha xy");
}

#[gpui::test]
fn double_click_drag_then_undo_and_redo_does_not_restore_stale_range(cx: &mut TestAppContext) {
    let (view, cx) = open_input(cx, 300., false, "x");
    let input = input_entity(cx, &view);
    draw(cx);
    cx.update(|window, cx| {
        input.update(cx, |input, cx| {
            input.replace_text_in_range(Some(0..1), "alpha beta", window, cx);
        });
    });
    draw(cx);
    assert_eq!(text(cx, &input), "alpha beta");

    double_click_word_without_release(cx, &input, 7);
    cx.simulate_keystrokes("ctrl-z");
    draw(cx);
    assert_eq!(text(cx, &input), "x");
    assert_stored_ranges_valid(cx, &input);
    move_while_dragging_and_type(cx, &input, 1, "y");
    assert_eq!(text(cx, &input), "xy");

    let (view, cx) = open_input(cx, 300., false, "alpha beta");
    let input = input_entity(cx, &view);
    draw(cx);
    cx.update(|window, cx| {
        input.update(cx, |input, cx| {
            input.replace_text_in_range(Some(0..10), "x", window, cx);
        });
    });
    draw(cx);
    assert_eq!(text(cx, &input), "x");
    cx.simulate_keystrokes("ctrl-z");
    draw(cx);
    assert_eq!(text(cx, &input), "alpha beta");

    double_click_word_without_release(cx, &input, 7);
    cx.simulate_keystrokes("ctrl-y");
    draw(cx);
    assert_eq!(text(cx, &input), "x");
    assert_stored_ranges_valid(cx, &input);
    move_while_dragging_and_type(cx, &input, 1, "y");
    assert_eq!(text(cx, &input), "xy");
}

#[gpui::test]
fn double_click_drag_then_reset_and_set_query_cancel_anchor(cx: &mut TestAppContext) {
    let (view, cx) = open_input(cx, 300., false, "alpha beta");
    let input = input_entity(cx, &view);
    draw(cx);

    double_click_word_without_release(cx, &input, 7);
    cx.update(|window, cx| {
        input.update(cx, |input, cx| input.set_query("x".to_owned(), window, cx));
    });
    draw(cx);
    assert_eq!(text(cx, &input), "x");
    assert_stored_ranges_valid(cx, &input);
    move_while_dragging_and_type(cx, &input, 1, "y");
    assert_eq!(text(cx, &input), "xy");

    let (view, cx) = open_input(cx, 300., false, "alpha beta");
    let input = input_entity(cx, &view);
    draw(cx);
    double_click_word_without_release(cx, &input, 7);
    cx.update(|window, cx| {
        input.update(cx, |input, cx| input.reset(window, cx));
    });
    draw(cx);
    assert_eq!(text(cx, &input), "");
    assert_stored_ranges_valid(cx, &input);
    move_while_dragging_and_type(cx, &input, 0, "y");
    assert_eq!(text(cx, &input), "y");
}

#[gpui::test]
fn no_op_edits_do_not_notify_observers(cx: &mut TestAppContext) {
    let notifications = Rc::new(Cell::new(0));
    let (view, cx) = open_input_with_counter(cx, 260., false, "", Some(notifications.clone()));
    let input = input_entity(cx, &view);
    draw(cx);
    notifications.set(0);

    cx.simulate_keystrokes("left home ctrl-left ctrl-backspace ctrl-delete shift-left shift-home");
    draw(cx);
    assert_eq!(notifications.get(), 0);

    cx.update(|window, cx| {
        input.update(cx, |input, cx| {
            input.set_placeholder("Search commands…", cx);
            input.set_text_metrics(15., px(20.), cx);
            input.unmark_text(window, cx);
        });
    });
    cx.run_until_parked();
    assert_eq!(notifications.get(), 0);

    let point = point_for_offset(cx, &input, 0);
    mouse_down(cx, point, 1, Modifiers::default());
    mouse_up(cx, point, Modifiers::default());
    assert_eq!(notifications.get(), 0);

    cx.simulate_input("a");
    cx.run_until_parked();
    assert!(notifications.get() > 0);

    notifications.set(0);
    cx.simulate_keystrokes("left");
    cx.run_until_parked();
    assert!(notifications.get() > 0);

    notifications.set(0);
    cx.simulate_keystrokes("home left ctrl-left ctrl-backspace");
    cx.run_until_parked();
    assert_eq!(notifications.get(), 0);
}

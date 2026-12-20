//! GPUI rendering for the capture overlay: frame, veil/selection, strokes,
//! dimensions badge, toolbar, Alt colour tooltip, and error banner.

use gpui::{
    BorderStyle, BoxShadow, ContentMask, Context, CursorStyle, LineCap, LineJoin, MouseButton,
    ObjectFit, PathBuilder, PathStyle, Pixels, Point, Render, Rgba, StrokeOptions, Window, canvas,
    div, fill, img, outline, point, prelude::*, px, rgb,
};

use super::{Cancel, Finish, Overlay, Undo, geometry, state};

fn css_rgba(r: u8, g: u8, b: u8, a: f32) -> Rgba {
    Rgba {
        r: f32::from(r) / 255.0,
        g: f32::from(g) / 255.0,
        b: f32::from(b) / 255.0,
        a,
    }
}

fn paint_stroke(window: &mut Window, points: &[Point<Pixels>]) {
    let Some((first, rest)) = points.split_first() else {
        return;
    };
    if rest.is_empty() {
        return;
    }
    let mut builder = PathBuilder::default().with_style(PathStyle::Stroke(StrokeOptions {
        line_width: geometry::STROKE_WIDTH,
        line_cap: LineCap::Round,
        line_join: LineJoin::Round,
        ..Default::default()
    }));
    builder.move_to(*first);
    for point in rest {
        builder.line_to(*point);
    }
    if let Ok(path) = builder.build() {
        window.paint_path(path, rgb(geometry::MARKER_RED));
    }
}

fn parse_hex_color(color: &str) -> Option<u32> {
    color
        .strip_prefix('#')
        .filter(|digits| digits.len() == 6)
        .and_then(|digits| u32::from_str_radix(digits, 16).ok())
}

impl Render for Overlay {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let viewport = window.viewport_size();
        let frame_size = self.frame.as_ref().map(|frame| (frame.width, frame.height));
        let frame_image = self.frame.as_ref().map(|frame| frame.image.clone());
        let has_frame = frame_size.is_some();
        let selection = self.state.selection;
        let box_bounds = self.state.visible_box();
        let strokes = self.state.preview_strokes();
        let can_undo = self.state.can_undo();
        let error_text = self
            .state
            .error
            .as_deref()
            .filter(|_| has_frame)
            .map(state::error_banner_text);
        let picker = if has_frame && self.state.picker_visible() {
            self.state.pick_color.clone().zip(
                self.state
                    .pointer
                    .map(|cursor| geometry::picker_origin(cursor, viewport)),
            )
        } else {
            None
        };
        let toolbar_origin = selection.map(|sel| geometry::toolbar_origin(sel, viewport));
        let badge = box_bounds.zip(frame_size).map(|(bounds, (width, height))| {
            let (badge_width, badge_height) =
                geometry::badge_dimensions(bounds, viewport, width, height);
            (
                point(bounds.origin.x, geometry::badge_top(bounds)),
                format!("{badge_width} × {badge_height}"),
            )
        });

        div()
            .id("screenshot")
            .key_context("Screenshot")
            .track_focus(&self.focus)
            .size_full()
            .relative()
            .overflow_hidden()
            .bg(rgb(0x000000))
            .cursor(CursorStyle::Crosshair)
            .on_action(cx.listener(|this, _: &Cancel, window, cx| this.cancel(window, cx)))
            .on_action(cx.listener(|this, _: &Undo, _, cx| this.undo_action(cx)))
            .on_action(cx.listener(|this, _: &Finish, window, cx| {
                let copy_color = this.state.retry_copy_color.clone();
                this.finish(copy_color, window, cx);
            }))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::mouse_down))
            .on_mouse_move(cx.listener(Self::mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::mouse_up))
            .on_modifiers_changed(cx.listener(Self::modifiers_changed))
            .on_key_down(cx.listener(Self::key_down))
            .on_key_up(cx.listener(Self::key_up))
            .children(frame_image.map(|frame| {
                img(frame)
                    .absolute()
                    .size_full()
                    .object_fit(ObjectFit::Fill)
            }))
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, (), window, _| {
                        if !has_frame {
                            return;
                        }
                        let veil = geometry::VEIL;
                        if let Some(selected_box) = box_bounds {
                            for panel in geometry::veil_panels(bounds, selected_box) {
                                window.paint_quad(fill(panel, veil));
                            }
                            window.paint_quad(outline(
                                selected_box,
                                geometry::SELECTION_OUTLINE,
                                BorderStyle::Solid,
                            ));
                            if let Some(clip) = selection {
                                window.with_content_mask(
                                    Some(ContentMask { bounds: clip }),
                                    |window| {
                                        for stroke in &strokes {
                                            paint_stroke(window, stroke);
                                        }
                                    },
                                );
                            }
                        } else {
                            window.paint_quad(fill(bounds, veil));
                        }
                    },
                )
                .absolute()
                .size_full(),
            )
            .children(badge.map(|(origin, label)| {
                div()
                    .absolute()
                    .left(origin.x)
                    .top(origin.y)
                    .px(px(8.))
                    .py(px(2.))
                    .rounded(px(4.))
                    .bg(css_rgba(0, 0, 0, 0.75))
                    .text_color(rgb(0xffffff))
                    .text_size(px(12.))
                    .line_height(px(18.))
                    .whitespace_nowrap()
                    .child(label)
            }))
            .children(selection.zip(toolbar_origin).map(|(_, origin)| {
                let undo = div()
                    .id("undo")
                    .debug_selector(|| "undo".to_string())
                    .cursor_pointer()
                    .px(px(10.))
                    .py(px(3.))
                    .rounded(px(4.))
                    .bg(css_rgba(255, 255, 255, 0.15))
                    .text_color(rgb(0xffffff))
                    .text_size(px(12.))
                    .line_height(px(18.))
                    .whitespace_nowrap()
                    .opacity(if can_undo { 1.0 } else { 0.4 })
                    .child("↩ Undo")
                    .on_click(cx.listener(|this, _, _, cx| {
                        if this.state.can_undo() {
                            this.undo_action(cx);
                        }
                    }));
                let copy = div()
                    .id("copy")
                    .debug_selector(|| "copy".to_string())
                    .cursor_pointer()
                    .px(px(10.))
                    .py(px(3.))
                    .rounded(px(4.))
                    .bg(rgb(geometry::MARKER_RED))
                    .text_color(rgb(0xffffff))
                    .text_size(px(12.))
                    .line_height(px(18.))
                    .whitespace_nowrap()
                    .child("✓ Copy")
                    .on_click(cx.listener(|this, _, window, cx| this.finish(None, window, cx)));
                div()
                    .id("capture-toolbar")
                    .debug_selector(|| "capture-toolbar".to_string())
                    .absolute()
                    .left(origin.x)
                    .top(origin.y)
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .px(px(6.))
                    .py(px(4.))
                    .rounded(px(6.))
                    .bg(css_rgba(0, 0, 0, 0.75))
                    .text_color(rgb(0xffffff))
                    .text_size(px(12.))
                    .line_height(px(18.))
                    .cursor(CursorStyle::Arrow)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|_, _, _, cx| cx.stop_propagation()),
                    )
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(|_, _, _, cx| cx.stop_propagation()),
                    )
                    .child(undo)
                    .child(copy)
                    .child(
                        div()
                            .px(px(4.))
                            .text_color(css_rgba(255, 255, 255, 0.55))
                            .whitespace_nowrap()
                            .child(
                                "draw with the mouse · Enter or Ctrl+C to copy · hold Alt to pick a colour",
                            ),
                    )
            }))
            .children(picker.map(|(color, origin)| {
                let swatch = parse_hex_color(&color).map(rgb).unwrap_or(rgb(0x000000));
                div()
                    .absolute()
                    .left(origin.x)
                    .top(origin.y)
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .px(px(8.))
                    .py(px(2.))
                    .rounded(px(4.))
                    .bg(css_rgba(0, 0, 0, 0.8))
                    .text_color(rgb(0xffffff))
                    .text_size(px(12.))
                    .line_height(px(18.))
                    .whitespace_nowrap()
                    .child(
                        div()
                            .w(px(12.))
                            .h(px(12.))
                            .rounded(px(2.))
                            .bg(swatch)
                            .shadow(vec![
                                BoxShadow::new(
                                    px(0.),
                                    px(0.),
                                    css_rgba(255, 255, 255, 0.45).into(),
                                )
                                .spread_radius(px(1.))
                                .inset(),
                            ]),
                    )
                    .child(color)
            }))
            .children(error_text.map(|text| {
                div()
                    .absolute()
                    .top(px(24.))
                    .left(px(24.))
                    .right(px(24.))
                    .flex()
                    .justify_center()
                    .child(
                        div()
                            .max_w(px(640.))
                            .px(px(14.))
                            .py(px(8.))
                            .rounded(px(6.))
                            .bg(css_rgba(160, 24, 24, 0.94))
                            .text_color(rgb(0xffffff))
                            .text_size(px(13.))
                            .line_height(px(18.))
                            .shadow(vec![
                                BoxShadow::new(px(0.), px(4.), css_rgba(0, 0, 0, 0.35).into())
                                    .blur_radius(px(18.)),
                            ])
                            .child(text),
                    )
            }))
    }
}

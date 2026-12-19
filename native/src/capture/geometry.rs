//! Pure coordinate, clamping, and rounding rules shared by the overlay UI and
//! the frame save path. All overlay coordinates are logical pixels, mirroring
//! the reference webview's CSS pixels; frame coordinates are physical pixels.

use gpui::{Bounds, Pixels, Point, Rgba, Size, point, px};

use super::{Region, StrokeAnnotation};

pub const MIN_DRAG: f32 = 4.0;
pub const STROKE_WIDTH: f32 = 3.0;
pub const STROKE_THINNING: f32 = 2.0;
pub const BADGE_FLIP_TOP: f32 = 28.0;
pub const BADGE_ABOVE_OFFSET: f32 = -26.0;
pub const BADGE_INSIDE_OFFSET: f32 = 6.0;
pub const TOOLBAR_MARGIN: f32 = 8.0;
pub const TOOLBAR_WIDTH: f32 = 430.0;
pub const TOOLBAR_HEIGHT: f32 = 40.0;
pub const PICKER_OFFSET_X: f32 = 14.0;
pub const PICKER_OFFSET_Y: f32 = 18.0;
pub const PICKER_WIDTH: f32 = 104.0;
pub const PICKER_HEIGHT: f32 = 32.0;

/// 45% black veil (`rgba(0, 0, 0, 0.45)` in the reference).
pub const VEIL: Rgba = Rgba {
    r: 0.0,
    g: 0.0,
    b: 0.0,
    a: 0.45,
};
/// Selection outline (`rgba(255, 255, 255, 0.85)` in the reference).
pub const SELECTION_OUTLINE: Rgba = Rgba {
    r: 1.0,
    g: 1.0,
    b: 1.0,
    a: 0.85,
};
/// Marker red (`#ff3b30` in the reference).
pub const MARKER_RED: u32 = 0xff3b30;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WindowPlacement {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

pub fn normalize_drag(a: Point<Pixels>, b: Point<Pixels>) -> Bounds<Pixels> {
    Bounds::from_corners(
        point(a.x.min(b.x), a.y.min(b.y)),
        point(a.x.max(b.x), a.y.max(b.y)),
    )
}

pub fn selection_from_drag(origin: Point<Pixels>, end: Point<Pixels>) -> Option<Bounds<Pixels>> {
    let bounds = normalize_drag(origin, end);
    (bounds.size.width >= px(MIN_DRAG) && bounds.size.height >= px(MIN_DRAG)).then_some(bounds)
}

pub fn path_extent(points: &[Point<Pixels>]) -> f32 {
    let mut min_x = f32::INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    for p in points {
        let x = f32::from(p.x);
        let y = f32::from(p.y);
        min_x = min_x.min(x);
        min_y = min_y.min(y);
        max_x = max_x.max(x);
        max_y = max_y.max(y);
    }
    if points.is_empty() {
        0.0
    } else {
        (max_x - min_x).max(max_y - min_y)
    }
}

pub fn should_append_stroke_point(last: Point<Pixels>, next: Point<Pixels>) -> bool {
    let dx = f32::from(next.x) - f32::from(last.x);
    let dy = f32::from(next.y) - f32::from(last.y);
    dx.hypot(dy) >= STROKE_THINNING
}

pub fn commit_stroke(points: Vec<Point<Pixels>>) -> Option<Vec<Point<Pixels>>> {
    (points.len() >= 2 && path_extent(&points) >= MIN_DRAG).then_some(points)
}

/// Horizontal and vertical logical-to-frame pixel factors for the captured
/// frame laid over the overlay's viewport.
pub fn frame_scale(frame_width: u32, frame_height: u32, viewport: Size<Pixels>) -> (f64, f64) {
    let viewport_width = f64::from(f32::from(viewport.width));
    let viewport_height = f64::from(f32::from(viewport.height));
    if viewport_width <= 0.0 || viewport_height <= 0.0 {
        return (0.0, 0.0);
    }
    (
        f64::from(frame_width) / viewport_width,
        f64::from(frame_height) / viewport_height,
    )
}

/// JavaScript-style `Math.round` for a non-negative coordinate, clamped into
/// an unsigned pixel range. (`floor(x + 0.5)` matches JS round-half-up.)
fn round_nonnegative(value: f64) -> u32 {
    if !value.is_finite() || value <= 0.0 {
        return 0;
    }
    (value + 0.5).floor() as u32
}

fn sample_axis(position: f32, scale: f64, frame_extent: u32) -> u32 {
    if frame_extent == 0 {
        return 0;
    }
    let rounded = round_nonnegative(f64::from(position) * scale);
    rounded.min(frame_extent - 1)
}

/// The frame pixel under a logical overlay position, matching the reference
/// `pickFrameColor` rounding (`Math.round`, then clamped to the frame).
pub fn sample_pixel(
    position: Point<Pixels>,
    viewport: Size<Pixels>,
    frame_width: u32,
    frame_height: u32,
) -> (u32, u32) {
    let (scale_x, scale_y) = frame_scale(frame_width, frame_height, viewport);
    (
        sample_axis(f32::from(position.x), scale_x, frame_width),
        sample_axis(f32::from(position.y), scale_y, frame_height),
    )
}

/// Region sent to the crop path. Mirrors the reference `finish` math:
/// `Math.round(left * scaleX)`, `Math.max(1, Math.round(width * scaleX))`.
pub fn region_from_selection(
    selection: Bounds<Pixels>,
    viewport: Size<Pixels>,
    frame_width: u32,
    frame_height: u32,
) -> Region {
    let (scale_x, scale_y) = frame_scale(frame_width, frame_height, viewport);
    let x = round_nonnegative(f64::from(f32::from(selection.origin.x)) * scale_x);
    let y = round_nonnegative(f64::from(f32::from(selection.origin.y)) * scale_y);
    let width = round_nonnegative(f64::from(f32::from(selection.size.width)) * scale_x).max(1);
    let height = round_nonnegative(f64::from(f32::from(selection.size.height)) * scale_y).max(1);
    Region {
        x,
        y,
        width,
        height,
    }
}

pub fn annotations_from_strokes(
    strokes: &[Vec<Point<Pixels>>],
    viewport: Size<Pixels>,
    frame_width: u32,
    frame_height: u32,
) -> Vec<StrokeAnnotation> {
    let (scale_x, scale_y) = frame_scale(frame_width, frame_height, viewport);
    let stroke = STROKE_WIDTH as f64 * (scale_x + scale_y) / 2.0;
    strokes
        .iter()
        .map(|path| StrokeAnnotation {
            points: path
                .iter()
                .map(|p| {
                    [
                        f64::from(f32::from(p.x)) * scale_x,
                        f64::from(f32::from(p.y)) * scale_y,
                    ]
                })
                .collect(),
            stroke,
        })
        .collect()
}

pub fn badge_dimensions(
    bounds: Bounds<Pixels>,
    viewport: Size<Pixels>,
    frame_width: u32,
    frame_height: u32,
) -> (u32, u32) {
    let (scale_x, scale_y) = frame_scale(frame_width, frame_height, viewport);
    (
        round_nonnegative(f64::from(f32::from(bounds.size.width)) * scale_x).max(1),
        round_nonnegative(f64::from(f32::from(bounds.size.height)) * scale_y).max(1),
    )
}

pub fn badge_is_above(bounds: Bounds<Pixels>) -> bool {
    f32::from(bounds.origin.y) > BADGE_FLIP_TOP
}

pub fn badge_top(bounds: Bounds<Pixels>) -> Pixels {
    bounds.origin.y
        + if badge_is_above(bounds) {
            px(BADGE_ABOVE_OFFSET)
        } else {
            px(BADGE_INSIDE_OFFSET)
        }
}

pub fn toolbar_origin(selection: Bounds<Pixels>, viewport: Size<Pixels>) -> Point<Pixels> {
    let left = px(TOOLBAR_MARGIN).max(selection.origin.x.min(viewport.width - px(TOOLBAR_WIDTH)));
    let top = (selection.origin.y + selection.size.height + px(8.))
        .min(viewport.height - px(TOOLBAR_HEIGHT));
    point(left, top)
}

pub fn picker_origin(cursor: Point<Pixels>, viewport: Size<Pixels>) -> Point<Pixels> {
    point(
        (cursor.x + px(PICKER_OFFSET_X)).min(viewport.width - px(PICKER_WIDTH)),
        (cursor.y + px(PICKER_OFFSET_Y)).min(viewport.height - px(PICKER_HEIGHT)),
    )
}

/// Disjoint rectangles covering `bounds` outside the visible selection, so the
/// selected area remains at full brightness.
pub fn veil_panels(bounds: Bounds<Pixels>, selection: Bounds<Pixels>) -> Vec<Bounds<Pixels>> {
    let left = bounds.left();
    let top = bounds.top();
    let right = bounds.right();
    let bottom = bounds.bottom();
    let sel_left = selection.left().max(left).min(right);
    let sel_top = selection.top().max(top).min(bottom);
    let sel_right = selection.right().max(left).min(right);
    let sel_bottom = selection.bottom().max(top).min(bottom);

    let mut panels = Vec::with_capacity(4);
    let mut push = |x0: Pixels, y0: Pixels, x1: Pixels, y1: Pixels| {
        if x1 > x0 && y1 > y0 {
            panels.push(Bounds::from_corners(point(x0, y0), point(x1, y1)));
        }
    };
    push(left, top, right, sel_top);
    push(left, sel_bottom, right, bottom);
    push(left, sel_top, sel_left, sel_bottom);
    push(sel_right, sel_top, right, sel_bottom);
    panels
}

/// Physical window placement for the overlay: the frame origin may be
/// negative on virtual desktops with monitors left of or above the primary.
pub fn placement(origin: (i32, i32), frame_width: u32, frame_height: u32) -> WindowPlacement {
    WindowPlacement {
        x: origin.0,
        y: origin.1,
        width: frame_width as i32,
        height: frame_height as i32,
    }
}

/// Clamp a requested region into the frame, matching the reference
/// `finish_screenshot` crop math.
pub fn clamped_crop(
    region: Region,
    frame_width: u32,
    frame_height: u32,
) -> Option<(u32, u32, u32, u32)> {
    if frame_width == 0 || frame_height == 0 {
        return None;
    }
    let x = region.x.min(frame_width - 1);
    let y = region.y.min(frame_height - 1);
    let width = region.width.clamp(1, frame_width - x);
    let height = region.height.clamp(1, frame_height - y);
    Some((x, y, width, height))
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::size;

    fn p(x: f32, y: f32) -> Point<Pixels> {
        point(px(x), px(y))
    }

    fn viewport(w: f32, h: f32) -> Size<Pixels> {
        size(px(w), px(h))
    }

    #[test]
    fn drag_normalizes_in_both_directions_and_enforces_minimum() {
        let reversed = selection_from_drag(p(120., 90.), p(10., 10.)).unwrap();
        assert_eq!(reversed.origin, p(10., 10.));
        assert_eq!(reversed.size, size(px(110.), px(80.)));

        assert!(selection_from_drag(p(10., 10.), p(13.9, 40.)).is_none());
        assert!(selection_from_drag(p(10., 10.), p(40., 13.9)).is_none());
        let exact = selection_from_drag(p(10., 10.), p(14., 14.)).unwrap();
        assert_eq!(exact.size, size(px(4.), px(4.)));
    }

    #[test]
    fn stroke_thinning_skips_sub_two_pixel_jitter() {
        assert!(!should_append_stroke_point(p(10., 10.), p(11.99, 10.)));
        assert!(!should_append_stroke_point(p(10., 10.), p(11., 11.)));
        assert!(should_append_stroke_point(p(10., 10.), p(12., 10.)));
        assert!(should_append_stroke_point(p(10., 10.), p(10., 12.)));
    }

    #[test]
    fn stroke_commit_needs_two_points_and_four_pixel_extent() {
        assert!(commit_stroke(vec![p(10., 10.)]).is_none());
        // Diagonal travel > 4 px, but the reference measures the max axis
        // extent, which is only 3 px here.
        assert!(commit_stroke(vec![p(10., 10.), p(13., 13.)]).is_none());
        assert!(commit_stroke(vec![p(10., 10.), p(13.9, 13.9)]).is_none());
        let accepted = commit_stroke(vec![p(10., 10.), p(14., 12.)]).unwrap();
        assert_eq!(accepted.len(), 2);
    }

    #[test]
    fn region_and_badge_rounding_match_scaled_displays() {
        // 100 / 125 / 150 / 200 % Windows scaling over a 1920x1080 frame.
        let cases = [
            (1920.0, 1080.0, 1920u32, 1080u32, 1.0),
            (1536.0, 864.0, 1920, 1080, 1.25),
            (1280.0, 720.0, 1920, 1080, 1.5),
            (960.0, 540.0, 1920, 1080, 2.0),
        ];
        for (vw, vh, fw, fh, scale) in cases {
            let vp = viewport(vw, vh);
            let selection = Bounds::from_corners(p(100.4, 50.6), p(300.7, 150.5));
            let region = region_from_selection(selection, vp, fw, fh);
            assert_eq!(region.x, (100.4f64 * scale + 0.5).floor() as u32);
            assert_eq!(region.y, (50.6f64 * scale + 0.5).floor() as u32);
            assert_eq!(
                region.width,
                ((300.7f64 - 100.4) * scale + 0.5).floor() as u32
            );
            assert_eq!(
                region.height,
                ((150.5f64 - 50.6) * scale + 0.5).floor() as u32
            );
            let (bw, bh) = badge_dimensions(selection, vp, fw, fh);
            assert_eq!(bw, region.width);
            assert_eq!(bh, region.height);
        }

        // Tiny selections clamp the region and badge to at least one pixel.
        let tiny = Bounds::from_corners(p(10., 10.), p(10.1, 10.1));
        let region = region_from_selection(tiny, viewport(1920., 1080.), 1920, 1080);
        assert_eq!((region.width, region.height), (1, 1));
        assert_eq!(
            badge_dimensions(tiny, viewport(1920., 1080.), 1920, 1080),
            (1, 1)
        );
    }

    #[test]
    fn annotations_scale_points_and_marker_width() {
        let strokes = vec![vec![p(10., 20.), p(110.5, 220.5)]];
        let cases = [
            (1920.0, 1080.0, 1.0, 3.0),
            (1536.0, 864.0, 1.25, 3.75),
            (1280.0, 720.0, 1.5, 4.5),
            (960.0, 540.0, 2.0, 6.0),
        ];
        for (vw, vh, scale, expected_stroke) in cases {
            let annotations = annotations_from_strokes(&strokes, viewport(vw, vh), 1920, 1080);
            assert_eq!(annotations.len(), 1);
            assert!((annotations[0].stroke - expected_stroke).abs() < 1e-9);
            assert!((annotations[0].points[0][0] - 10.0 * scale).abs() < 1e-4);
            assert!((annotations[0].points[0][1] - 20.0 * scale).abs() < 1e-4);
            assert!((annotations[0].points[1][0] - 110.5 * scale).abs() < 1e-4);
            assert!((annotations[0].points[1][1] - 220.5 * scale).abs() < 1e-4);
        }
    }

    #[test]
    fn sampled_pixel_rounds_and_clamps_on_scaled_displays() {
        let vp = viewport(1280., 720.); // 150% over 1920x1080
        assert_eq!(sample_pixel(p(100., 100.), vp, 1920, 1080), (150, 150));
        assert_eq!(sample_pixel(p(100.2, 100.4), vp, 1920, 1080), (150, 151));
        assert_eq!(sample_pixel(p(5000., 5000.), vp, 1920, 1080), (1919, 1079));
        assert_eq!(sample_pixel(p(-10., -10.), vp, 1920, 1080), (0, 0));

        let vp = viewport(1536., 864.); // 125%
        assert_eq!(sample_pixel(p(100., 100.), vp, 1920, 1080), (125, 125));
        let vp = viewport(960., 540.); // 200%
        assert_eq!(sample_pixel(p(100., 100.), vp, 1920, 1080), (200, 200));
    }

    #[test]
    fn badge_flips_inside_when_selection_is_near_the_top() {
        let near_top = Bounds::from_corners(p(10., 28.), p(110., 60.));
        assert!(!badge_is_above(near_top));
        assert_eq!(
            badge_top(near_top),
            near_top.origin.y + px(BADGE_INSIDE_OFFSET)
        );
        let lower = Bounds::from_corners(p(10., 28.1), p(110., 60.));
        assert!(badge_is_above(lower));
        assert_eq!(badge_top(lower), lower.origin.y + px(BADGE_ABOVE_OFFSET));
    }

    #[test]
    fn toolbar_and_picker_clamp_to_the_screen() {
        let vp = viewport(1920., 1080.);
        let centered = Bounds::from_corners(p(200., 100.), p(600., 400.));
        assert_eq!(toolbar_origin(centered, vp), p(200., 408.));

        let near_right = Bounds::from_corners(p(1800., 100.), p(1900., 300.));
        assert_eq!(toolbar_origin(near_right, vp), p(1490., 308.));

        let near_bottom = Bounds::from_corners(p(5., 900.), p(300., 1070.));
        let origin = toolbar_origin(near_bottom, vp);
        assert_eq!(origin.x, px(8.)); // left margin wins below 8
        assert_eq!(origin.y, px(1040.)); // 1080 - 40

        // Scaled logical viewports clamp at their own logical edges.
        for width in [960.0f32, 1280.0, 1536.0, 1920.0] {
            let vp = viewport(width, width * 9.0 / 16.0);
            let sel = Bounds::from_corners(p(width - 50., 10.), p(width - 10., 60.));
            assert_eq!(toolbar_origin(sel, vp).x, px((width - 430.0).max(8.0)));
        }

        assert_eq!(picker_origin(p(100., 100.), vp), p(114., 118.));
        assert_eq!(picker_origin(p(1900., 1070.), vp), p(1816., 1048.));
    }

    #[test]
    fn veil_panels_cover_everything_outside_the_selection() {
        let bounds = Bounds::from_corners(p(0., 0.), p(800., 600.));
        let selection = Bounds::from_corners(p(100., 100.), p(300., 200.));
        let panels = veil_panels(bounds, selection);
        assert_eq!(panels.len(), 4);
        let area: f32 = panels
            .iter()
            .map(|panel| f32::from(panel.size.width) * f32::from(panel.size.height))
            .sum();
        let total = 800.0 * 600.0;
        let selected = 200.0 * 100.0;
        assert!((area - (total - selected)).abs() < 0.01);

        // A zero-width live drag still veils the whole screen.
        let zero = Bounds::from_corners(p(50., 50.), p(50., 50.));
        let panels = veil_panels(bounds, zero);
        let area: f32 = panels
            .iter()
            .map(|panel| f32::from(panel.size.width) * f32::from(panel.size.height))
            .sum();
        assert!((area - total).abs() < 0.01);
    }

    #[test]
    fn placement_preserves_negative_virtual_desktop_origins() {
        // Secondary monitor left of and above the primary display.
        let left = placement((-1920, -240), 1920, 1080);
        assert_eq!(
            left,
            WindowPlacement {
                x: -1920,
                y: -240,
                width: 1920,
                height: 1080,
            }
        );
        // A mixed-DPI bounding box spanning monitors left and right of origin.
        let spanning = placement((-2560, -1440), 6400, 2880);
        assert_eq!(
            spanning,
            WindowPlacement {
                x: -2560,
                y: -1440,
                width: 6400,
                height: 2880,
            }
        );
    }

    #[test]
    fn crop_clamps_to_frame_bounds() {
        let region = |x, y, width, height| Region {
            x,
            y,
            width,
            height,
        };
        assert_eq!(
            clamped_crop(region(10, 20, 30, 40), 100, 80),
            Some((10, 20, 30, 40))
        );
        assert_eq!(
            clamped_crop(region(95, 75, 50, 50), 100, 80),
            Some((95, 75, 5, 5))
        );
        assert_eq!(
            clamped_crop(region(500, 500, 10, 10), 100, 80),
            Some((99, 79, 1, 1))
        );
        assert_eq!(
            clamped_crop(region(10, 10, 0, 0), 100, 80),
            Some((10, 10, 1, 1))
        );
        assert_eq!(clamped_crop(region(10, 10, 5, 5), 0, 80), None);
    }
}

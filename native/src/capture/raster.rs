//! Crop file reservation and antialiased marker rendering ported from the reference.

use std::path::{Path, PathBuf};

use super::StrokeAnnotation;

const ANNOTATION_RED: [u8; 3] = [255, 59, 48];

/// Atomically reserve a screenshot output file for a formatted timestamp.
/// The usual name stays unsuffixed; same-second captures receive `-2`, `-3`,
/// and so on without a check-then-create race between concurrent callers.
pub(super) fn reserve_screenshot_file(
    dir: &Path,
    timestamp: &str,
) -> std::io::Result<(PathBuf, std::fs::File)> {
    let stem = format!("Screenshot-{timestamp}");
    let mut sequence = 1_u64;

    loop {
        let name = if sequence == 1 {
            format!("{stem}.png")
        } else {
            format!("{stem}-{sequence}.png")
        };
        let path = dir.join(name);
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(file) => return Ok((path, file)),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                sequence = sequence.checked_add(1).ok_or_else(|| {
                    std::io::Error::new(
                        std::io::ErrorKind::AlreadyExists,
                        "exhausted screenshot filename suffixes",
                    )
                })?;
            }
            Err(error) => return Err(error),
        }
    }
}

pub(super) fn draw_stroke_annotation(
    img: &mut image::RgbaImage,
    s: &StrokeAnnotation,
    ox: f64,
    oy: f64,
) {
    let pts: Vec<(f64, f64)> = s.points.iter().map(|p| (p[0] - ox, p[1] - oy)).collect();
    if pts.is_empty() {
        return;
    }
    let half = (s.stroke / 2.0).max(0.5);

    // Stroke bounding box, clamped to the image.
    let (iw, ih) = (img.width() as i64, img.height() as i64);
    let (mut min_x, mut min_y, mut max_x, mut max_y) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
    for &(x, y) in &pts {
        min_x = min_x.min(x);
        min_y = min_y.min(y);
        max_x = max_x.max(x);
        max_y = max_y.max(y);
    }
    let bx0 = ((min_x - half - 1.0).floor() as i64).clamp(0, iw);
    let bx1 = ((max_x + half + 1.0).ceil() as i64).clamp(0, iw);
    let by0 = ((min_y - half - 1.0).floor() as i64).clamp(0, ih);
    let by1 = ((max_y + half + 1.0).ceil() as i64).clamp(0, ih);
    let (bw, bh) = ((bx1 - bx0) as usize, (by1 - by0) as usize);
    if bw == 0 || bh == 0 {
        return;
    }
    let mut cov = vec![0f32; bw * bh];

    // A single point degenerates to a dot: iterate p→p "segments" then.
    let segs: Vec<((f64, f64), (f64, f64))> = if pts.len() == 1 {
        vec![(pts[0], pts[0])]
    } else {
        pts.windows(2).map(|w| (w[0], w[1])).collect()
    };
    for ((ax, ay), (bx, by)) in segs {
        let sx0 = ((ax.min(bx) - half - 1.0).floor() as i64).clamp(bx0, bx1);
        let sx1 = ((ax.max(bx) + half + 1.0).ceil() as i64).clamp(bx0, bx1);
        let sy0 = ((ay.min(by) - half - 1.0).floor() as i64).clamp(by0, by1);
        let sy1 = ((ay.max(by) + half + 1.0).ceil() as i64).clamp(by0, by1);
        let (abx, aby) = (bx - ax, by - ay);
        let len2 = abx * abx + aby * aby;
        for py in sy0..sy1 {
            for px in sx0..sx1 {
                let (qx, qy) = (px as f64 + 0.5, py as f64 + 0.5);
                // Distance from the pixel center to the segment (capsule SDF).
                let t = if len2 > 1e-12 {
                    (((qx - ax) * abx + (qy - ay) * aby) / len2).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let dist = ((qx - ax - abx * t).powi(2) + (qy - ay - aby * t).powi(2)).sqrt();
                let a = (half + 0.5 - dist).clamp(0.0, 1.0) as f32;
                let idx = (py - by0) as usize * bw + (px - bx0) as usize;
                cov[idx] = cov[idx].max(a);
            }
        }
    }

    for py in by0..by1 {
        for px in bx0..bx1 {
            let a = cov[(py - by0) as usize * bw + (px - bx0) as usize] as f64;
            if a <= 0.0 {
                continue;
            }
            let p = img.get_pixel_mut(px as u32, py as u32);
            for (dst, src) in p.0.iter_mut().zip(ANNOTATION_RED) {
                *dst = (src as f64 * a + *dst as f64 * (1.0 - a)).round() as u8;
            }
            p.0[3] = 255;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn screenshot_file_reservation_avoids_same_timestamp_collisions() {
        use std::io::Write as _;

        let dir = tempfile::tempdir().unwrap();

        let timestamp = "2026-08-07-123456";
        let (first_path, mut first_file) = reserve_screenshot_file(dir.path(), timestamp).unwrap();
        first_file.write_all(b"first").unwrap();
        let (second_path, mut second_file) =
            reserve_screenshot_file(dir.path(), timestamp).unwrap();
        second_file.write_all(b"second").unwrap();
        drop(first_file);
        drop(second_file);

        assert_eq!(
            first_path.file_name().unwrap(),
            "Screenshot-2026-08-07-123456.png"
        );
        assert_eq!(
            second_path.file_name().unwrap(),
            "Screenshot-2026-08-07-123456-2.png"
        );
        assert_eq!(std::fs::read(&first_path).unwrap(), b"first");
        assert_eq!(std::fs::read(&second_path).unwrap(), b"second");
    }

    #[test]
    fn stroke_paints_line_not_surroundings() {
        let mut img = image::RgbaImage::from_pixel(100, 100, image::Rgba([0, 0, 0, 255]));
        let s = StrokeAnnotation {
            points: vec![[20.0, 50.0], [80.0, 50.0]],
            stroke: 4.0,
        };
        draw_stroke_annotation(&mut img, &s, 0.0, 0.0);
        // On the stroke: solid red along the traced line.
        assert!(img.get_pixel(50, 50).0[0] > 200);
        // Round cap extends past the endpoint by ~half the stroke.
        assert!(img.get_pixel(81, 50).0[0] > 100);
        // Away from the stroke: untouched.
        assert_eq!(img.get_pixel(50, 60).0[0], 0);
        assert_eq!(img.get_pixel(5, 5).0[0], 0);
    }

    #[test]
    fn stroke_clips_to_image_bounds() {
        let mut img = image::RgbaImage::from_pixel(50, 50, image::Rgba([0, 0, 0, 255]));
        // Stroke wandering outside the (cropped) image; must not panic.
        let s = StrokeAnnotation {
            points: vec![[-20.0, 25.0], [70.0, 25.0], [70.0, -30.0]],
            stroke: 6.0,
        };
        draw_stroke_annotation(&mut img, &s, 0.0, 0.0);
        // The in-bounds part of the stroke still gets painted.
        assert!(img.get_pixel(25, 25).0[0] > 200);
    }

    #[test]
    fn single_point_stroke_paints_a_dot() {
        let mut img = image::RgbaImage::from_pixel(20, 20, image::Rgba([0, 0, 0, 255]));
        let s = StrokeAnnotation {
            points: vec![[10.0, 10.0]],
            stroke: 4.0,
        };
        draw_stroke_annotation(&mut img, &s, 0.0, 0.0);
        assert!(img.get_pixel(10, 10).0[0] > 200);
        assert_eq!(img.get_pixel(10, 16).0[0], 0);
    }
}

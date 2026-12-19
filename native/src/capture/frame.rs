use std::{
    borrow::Cow,
    ffi::c_void,
    path::{Path, PathBuf},
    sync::Arc,
};

use gpui::RenderImage;
use image::{Frame, RgbaImage};
use windows::Win32::{
    Graphics::{
        Dwm::DwmFlush,
        Gdi::{
            BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CAPTUREBLT, CreateCompatibleDC,
            CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject, GdiFlush, GetDC, HDC,
            ROP_CODE, ReleaseDC, SRCCOPY, SelectObject,
        },
    },
    UI::WindowsAndMessaging::{
        GetSystemMetrics, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN,
        SM_YVIRTUALSCREEN,
    },
};

use super::{Region, StrokeAnnotation, geometry, raster};

#[derive(Clone)]
pub struct DesktopFrame {
    pub origin: (i32, i32),
    pub width: u32,
    pub height: u32,
    pub image: Arc<RenderImage>,
}

struct ScreenDc(HDC);

impl Drop for ScreenDc {
    fn drop(&mut self) {
        unsafe { ReleaseDC(None, self.0) };
    }
}

struct CompatibleDc(HDC);

impl Drop for CompatibleDc {
    fn drop(&mut self) {
        let _ = unsafe { DeleteDC(self.0) };
    }
}

pub fn capture_desktop() -> anyhow::Result<DesktopFrame> {
    unsafe {
        let _ = DwmFlush();
        let x = GetSystemMetrics(SM_XVIRTUALSCREEN);
        let y = GetSystemMetrics(SM_YVIRTUALSCREEN);
        let width = GetSystemMetrics(SM_CXVIRTUALSCREEN);
        let height = GetSystemMetrics(SM_CYVIRTUALSCREEN);
        anyhow::ensure!(width > 0 && height > 0, "The virtual desktop has no area");
        let size = (width as usize)
            .checked_mul(height as usize)
            .and_then(|value| value.checked_mul(4))
            .ok_or_else(|| anyhow::anyhow!("The virtual desktop is too large"))?;

        let screen = ScreenDc(GetDC(None));
        anyhow::ensure!(!screen.0.is_invalid(), "Could not open the desktop DC");
        let memory = CompatibleDc(CreateCompatibleDC(Some(screen.0)));
        anyhow::ensure!(!memory.0.is_invalid(), "Could not create a capture DC");
        let bitmap_info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                biHeight: -height,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut c_void = std::ptr::null_mut();
        let bitmap = CreateDIBSection(
            Some(memory.0),
            &bitmap_info,
            DIB_RGB_COLORS,
            &mut bits,
            None,
            0,
        )?;
        let previous = SelectObject(memory.0, bitmap.into());
        let result = if bits.is_null() || previous.is_invalid() {
            Err(anyhow::anyhow!("Could not access the capture bitmap"))
        } else {
            BitBlt(
                memory.0,
                0,
                0,
                width,
                height,
                Some(screen.0),
                x,
                y,
                ROP_CODE(SRCCOPY.0 | CAPTUREBLT.0),
            )
            .map_err(anyhow::Error::from)
            .map(|()| {
                // Make sure GDI has finished writing the DIB before reading it.
                let _ = GdiFlush();
                let mut pixels = std::slice::from_raw_parts(bits.cast::<u8>(), size).to_vec();
                for pixel in pixels.as_chunks_mut::<4>().0 {
                    pixel[3] = 255;
                }
                pixels
            })
        };
        if !previous.is_invalid() {
            let _ = SelectObject(memory.0, previous);
        }
        let _ = DeleteObject(bitmap.into());

        let width = width as u32;
        let height = height as u32;
        let pixels = RgbaImage::from_raw(width, height, result?)
            .ok_or_else(|| anyhow::anyhow!("Capture bitmap dimensions do not match its buffer"))?;
        // GPUI consumes BGRA; the raw pixel buffer needs no intermediate codec.
        let image = Arc::new(RenderImage::new([Frame::new(pixels)]));
        Ok(DesktopFrame {
            origin: (x, y),
            width,
            height,
            image,
        })
    }
}

impl DesktopFrame {
    pub fn color(&self, x: u32, y: u32) -> String {
        let index = ((y.min(self.height - 1) as usize * self.width as usize)
            + x.min(self.width - 1) as usize)
            * 4;
        let pixel = &self.image.as_bytes(0).expect("capture image frame")[index..index + 4];
        format!("#{:02X}{:02X}{:02X}", pixel[2], pixel[1], pixel[0])
    }

    pub(super) fn render_crop(&self, region: Region, strokes: &[StrokeAnnotation]) -> RgbaImage {
        let src = self.image.as_bytes(0).expect("capture image frame");
        render_crop(src, self.width, self.height, region, strokes)
    }

    pub fn save_and_copy(
        &self,
        region: Region,
        strokes: &[StrokeAnnotation],
        color: Option<String>,
        output: &Path,
    ) -> anyhow::Result<PathBuf> {
        let crop = self.render_crop(region, strokes);
        let path = save_png(output, &crop)?;
        // Match the reference: a clipboard failure leaves the already-written
        // PNG in place and keeps the capture pending for a retry.
        copy_to_clipboard(&crop, color)?;
        Ok(path)
    }
}

fn render_crop(
    source_bgra: &[u8],
    frame_width: u32,
    frame_height: u32,
    region: Region,
    strokes: &[StrokeAnnotation],
) -> RgbaImage {
    let Some((x, y, width, height)) = geometry::clamped_crop(region, frame_width, frame_height)
    else {
        return RgbaImage::new(0, 0);
    };
    let mut crop = RgbaImage::new(width, height);
    for (row, pixels) in crop
        .as_mut()
        .chunks_exact_mut(width as usize * 4)
        .enumerate()
    {
        let start = ((row + y as usize) * frame_width as usize + x as usize) * 4;
        pixels.copy_from_slice(&source_bgra[start..start + pixels.len()]);
        for pixel in pixels.as_chunks_mut::<4>().0 {
            pixel.swap(0, 2);
        }
    }
    for stroke in strokes {
        raster::draw_stroke_annotation(&mut crop, stroke, f64::from(x), f64::from(y));
    }
    crop
}

fn save_png(output: &Path, crop: &RgbaImage) -> anyhow::Result<PathBuf> {
    std::fs::create_dir_all(output)?;
    let timestamp = chrono::Local::now().format("%Y-%m-%d-%H%M%S").to_string();
    let (path, mut file) = raster::reserve_screenshot_file(output, &timestamp)?;
    if let Err(error) = crop.write_to(&mut file, image::ImageFormat::Png) {
        drop(file);
        let _ = std::fs::remove_file(&path);
        return Err(error.into());
    }
    drop(file);
    Ok(path)
}

fn copy_to_clipboard(crop: &RgbaImage, color: Option<String>) -> anyhow::Result<()> {
    let mut clipboard = arboard::Clipboard::new()?;
    if let Some(color) = color {
        clipboard.set_text(color)?;
    } else {
        clipboard.set_image(arboard::ImageData {
            width: crop.width() as usize,
            height: crop.height() as usize,
            bytes: Cow::Borrowed(crop.as_raw()),
        })?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgba;

    fn test_frame(width: u32, height: u32, origin: (i32, i32), pixels: Vec<u8>) -> DesktopFrame {
        let image = RgbaImage::from_raw(width, height, pixels).unwrap();
        DesktopFrame {
            origin,
            width,
            height,
            image: Arc::new(RenderImage::new([Frame::new(image)])),
        }
    }

    fn region(x: u32, y: u32, width: u32, height: u32) -> Region {
        Region {
            x,
            y,
            width,
            height,
        }
    }

    #[test]
    fn color_reads_bgra_pixels_and_clamps() {
        // RenderImage bytes are BGRA: #112233 stored as 33 22 11 FF.
        let frame = test_frame(
            2,
            1,
            (-1920, -240),
            vec![0x33, 0x22, 0x11, 0xFF, 0xFF, 0x00, 0x00, 0xFF],
        );
        assert_eq!(frame.color(0, 0), "#112233");
        assert_eq!(frame.color(1, 0), "#0000FF");
        assert_eq!(frame.color(99, 99), "#0000FF");
    }

    #[test]
    fn render_crop_clamps_region_and_swaps_channels() {
        let mut source = Vec::new();
        for y in 0..4u8 {
            for x in 0..4u8 {
                // BGRA
                source.extend_from_slice(&[0x10 + x, 0x20 + y, 0x30, 0xFF]);
            }
        }
        let crop = render_crop(&source, 4, 4, region(3, 3, 10, 10), &[]);
        assert_eq!(crop.dimensions(), (1, 1));
        assert_eq!(
            crop.get_pixel(0, 0),
            &Rgba([0x30, 0x20 + 3, 0x10 + 3, 0xFF])
        );

        let crop = render_crop(&source, 4, 4, region(1, 1, 2, 2), &[]);
        assert_eq!(crop.dimensions(), (2, 2));
        assert_eq!(crop.get_pixel(0, 0), &Rgba([0x30, 0x21, 0x11, 0xFF]));
        assert_eq!(crop.get_pixel(1, 1), &Rgba([0x30, 0x22, 0x12, 0xFF]));

        // Zero width/height still crops one pixel, and out-of-frame clamps.
        let crop = render_crop(&source, 4, 4, region(1, 1, 0, 0), &[]);
        assert_eq!(crop.dimensions(), (1, 1));
        let crop = render_crop(&source, 4, 4, region(99, 99, 5, 5), &[]);
        assert_eq!(crop.dimensions(), (1, 1));
        assert_eq!(crop.get_pixel(0, 0), &Rgba([0x30, 0x23, 0x13, 0xFF]));
    }

    #[test]
    fn render_crop_draws_annotations_in_frame_coordinates() {
        let source = [0, 0, 0, 255].repeat(100 * 100);
        let stroke = StrokeAnnotation {
            points: vec![[20.0, 50.0], [80.0, 50.0]],
            stroke: 4.5,
        };
        let crop = render_crop(&source, 100, 100, region(10, 40, 80, 20), &[stroke]);
        assert_eq!(crop.dimensions(), (80, 20));
        // Frame (50, 50) maps to crop (40, 10).
        assert!(crop.get_pixel(40, 10).0[0] > 200);
        // Clipped to the crop bounds without panicking.
        assert_eq!(crop.get_pixel(0, 0).0, [0, 0, 0, 255]);
    }

    #[test]
    fn save_png_writes_into_output_directory() {
        let dir = tempfile::tempdir().unwrap();
        let crop = RgbaImage::from_pixel(2, 2, Rgba([1, 2, 3, 255]));
        let path = save_png(&dir.path().join("Screenshots"), &crop).unwrap();
        assert!(path.is_file());
        let name = path.file_name().unwrap().to_string_lossy();
        assert!(name.starts_with("Screenshot-"));
        assert!(name.ends_with(".png"));
        let decoded = image::open(&path).unwrap().to_rgba8();
        assert_eq!(decoded.dimensions(), (2, 2));
        assert_eq!(decoded.get_pixel(0, 0), &Rgba([1, 2, 3, 255]));
    }
}

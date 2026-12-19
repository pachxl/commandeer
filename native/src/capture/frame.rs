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
            CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC, HDC, ROP_CODE,
            ReleaseDC, SRCCOPY, SelectObject,
        },
    },
    UI::WindowsAndMessaging::{
        GetSystemMetrics, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN,
        SM_YVIRTUALSCREEN,
    },
};

use super::{Region, StrokeAnnotation, raster};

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

    pub fn save_and_copy(
        &self,
        region: Region,
        strokes: &[StrokeAnnotation],
        color: Option<String>,
        output: &Path,
    ) -> anyhow::Result<PathBuf> {
        let x = region.x.min(self.width - 1);
        let y = region.y.min(self.height - 1);
        let width = region.width.clamp(1, self.width - x);
        let height = region.height.clamp(1, self.height - y);
        let src = self.image.as_bytes(0).expect("capture image frame");
        let mut crop = RgbaImage::new(width, height);
        for (row, pixels) in crop
            .as_mut()
            .chunks_exact_mut(width as usize * 4)
            .enumerate()
        {
            let start = ((row + y as usize) * self.width as usize + x as usize) * 4;
            pixels.copy_from_slice(&src[start..start + pixels.len()]);
            for pixel in pixels.as_chunks_mut::<4>().0 {
                pixel.swap(0, 2);
            }
        }
        for stroke in strokes {
            raster::draw_stroke_annotation(&mut crop, stroke, f64::from(x), f64::from(y));
        }
        std::fs::create_dir_all(output)?;
        let timestamp = chrono::Local::now().format("%Y-%m-%d-%H%M%S").to_string();
        let (path, mut file) = raster::reserve_screenshot_file(output, &timestamp)?;
        let result = crop
            .write_to(&mut file, image::ImageFormat::Png)
            .map_err(anyhow::Error::from)
            .and_then(|()| {
                let mut clipboard = arboard::Clipboard::new()?;
                if let Some(color) = color {
                    clipboard.set_text(color)?;
                } else {
                    clipboard.set_image(arboard::ImageData {
                        width: width as usize,
                        height: height as usize,
                        bytes: Cow::Borrowed(crop.as_raw()),
                    })?;
                }
                Ok(())
            });
        drop(file);
        if let Err(error) = result {
            let _ = std::fs::remove_file(&path);
            return Err(error);
        }
        Ok(path)
    }
}

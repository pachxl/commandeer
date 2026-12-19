//! Shell icons for file-search results. Icons are resolved lazily and cached
//! per extension/path so repeat lookups are free.
//!
//! Ported from `src-tauri/src/commands/icons.rs` (Windows backend) and the
//! `path_icon` dispatch from `commands/search.rs`. The reference representative
//! reuse rules are preserved:
//! - ordinary files share a cache entry per lowercased extension;
//! - folders share one `\0folder` cache entry;
//! - `.exe`, `.lnk` and `shell:` items cache per path (`.lnk` resolves its icon
//!   source first, then calls the shell without `SHGFI_USEFILEATTRIBUTES`);
//! - the current executable returns the embedded app icon without consulting
//!   the shell;
//! - negative (`None`) results are cached too.
//!
//! The Windows shell backend is a [`NativeIconResolver`] so tests can assert
//! the reuse rules through an injected recorder without touching the desktop.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use crate::util::base64_encode;

/// Native shell icon operations. The production implementation is
/// [`WindowsIconResolver`]; fixtures inject a deterministic recorder.
pub trait NativeIconResolver: Send + Sync {
    /// Shell icon for a path. `use_file_attributes` maps to
    /// `SHGFI_USEFILEATTRIBUTES` (true for generic extension/folder lookups).
    fn shell_icon(&self, path: &str, is_dir: bool, use_file_attributes: bool) -> Option<String>;

    /// Shell icon for a parsing name such as `shell:AppsFolder\<id>`.
    fn shell_item_icon(&self, parse_path: &str) -> Option<String>;

    /// Resolve a `.lnk` shortcut's icon source (icon location or target path).
    fn resolve_lnk_icon_source(&self, path: &str) -> Option<String>;
}

/// Production Windows resolver backed by `SHGetFileInfoW`,
/// `IShellItemImageFactory` and `IShellLinkW`.
pub struct WindowsIconResolver;

impl NativeIconResolver for WindowsIconResolver {
    fn shell_icon(&self, path: &str, is_dir: bool, use_file_attributes: bool) -> Option<String> {
        #[cfg(target_os = "windows")]
        {
            win::shell_icon(path, is_dir, use_file_attributes)
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = (path, is_dir, use_file_attributes);
            None
        }
    }

    fn shell_item_icon(&self, parse_path: &str) -> Option<String> {
        #[cfg(target_os = "windows")]
        {
            win::shell_item_icon(parse_path)
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = parse_path;
            None
        }
    }

    fn resolve_lnk_icon_source(&self, path: &str) -> Option<String> {
        #[cfg(target_os = "windows")]
        {
            win::resolve_lnk_icon_source(path)
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = path;
            None
        }
    }
}

/// Compare a requested path with the current executable, canonicalizing both
/// when possible (matching the reference `is_current_executable`).
pub fn is_current_executable(path: &str, current_exe: Option<&Path>) -> bool {
    let Some(current) = current_exe else {
        return false;
    };
    let requested = std::fs::canonicalize(path).unwrap_or_else(|_| PathBuf::from(path));
    let current = std::fs::canonicalize(current).unwrap_or_else(|_| current.to_path_buf());
    requested == current
}

/// Data URL helper for the embedded application PNG icon.
pub fn png_data_url(png: &[u8]) -> String {
    format!("data:image/png;base64,{}", base64_encode(png))
}

/// Lazy shell icon service with per-instance caches. Hold one instance in
/// application state and call it from workers; shared access is synchronized
/// internally with `RwLock` caches.
pub struct IconService {
    resolver: Arc<dyn NativeIconResolver>,
    current_exe: Option<PathBuf>,
    embedded_app_icon: Option<String>,
    /// Keyed by lowercased extension or `\0folder`.
    path_cache: RwLock<HashMap<String, Option<String>>>,
    /// Keyed by lowercased full path for `.exe`, `.lnk` and `shell:` items.
    file_cache: RwLock<HashMap<String, Option<String>>>,
}

impl IconService {
    /// Production constructor. Pass the current executable and embedded app
    /// icon PNG bytes (`include_bytes!` from the application composition root).
    pub fn windows(current_exe: Option<PathBuf>, embedded_app_icon_png: Option<&[u8]>) -> Self {
        Self::with_resolver(
            Arc::new(WindowsIconResolver),
            current_exe,
            embedded_app_icon_png,
        )
    }

    /// Constructor with an injected resolver (fixtures/tests).
    pub fn with_resolver(
        resolver: Arc<dyn NativeIconResolver>,
        current_exe: Option<PathBuf>,
        embedded_app_icon_png: Option<&[u8]>,
    ) -> Self {
        Self {
            resolver,
            current_exe,
            embedded_app_icon: embedded_app_icon_png.map(png_data_url),
            path_cache: RwLock::new(HashMap::new()),
            file_cache: RwLock::new(HashMap::new()),
        }
    }

    /// Equivalent of the reference `path_icon` command: current process icon
    /// shortcut, then `shell:` items, `.exe`/`.lnk` files, and ordinary paths.
    pub fn path_icon(&self, path: &str) -> Option<String> {
        if is_current_executable(path, self.current_exe.as_deref()) {
            return self.embedded_app_icon.clone();
        }
        let lower = path.to_lowercase();
        if lower.starts_with("shell:") {
            self.icon_for_shell_item(path)
        } else if lower.ends_with(".exe") || lower.ends_with(".lnk") {
            self.icon_for_file(path)
        } else {
            self.icon_for_path(path)
        }
    }

    /// Data-URL icon for a path, or None if the shell has nothing for it.
    /// Uses file extension attributes for fast lookup; best for generic files.
    /// Folders and ordinary files share a representative cache entry keyed by
    /// `\0folder` or the lowercased extension.
    pub fn icon_for_path(&self, path: &str) -> Option<String> {
        let p = Path::new(path);
        let is_dir = p.is_dir();
        let key = if is_dir {
            "\u{0}folder".to_string()
        } else {
            p.extension()
                .and_then(|e| e.to_str())
                .map(|e| e.to_lowercase())
                .unwrap_or_default()
        };
        if let Ok(guard) = self.path_cache.read()
            && let Some(hit) = guard.get(&key)
        {
            return hit.clone();
        }
        let icon = self.resolver.shell_icon(path, is_dir, true);
        if let Ok(mut guard) = self.path_cache.write() {
            guard.insert(key, icon.clone());
        }
        icon
    }

    /// Data-URL icon for a specific file path, resolving shortcuts and app
    /// icons. Cached per path; slower than `icon_for_path` but accurate for
    /// shortcuts.
    pub fn icon_for_file(&self, path: &str) -> Option<String> {
        let key = path.to_lowercase();
        if let Ok(guard) = self.file_cache.read()
            && let Some(hit) = guard.get(&key)
        {
            return hit.clone();
        }
        let resolved = if key.ends_with(".lnk") {
            self.resolver
                .resolve_lnk_icon_source(path)
                .unwrap_or_else(|| path.to_string())
        } else {
            path.to_string()
        };
        let icon = self
            .resolver
            .shell_icon(&resolved, Path::new(&resolved).is_dir(), false);
        if let Ok(mut guard) = self.file_cache.write() {
            guard.insert(key, icon.clone());
        }
        icon
    }

    /// Data-URL icon for a shell parsing name (e.g. "shell:AppsFolder\\<id>").
    /// Shares the per-path file cache with `icon_for_file`.
    pub fn icon_for_shell_item(&self, parse_path: &str) -> Option<String> {
        let key = parse_path.to_lowercase();
        if let Ok(guard) = self.file_cache.read()
            && let Some(hit) = guard.get(&key)
        {
            return hit.clone();
        }
        let icon = self.resolver.shell_item_icon(parse_path);
        if let Ok(mut guard) = self.file_cache.write() {
            guard.insert(key, icon.clone());
        }
        icon
    }
}

// ── Windows backend ──────────────────────────────────────────────────────────

#[cfg(target_os = "windows")]
mod win {
    use windows::Win32::Foundation::SIZE;
    use windows::Win32::Graphics::Gdi::{
        BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, DeleteObject, GetDC,
        GetDIBits, GetObjectW, HGDIOBJ, ReleaseDC,
    };
    use windows::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, STGM,
    };
    use windows::Win32::UI::Shell::{
        IShellItem, IShellItemImageFactory, IShellLinkW, SHCreateItemFromParsingName, SHFILEINFOW,
        SHGFI_ICON, SHGFI_LARGEICON, SHGFI_USEFILEATTRIBUTES, SHGetFileInfoW, SIIGBF_ICONONLY,
        ShellLink,
    };
    use windows::Win32::UI::WindowsAndMessaging::{DestroyIcon, GetIconInfo, ICONINFO};
    use windows::core::{Interface, PCWSTR};

    use super::encode_png;

    pub fn shell_item_icon(parse_path: &str) -> Option<String> {
        let wide: Vec<u16> = parse_path
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let item: IShellItem = SHCreateItemFromParsingName(PCWSTR(wide.as_ptr()), None).ok()?;
            let factory: IShellItemImageFactory = item.cast().ok()?;
            let hbm = factory
                .GetImage(SIZE { cx: 32, cy: 32 }, SIIGBF_ICONONLY)
                .ok()?;
            let png = hbitmap_to_png(hbm);
            let _ = DeleteObject(HGDIOBJ(hbm.0));
            png.map(|bytes| super::png_data_url(&bytes))
        }
    }

    pub fn resolve_lnk_icon_source(path: &str) -> Option<String> {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let shell_link: IShellLinkW =
                CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
            let persist_file: windows::Win32::System::Com::IPersistFile = shell_link.cast().ok()?;
            let wide: Vec<u16> = path
                .replace('/', "\\")
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();
            persist_file.Load(PCWSTR(wide.as_ptr()), STGM(0)).ok()?;

            let mut icon_path = [0u16; 260];
            let mut icon_index = 0i32;
            if shell_link
                .GetIconLocation(&mut icon_path, &mut icon_index)
                .is_ok()
            {
                let len = icon_path
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(icon_path.len());
                let icon = String::from_utf16_lossy(&icon_path[..len]);
                if !icon.is_empty() {
                    return Some(icon);
                }
            }

            let mut target = [0u16; 260];
            shell_link
                .GetPath(&mut target, std::ptr::null_mut(), 0)
                .ok()?;
            let len = target.iter().position(|&c| c == 0).unwrap_or(target.len());
            let resolved = String::from_utf16_lossy(&target[..len]);
            if resolved.is_empty() {
                None
            } else {
                Some(resolved)
            }
        }
    }

    pub fn shell_icon(path: &str, is_dir: bool, use_file_attributes: bool) -> Option<String> {
        use windows::Win32::Storage::FileSystem::{
            FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL,
        };

        let wide: Vec<u16> = path
            .replace('/', "\\")
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let attrs = if is_dir {
            FILE_ATTRIBUTE_DIRECTORY
        } else {
            FILE_ATTRIBUTE_NORMAL
        };

        unsafe {
            let mut info = SHFILEINFOW::default();
            let mut flags = SHGFI_ICON | SHGFI_LARGEICON;
            if use_file_attributes {
                flags |= SHGFI_USEFILEATTRIBUTES;
            }
            let ok = SHGetFileInfoW(
                PCWSTR(wide.as_ptr()),
                attrs,
                Some(&mut info),
                std::mem::size_of::<SHFILEINFOW>() as u32,
                flags,
            );
            if ok == 0 || info.hIcon.is_invalid() {
                return None;
            }
            let png = hicon_to_png(info.hIcon);
            let _ = DestroyIcon(info.hIcon);
            png.map(|bytes| super::png_data_url(&bytes))
        }
    }

    unsafe fn hicon_to_png(
        hicon: windows::Win32::UI::WindowsAndMessaging::HICON,
    ) -> Option<Vec<u8>> {
        unsafe {
            let mut info = ICONINFO::default();
            GetIconInfo(hicon, &mut info).ok()?;

            let mut bm = BITMAP::default();
            let has_color = !info.hbmColor.is_invalid();
            let src = if has_color {
                info.hbmColor
            } else {
                info.hbmMask
            };
            let got = GetObjectW(
                HGDIOBJ(src.0),
                std::mem::size_of::<BITMAP>() as i32,
                Some(&mut bm as *mut _ as *mut _),
            );
            let (width, height) = (bm.bmWidth, bm.bmHeight);

            let mut result = None;
            if got != 0 && has_color && width > 0 && height > 0 && width <= 256 && height <= 256 {
                let hdc = GetDC(None);
                let header = BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: width,
                    biHeight: -height,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                };
                let count = (width * height) as usize;
                let mut bgra = vec![0u8; count * 4];

                let mut bmi = BITMAPINFO {
                    bmiHeader: header,
                    ..Default::default()
                };
                let lines = GetDIBits(
                    hdc,
                    info.hbmColor,
                    0,
                    height as u32,
                    Some(bgra.as_mut_ptr() as *mut _),
                    &mut bmi,
                    DIB_RGB_COLORS,
                );
                if lines != 0 {
                    if bgra.as_chunks::<4>().0.iter().all(|px| px[3] == 0) {
                        let mut mask = vec![0u8; count * 4];
                        let mut mask_bmi = BITMAPINFO {
                            bmiHeader: header,
                            ..Default::default()
                        };
                        let mask_ok = !info.hbmMask.is_invalid()
                            && GetDIBits(
                                hdc,
                                info.hbmMask,
                                0,
                                height as u32,
                                Some(mask.as_mut_ptr() as *mut _),
                                &mut mask_bmi,
                                DIB_RGB_COLORS,
                            ) != 0;
                        for (i, px) in bgra.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                            px[3] = if mask_ok && mask[i * 4] != 0 { 0 } else { 255 };
                        }
                    }
                    let mut rgba = Vec::with_capacity(count * 4);
                    for px in bgra.as_chunks::<4>().0 {
                        rgba.extend_from_slice(&[px[2], px[1], px[0], px[3]]);
                    }
                    result = Some(encode_png(width as u32, height as u32, &rgba));
                }
                ReleaseDC(None, hdc);
            }

            if !info.hbmColor.is_invalid() {
                let _ = DeleteObject(HGDIOBJ(info.hbmColor.0));
            }
            if !info.hbmMask.is_invalid() {
                let _ = DeleteObject(HGDIOBJ(info.hbmMask.0));
            }
            result
        }
    }

    unsafe fn hbitmap_to_png(hbm: windows::Win32::Graphics::Gdi::HBITMAP) -> Option<Vec<u8>> {
        unsafe {
            let mut bm = BITMAP::default();
            let got = GetObjectW(
                HGDIOBJ(hbm.0),
                std::mem::size_of::<BITMAP>() as i32,
                Some(&mut bm as *mut _ as *mut _),
            );
            let (width, height) = (bm.bmWidth, bm.bmHeight);
            if got == 0 || width <= 0 || height <= 0 || width > 256 || height > 256 {
                return None;
            }

            let hdc = GetDC(None);
            let header = BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                biHeight: -height,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            };
            let count = (width * height) as usize;
            let mut bgra = vec![0u8; count * 4];
            let mut bmi = BITMAPINFO {
                bmiHeader: header,
                ..Default::default()
            };
            let lines = GetDIBits(
                hdc,
                hbm,
                0,
                height as u32,
                Some(bgra.as_mut_ptr() as *mut _),
                &mut bmi,
                DIB_RGB_COLORS,
            );
            ReleaseDC(None, hdc);
            if lines == 0 {
                return None;
            }

            if bgra.as_chunks::<4>().0.iter().all(|px| px[3] == 0) {
                for px in bgra.as_chunks_mut::<4>().0 {
                    px[3] = 255;
                }
            }
            let mut rgba = Vec::with_capacity(count * 4);
            for px in bgra.as_chunks::<4>().0 {
                rgba.extend_from_slice(&[px[2], px[1], px[0], px[3]]);
            }
            Some(encode_png(width as u32, height as u32, &rgba))
        }
    }
}

// ── Minimal PNG writer (RGBA8, uncompressed deflate) ─────────────────────────

#[cfg(target_os = "windows")]
fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &byte in data {
        crc ^= byte as u32;
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

#[cfg(target_os = "windows")]
fn adler32(data: &[u8]) -> u32 {
    let (mut a, mut b) = (1u32, 0u32);
    for &byte in data {
        a = (a + byte as u32) % 65521;
        b = (b + a) % 65521;
    }
    (b << 16) | a
}

#[cfg(target_os = "windows")]
fn png_chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    let start = out.len();
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let crc = crc32(&out[start..]);
    out.extend_from_slice(&crc.to_be_bytes());
}

#[cfg(target_os = "windows")]
fn encode_png(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
    let stride = width as usize * 4;
    let mut raw = Vec::with_capacity((stride + 1) * height as usize);
    for row in rgba.chunks(stride) {
        raw.push(0);
        raw.extend_from_slice(row);
    }

    let mut z = vec![0x78, 0x01];
    let blocks: Vec<&[u8]> = raw.chunks(0xFFFF).collect();
    for (i, block) in blocks.iter().enumerate() {
        z.push(if i == blocks.len() - 1 { 1 } else { 0 });
        let len = block.len() as u16;
        z.extend_from_slice(&len.to_le_bytes());
        z.extend_from_slice(&(!len).to_le_bytes());
        z.extend_from_slice(block);
    }
    z.extend_from_slice(&adler32(&raw).to_be_bytes());

    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]); // 8-bit RGBA

    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    png_chunk(&mut out, b"IHDR", &ihdr);
    png_chunk(&mut out, b"IDAT", &z);
    png_chunk(&mut out, b"IEND", &[]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    struct RecordingResolver {
        shell_calls: Mutex<Vec<(String, bool, bool)>>,
        item_calls: Mutex<Vec<String>>,
        lnk_calls: Mutex<Vec<String>>,
        lnk_source: Option<String>,
        icon: Option<String>,
    }

    impl RecordingResolver {
        fn new(icon: Option<&str>) -> Arc<Self> {
            Arc::new(Self {
                shell_calls: Mutex::new(Vec::new()),
                item_calls: Mutex::new(Vec::new()),
                lnk_calls: Mutex::new(Vec::new()),
                lnk_source: None,
                icon: icon.map(|s| s.to_string()),
            })
        }

        fn with_lnk_source(icon: Option<&str>, source: &str) -> Arc<Self> {
            Arc::new(Self {
                shell_calls: Mutex::new(Vec::new()),
                item_calls: Mutex::new(Vec::new()),
                lnk_calls: Mutex::new(Vec::new()),
                lnk_source: Some(source.to_string()),
                icon: icon.map(|s| s.to_string()),
            })
        }
    }

    impl NativeIconResolver for RecordingResolver {
        fn shell_icon(
            &self,
            path: &str,
            is_dir: bool,
            use_file_attributes: bool,
        ) -> Option<String> {
            self.shell_calls
                .lock()
                .unwrap()
                .push((path.to_string(), is_dir, use_file_attributes));
            self.icon.clone()
        }

        fn shell_item_icon(&self, parse_path: &str) -> Option<String> {
            self.item_calls.lock().unwrap().push(parse_path.to_string());
            self.icon.clone()
        }

        fn resolve_lnk_icon_source(&self, path: &str) -> Option<String> {
            self.lnk_calls.lock().unwrap().push(path.to_string());
            self.lnk_source.clone()
        }
    }

    fn service(resolver: Arc<RecordingResolver>) -> IconService {
        IconService::with_resolver(resolver, None, None)
    }

    #[test]
    fn ordinary_files_reuse_one_representative_per_extension() {
        let resolver = RecordingResolver::new(Some("data:image/png;base64,dHh0"));
        let icons = service(Arc::clone(&resolver));

        let first = icons.icon_for_path("C:/fixture/a.txt");
        let second = icons.icon_for_path("C:/fixture/b.TXT");
        let third = icons.icon_for_path("C:/fixture/c.rs");

        assert_eq!(first, second);
        assert_eq!(third, first);
        let calls = resolver.shell_calls.lock().unwrap();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0], ("C:/fixture/a.txt".to_string(), false, true));
        assert_eq!(calls[1], ("C:/fixture/c.rs".to_string(), false, true));
    }

    #[test]
    fn folders_share_one_representative_slot() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a");
        let b = dir.path().join("b");
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();

        let resolver = RecordingResolver::new(Some("data:image/png;base64,Zm9sZGVy"));
        let icons = service(Arc::clone(&resolver));
        let first = icons.icon_for_path(&a.to_string_lossy());
        let second = icons.icon_for_path(&b.to_string_lossy());

        assert_eq!(first, second);
        let calls = resolver.shell_calls.lock().unwrap();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].0, a.to_string_lossy());
        assert!(calls[0].1, "folder flagged as directory");
        assert!(calls[0].2, "folder lookup uses SHGFI_USEFILEATTRIBUTES");
    }

    #[test]
    fn path_icon_keys_exe_lnk_and_shell_items_per_path() {
        let resolver = RecordingResolver::with_lnk_source(
            Some("data:image/png;base64,aWNvbg=="),
            "C:/fixture/target.exe",
        );
        let icons = service(Arc::clone(&resolver));

        let exe_one = icons.path_icon("C:/fixture/one.exe");
        let exe_two = icons.path_icon("C:/fixture/two.exe");
        assert!(exe_one.is_some());
        assert_eq!(exe_one, exe_two);
        // Different .exe paths as well as case-variant repeats.
        assert!(icons.path_icon("C:/fixture/ONE.EXE").is_some());

        let lnk = icons.path_icon("C:/fixture/link.lnk");
        assert!(lnk.is_some());
        assert!(icons.path_icon("C:/fixture/LINK.LNK").is_some());
        assert!(icons.path_icon("C:/fixture/other.lnk").is_some());

        // shell: items use their own per-path cache entries.
        assert!(icons.path_icon("shell:AppsFolder\\app1").is_some());
        assert!(icons.path_icon("shell:appsfolder\\APP1").is_some());
        assert!(icons.path_icon("shell:AppsFolder\\app2").is_some());

        let shell_calls = resolver.shell_calls.lock().unwrap();
        assert_eq!(shell_calls.len(), 4);
        assert_eq!(
            shell_calls[0],
            ("C:/fixture/one.exe".to_string(), false, false)
        );
        assert_eq!(
            shell_calls[1],
            ("C:/fixture/two.exe".to_string(), false, false)
        );
        // .lnk resolves to its source and calls the shell without file attrs.
        assert_eq!(
            shell_calls[2],
            ("C:/fixture/target.exe".to_string(), false, false)
        );
        assert_eq!(
            shell_calls[3],
            ("C:/fixture/target.exe".to_string(), false, false)
        );
        assert_eq!(
            resolver.lnk_calls.lock().unwrap().as_slice(),
            &[
                "C:/fixture/link.lnk".to_string(),
                "C:/fixture/other.lnk".to_string()
            ]
        );
        // app1 + APP1 cached once; app2 separate.
        assert_eq!(
            resolver.item_calls.lock().unwrap().as_slice(),
            &[
                "shell:AppsFolder\\app1".to_string(),
                "shell:AppsFolder\\app2".to_string()
            ]
        );
    }

    #[test]
    fn current_executable_uses_embedded_icon_without_shell_lookup() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("commandeer.exe");
        std::fs::write(&exe, b"fixture").unwrap();
        let resolver = RecordingResolver::new(Some("data:image/png;base64,c2hlbGw="));
        let icons =
            IconService::with_resolver(resolver.clone(), Some(exe.clone()), Some(b"fake-png"));

        assert!(is_current_executable(&exe.to_string_lossy(), Some(&exe)));
        let expected = format!(
            "data:image/png;base64,{}",
            crate::util::base64_encode(b"fake-png")
        );
        assert_eq!(icons.path_icon(&exe.to_string_lossy()), Some(expected));
        assert!(resolver.shell_calls.lock().unwrap().is_empty());
        assert!(resolver.item_calls.lock().unwrap().is_empty());
    }

    #[test]
    fn negative_results_are_cached() {
        let resolver = RecordingResolver::new(None);
        let icons = service(Arc::clone(&resolver));
        assert!(icons.icon_for_path("C:/fixture/unknown.bin").is_none());
        assert!(icons.icon_for_path("C:/fixture/second.bin").is_none());
        assert_eq!(resolver.shell_calls.lock().unwrap().len(), 1);
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn png_writer_emits_rgba_png() {
        let png = encode_png(1, 1, &[255, 0, 0, 255]);
        assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
        assert!(png.windows(4).any(|window| window == b"IHDR"));
        assert!(png.windows(4).any(|window| window == b"IEND"));
        assert_eq!(crc32(b"IEND"), 0xAE42_6082);
    }
}

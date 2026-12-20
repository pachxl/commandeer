//! File search in the active file-manager folder: resolve which folder was
//! open in the File Explorer window that had focus before the palette was
//! shown, and list a folder's contents recursively for the palette to filter
//! client-side.
//!
//! Ported from `src-tauri/src/commands/explorer.rs` (Windows behavior). The
//! foreground HWND is passed as an integer at the native boundary; the Tauri
//! global foreground state is supplied by the caller. Tests inject synthetic
//! locations and folder fixtures without touching the desktop.

use serde::{Deserialize, Serialize};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileEntry {
    pub name: String,
    pub path: String,
    /// Path relative to the searched folder (used for display + matching)
    pub rel: String,
    pub is_dir: bool,
}

/// Turn an Explorer LocationURL (`file:///C:/Users/...`, percent-encoded
/// UTF-8) into a Windows path. Virtual locations (This PC, Recycle Bin, ...)
/// have non-file URLs and yield None.
#[cfg(target_os = "windows")]
pub fn decode_file_url(url: &str) -> Option<String> {
    let rest = url.strip_prefix("file://")?;

    let bytes = rest.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).ok()?;
            decoded.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            decoded.push(bytes[i]);
            i += 1;
        }
    }
    let s = String::from_utf8(decoded).ok()?;

    // file:///C:/dir -> "/C:/dir" (strip the slash); file://server/share stays
    // host-first and becomes a UNC path.
    let path = if let Some(local) = s.strip_prefix('/') {
        local.replace('/', "\\")
    } else {
        format!("\\\\{}", s.replace('/', "\\"))
    };
    if path.is_empty() { None } else { Some(path) }
}

/// Find the Explorer window whose HWND matches `target` and return its
/// current folder path.
#[cfg(target_os = "windows")]
pub fn location_for_hwnd(target: isize) -> Option<String> {
    use windows::Win32::System::Com::{
        CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
    };
    use windows::Win32::System::Variant::{VARIANT, VARIANT_0_0, VT_I4};
    use windows::Win32::UI::Shell::{IShellWindows, IWebBrowser2, ShellWindows};
    use windows::core::Interface;

    fn variant_i32(value: i32) -> VARIANT {
        use windows::Win32::System::Variant::VARIANT_0_0_0;

        let inner = VARIANT_0_0 {
            vt: VT_I4,
            Anonymous: VARIANT_0_0_0 { lVal: value },
            ..Default::default()
        };
        let mut variant = VARIANT::default();
        variant.Anonymous.Anonymous = std::mem::ManuallyDrop::new(inner);
        variant
    }

    unsafe {
        // May return S_FALSE if the thread is already initialized; harmless.
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let shell: IShellWindows = CoCreateInstance(&ShellWindows, None, CLSCTX_ALL).ok()?;
        let count = shell.Count().unwrap_or(0);
        for i in 0..count {
            let Ok(disp) = shell.Item(&variant_i32(i)) else {
                continue;
            };
            let Ok(browser) = disp.cast::<IWebBrowser2>() else {
                continue;
            };
            let Ok(hwnd) = browser.HWND() else { continue };
            if hwnd.0 != target {
                continue;
            }
            let url = browser.LocationURL().ok()?;
            return decode_file_url(&url.to_string());
        }
        None
    }
}

/// Resolver used by [`ExplorerSession::capture_hwnd`]. Tests inject a
/// deterministic resolver through [`ExplorerSession::capture_with`].
pub type LocationResolver = Arc<dyn Fn(isize) -> Option<String> + Send + Sync>;

fn default_location_resolver() -> LocationResolver {
    #[cfg(target_os = "windows")]
    {
        Arc::new(location_for_hwnd)
    }
    #[cfg(not(target_os = "windows"))]
    {
        Arc::new(|_| None)
    }
}

#[derive(Default)]
struct ExplorerState {
    generation: u64,
    location: Option<String>,
}

/// Per-session foreground Explorer snapshot. `capture_*` clears the snapshot
/// synchronously — so readers can never see a stale folder from the previous
/// palette show — then resolves the new folder on a worker thread. Each clear
/// and capture advances a generation so a slower worker from an earlier
/// session can never overwrite the current folder.
#[derive(Clone, Default)]
pub struct ExplorerSession {
    state: Arc<Mutex<ExplorerState>>,
}

impl ExplorerSession {
    pub fn new() -> Self {
        Self::default()
    }

    /// Folder open in the File Explorer window that was focused when the
    /// palette was shown. Instant: returns the snapshot taken at show time.
    pub fn location(&self) -> Option<String> {
        self.state.lock().unwrap().location.clone()
    }

    /// Clear the snapshot synchronously and invalidate any in-flight capture.
    pub fn clear(&self) {
        let mut state = self.state.lock().unwrap();
        state.generation = state.generation.wrapping_add(1);
        state.location = None;
    }

    /// Called right before the palette is shown with the captured foreground
    /// HWND integer (`0` when nothing was captured). Resolves the Explorer
    /// location on a worker thread using the native COM enumeration.
    pub fn capture_hwnd(&self, hwnd: isize) {
        let _ = self.capture_with(hwnd, default_location_resolver());
    }

    /// Deterministic variant of [`Self::capture_hwnd`] taking an injected
    /// resolver. Returns the worker handle when a worker was spawned.
    pub fn capture_with(&self, hwnd: isize, resolver: LocationResolver) -> Option<JoinHandle<()>> {
        let generation = {
            let mut state = self.state.lock().unwrap();
            state.generation = state.generation.wrapping_add(1);
            state.location = None;
            state.generation
        };
        if hwnd == 0 {
            return None;
        }
        let state = Arc::clone(&self.state);
        Some(std::thread::spawn(move || {
            let loc = resolver(hwnd);
            let mut state = state.lock().unwrap();
            if state.generation == generation {
                state.location = loc;
            }
        }))
    }
}

/// Dependency/VCS/cache directories that are never worth searching. Pruned at
/// descent time so the walker skips the whole subtree.
const SKIP_DIRS: &[&str] = &[
    "node_modules",
    ".git",
    ".svn",
    ".hg",
    "__pycache__",
    ".venv",
    "venv",
    ".tox",
    ".mypy_cache",
    ".pytest_cache",
    ".ruff_cache",
    "bower_components",
    ".pnpm-store",
    ".yarn",
    "vendor",
    "Pods",
    ".gradle",
    ".m2",
    ".nuget",
    ".cargo",
    ".terraform",
    ".bundle",
    // Home-dir walks on Linux (@search falls back to ~) would otherwise burn
    // most of the entry cap inside caches.
    ".cache",
];

fn is_skipped_dir(name: &std::ffi::OsStr) -> bool {
    let name = name.to_string_lossy();
    SKIP_DIRS.iter().any(|s| name.eq_ignore_ascii_case(s))
}

/// Recursively list everything under `path`, capped at `max` entries.
/// Breadth-first, one level at a time with the directory reads of each level
/// parallelized (rayon) — so when the cap is hit, it's always the deepest
/// entries that are cut, never shallow ones (a depth-first walk could burn
/// the whole budget inside one big early subtree and miss shallow files).
/// Symlinks/junctions are not descended into.
pub fn list_files_recursive(path: &str, max: usize) -> Result<Vec<FileEntry>, String> {
    use rayon::prelude::*;

    let root = std::path::PathBuf::from(path);
    if !root.is_dir() {
        return Err(format!("Not a folder: {path}"));
    }

    let mut out: Vec<FileEntry> = Vec::new();
    let mut level: Vec<std::path::PathBuf> = vec![root.clone()];

    while !level.is_empty() && out.len() < max {
        let mut entries: Vec<(std::path::PathBuf, String, bool)> = level
            .par_iter()
            .flat_map_iter(|dir| {
                let mut found = Vec::new();
                if let Ok(rd) = std::fs::read_dir(dir) {
                    for e in rd.flatten() {
                        let Ok(ft) = e.file_type() else { continue };
                        // Junctions/symlinks report is_symlink; skip to avoid cycles
                        if ft.is_symlink() {
                            continue;
                        }
                        if ft.is_dir() && is_skipped_dir(&e.file_name()) {
                            continue;
                        }
                        found.push((
                            e.path(),
                            e.file_name().to_string_lossy().into_owned(),
                            ft.is_dir(),
                        ));
                    }
                }
                found
            })
            .collect();
        entries.sort_by(|a, b| a.0.cmp(&b.0));

        level = Vec::new();
        for (p, name, is_dir) in entries {
            if out.len() >= max {
                break;
            }
            let rel = p
                .strip_prefix(&root)
                .map(|r| r.to_string_lossy().into_owned())
                .unwrap_or_default();
            out.push(FileEntry {
                name,
                path: p.to_string_lossy().into_owned(),
                rel,
                is_dir,
            });
            if is_dir {
                level.push(p);
            }
        }
    }

    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::Path;
    use std::sync::mpsc;

    #[cfg(target_os = "windows")]
    #[test]
    fn decode_file_url_handles_local_percent_encoded_and_unc() {
        assert_eq!(
            decode_file_url("file:///C:/Users/My%20Name/Desktop"),
            Some(r"C:\Users\My Name\Desktop".to_string())
        );
        assert_eq!(
            decode_file_url("file://server/share/folder"),
            Some(r"\\server\share\folder".to_string())
        );
        assert_eq!(decode_file_url("file:///"), None);
        assert_eq!(decode_file_url("shell:MyComputerFolder"), None);
        assert_eq!(decode_file_url("http://example.test/"), None);
    }

    #[test]
    fn capture_clears_synchronously_then_resolves_on_worker() {
        let session = ExplorerSession::new();
        let handle = session
            .capture_with(123, Arc::new(|hwnd| Some(format!("C:\\first-{hwnd}"))))
            .unwrap();
        handle.join().unwrap();
        assert_eq!(session.location().as_deref(), Some("C:\\first-123"));

        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let release_rx = Mutex::new(release_rx);
        let handle = session
            .capture_with(
                456,
                Arc::new(move |hwnd| {
                    started_tx.send(hwnd).unwrap();
                    let _ = release_rx.lock().unwrap().recv();
                    Some(format!("C:\\second-{hwnd}"))
                }),
            )
            .unwrap();

        assert_eq!(started_rx.recv().unwrap(), 456);
        // The previous snapshot is gone as soon as capture starts, before the
        // worker resolves the new folder.
        assert_eq!(session.location(), None);
        release_tx.send(()).unwrap();
        handle.join().unwrap();
        assert_eq!(session.location().as_deref(), Some("C:\\second-456"));
    }

    #[test]
    fn stale_capture_generation_cannot_overwrite_newer_folder() {
        let session = ExplorerSession::new();
        let (a_started_tx, a_started_rx) = mpsc::channel();
        let (a_release_tx, a_release_rx) = mpsc::channel::<()>();
        let a_release_rx = Mutex::new(a_release_rx);
        let handle_a = session
            .capture_with(
                111,
                Arc::new(move |_| {
                    a_started_tx.send(()).unwrap();
                    let _ = a_release_rx.lock().unwrap().recv();
                    Some("C:\\from-a".to_string())
                }),
            )
            .unwrap();
        a_started_rx.recv().unwrap();

        // A new session clears the old snapshot and resolves a newer folder
        // while the earlier worker is still blocked.
        session.clear();
        let handle_b = session
            .capture_with(222, Arc::new(|_| Some("C:\\from-b".to_string())))
            .unwrap();
        handle_b.join().unwrap();
        assert_eq!(session.location().as_deref(), Some("C:\\from-b"));

        // The earlier worker finishes last and must not publish over B.
        a_release_tx.send(()).unwrap();
        handle_a.join().unwrap();
        assert_eq!(session.location().as_deref(), Some("C:\\from-b"));
    }

    #[test]
    fn zero_hwnd_clears_and_spawns_no_worker() {
        let session = ExplorerSession::new();
        let handle = session
            .capture_with(1, Arc::new(|_| Some("C:\\seed".to_string())))
            .unwrap();
        handle.join().unwrap();
        assert_eq!(session.location().as_deref(), Some("C:\\seed"));

        let called = Arc::new(Mutex::new(false));
        let called_clone = Arc::clone(&called);
        let handle = session.capture_with(
            0,
            Arc::new(move |_| {
                *called_clone.lock().unwrap() = true;
                Some("C:\\should-not-run".to_string())
            }),
        );
        assert!(handle.is_none());
        assert!(session.location().is_none());
        assert!(!*called.lock().unwrap());
    }

    fn write_file(path: &Path, content: &[u8]) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }

    #[test]
    fn list_files_recursive_is_breadth_first_sorted_and_skips_caches() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        write_file(&root.join("keep.txt"), b"keep");
        write_file(&root.join("sub/deep.txt"), b"deep");
        write_file(&root.join("zz.txt"), b"zz");
        write_file(&root.join("node_modules/pkg/index.js"), b"skip");
        write_file(&root.join(".git/config"), b"skip");
        write_file(&root.join("vendor/lib.rs"), b"skip");

        let entries = list_files_recursive(&root.to_string_lossy(), 100).unwrap();
        let names: Vec<&str> = entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec!["keep.txt", "sub", "zz.txt", "deep.txt"]);

        let sub = entries.iter().find(|e| e.name == "sub").unwrap();
        assert!(sub.is_dir);
        assert_eq!(sub.rel, "sub");
        let deep = entries.iter().find(|e| e.name == "deep.txt").unwrap();
        assert!(!deep.is_dir);
        assert_eq!(
            deep.rel,
            Path::new("sub").join("deep.txt").to_string_lossy()
        );
        assert_eq!(
            deep.path,
            root.join("sub").join("deep.txt").to_string_lossy()
        );
    }

    #[test]
    fn list_files_recursive_caps_deepest_entries_first() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        write_file(&root.join("a.txt"), b"a");
        write_file(&root.join("b/deep.txt"), b"deep");
        write_file(&root.join("c.txt"), b"c");

        let entries = list_files_recursive(&root.to_string_lossy(), 2).unwrap();
        let names: Vec<&str> = entries.iter().map(|e| e.name.as_str()).collect();
        // Level one is sorted (a.txt, b, c.txt); cap 2 keeps a.txt and b only,
        // so the deeper b/deep.txt is never reached.
        assert_eq!(names, vec!["a.txt", "b"]);

        assert!(
            list_files_recursive(&root.to_string_lossy(), 0)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn list_files_recursive_rejects_non_folder() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("file.txt");
        fs::write(&file, b"x").unwrap();
        let error = list_files_recursive(&file.to_string_lossy(), 10).unwrap_err();
        assert_eq!(error, format!("Not a folder: {}", file.to_string_lossy()));
    }
}

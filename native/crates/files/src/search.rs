//! Global file search: self-hosted FTS5 index first, then the Everything
//! (voidtools) index when running, then a plain walkdir fallback. Also hosts
//! file_info (size/modified/thumbnail) for the detail pane.
//!
//! Ported from `src-tauri/src/commands/search.rs` with Tauri state replaced by
//! an explicit [`FileIndex`], [`SearchLocations`] and injectable Everything
//! backend. Operations are synchronous so callers keep the reference worker
//! boundary (blocking work runs outside the UI thread).

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::file_index::FileIndex;
use crate::locations::SearchLocations;
use crate::util::{base64_encode, forward_slash_path};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileResult {
    pub name: String,
    pub path: String,
    pub icon: Option<String>,
}

/// Backend for the Everything IPC fallback. Production uses
/// [`everything::query`] on Windows; tests inject a deterministic fixture.
pub trait EverythingSearch: Send + Sync {
    fn query(&self, search: &str, max_results: u32, timeout: Duration) -> Option<Vec<FileResult>>;
}

impl<F> EverythingSearch for F
where
    F: Fn(&str, u32, Duration) -> Option<Vec<FileResult>> + Send + Sync,
{
    fn query(&self, search: &str, max_results: u32, timeout: Duration) -> Option<Vec<FileResult>> {
        self(search, max_results, timeout)
    }
}

#[cfg(target_os = "windows")]
struct SystemEverything;

#[cfg(target_os = "windows")]
impl EverythingSearch for SystemEverything {
    fn query(&self, search: &str, max_results: u32, timeout: Duration) -> Option<Vec<FileResult>> {
        everything::query(search, max_results, timeout)
    }
}

/// Synchronous file-search service preserving the reference fallback order:
/// FTS5 index (limit 100) -> Everything (limit 50, 600 ms) -> walkdir
/// (Desktop/Documents/Downloads or explicit paths, depth 4, limit 20).
pub struct FileSearchService {
    index: FileIndex,
    locations: SearchLocations,
    everything: Option<Arc<dyn EverythingSearch>>,
}

impl FileSearchService {
    /// Production constructor: uses the real Windows Everything IPC fallback.
    pub fn new(index: FileIndex, locations: SearchLocations) -> Self {
        #[cfg(target_os = "windows")]
        let everything: Option<Arc<dyn EverythingSearch>> = Some(Arc::new(SystemEverything));
        #[cfg(not(target_os = "windows"))]
        let everything: Option<Arc<dyn EverythingSearch>> = None;
        Self {
            index,
            locations,
            everything,
        }
    }

    /// Fixture constructor with no Everything fallback (index -> walk only).
    pub fn without_everything(index: FileIndex, locations: SearchLocations) -> Self {
        Self {
            index,
            locations,
            everything: None,
        }
    }

    /// Fixture/custom constructor with an injected Everything backend.
    pub fn with_everything<E: EverythingSearch + 'static>(
        index: FileIndex,
        locations: SearchLocations,
        everything: E,
    ) -> Self {
        Self {
            index,
            locations,
            everything: Some(Arc::new(everything)),
        }
    }

    pub fn index(&self) -> &FileIndex {
        &self.index
    }

    pub fn locations(&self) -> &SearchLocations {
        &self.locations
    }

    /// Read the indexed results without invoking the native or walk fallbacks.
    pub fn indexed_results(&self, query: &str) -> Result<Vec<FileResult>, String> {
        self.index.search(query, 100).map(|results| {
            results
                .into_iter()
                .map(|result| FileResult {
                    name: Path::new(&result.path)
                        .file_name()
                        .and_then(|name| name.to_str())
                        .unwrap_or("")
                        .to_owned(),
                    path: result.path,
                    icon: None,
                })
                .collect()
        })
    }

    /// Search files for `query`. Empty queries return an empty list without
    /// consulting any backend.
    pub fn search_files(&self, query: &str, paths: &[String]) -> Result<Vec<FileResult>, String> {
        self.search_files_inner(query, paths, None)
    }

    /// Same search order as [`Self::search_files`], but superseded searches
    /// stop promptly between stages and while walking the fallback tree.
    pub fn search_files_cancellable(
        &self,
        query: &str,
        paths: &[String],
        cancel: &AtomicBool,
    ) -> Result<Vec<FileResult>, String> {
        self.search_files_inner(query, paths, Some(cancel))
    }

    fn search_files_inner(
        &self,
        query: &str,
        paths: &[String],
        cancel: Option<&AtomicBool>,
    ) -> Result<Vec<FileResult>, String> {
        if query.is_empty() || cancelled(cancel) {
            return Ok(vec![]);
        }

        // 1. Prefer the self-hosted SQLite+FTS5 index.
        if let Ok(results) = self.indexed_results(query)
            && !results.is_empty()
        {
            return Ok(results);
        }
        if cancelled(cancel) {
            return Ok(vec![]);
        }

        // 2. Fall back to the Everything (voidtools) index when it's running.
        if let Some(everything) = &self.everything {
            let scoped = scoped_everything_query(query, paths, &self.locations);
            if let Some(results) = everything.query(&scoped, 50, Duration::from_millis(600)) {
                return Ok(results);
            }
        }
        if cancelled(cancel) {
            return Ok(vec![]);
        }

        // 3. Plain filesystem walk fallback.
        Ok(walk_files(query, paths, &self.locations, cancel))
    }
}

fn cancelled(cancel: Option<&AtomicBool>) -> bool {
    cancel.is_some_and(|flag| flag.load(Ordering::Relaxed))
}

/// Everything -> walkdir fallback used when the local index is unavailable
/// (or returned no matches). Production callers still run this on a worker.
pub fn fallback_file_search(
    query: &str,
    paths: &[String],
    locations: &SearchLocations,
) -> Vec<FileResult> {
    fallback_file_search_inner(query, paths, locations, None)
}

/// Cancellable variant of [`fallback_file_search`].
pub fn fallback_file_search_cancellable(
    query: &str,
    paths: &[String],
    locations: &SearchLocations,
    cancel: &AtomicBool,
) -> Vec<FileResult> {
    fallback_file_search_inner(query, paths, locations, Some(cancel))
}

fn fallback_file_search_inner(
    query: &str,
    paths: &[String],
    locations: &SearchLocations,
    cancel: Option<&AtomicBool>,
) -> Vec<FileResult> {
    if query.is_empty() || cancelled(cancel) {
        return Vec::new();
    }
    #[cfg(target_os = "windows")]
    {
        let scoped = scoped_everything_query(query, paths, locations);
        if let Some(results) = everything::query(&scoped, 50, Duration::from_millis(600)) {
            return results;
        }
    }
    if cancelled(cancel) {
        return Vec::new();
    }
    walk_files(query, paths, locations, cancel)
}

fn walk_files(
    query: &str,
    paths: &[String],
    locations: &SearchLocations,
    cancel: Option<&AtomicBool>,
) -> Vec<FileResult> {
    let query_lower = query.to_lowercase();
    let mut results: Vec<FileResult> = Vec::new();
    let max_results = 20;
    let search_roots: Vec<PathBuf> = if paths.is_empty() {
        locations.default_roots()
    } else {
        paths.iter().map(|p| locations.expand_tilde(p)).collect()
    };
    for root in search_roots {
        if cancelled(cancel) {
            break;
        }
        if !root.exists() {
            continue;
        }
        let walker = walkdir::WalkDir::new(&root)
            .max_depth(4)
            .follow_links(false)
            .into_iter()
            .filter_map(|e| e.ok());
        for entry in walker {
            if cancelled(cancel) || results.len() >= max_results {
                break;
            }
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            let name = path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("")
                .to_lowercase();
            if name.contains(&query_lower) {
                results.push(FileResult {
                    name: path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("")
                        .to_string(),
                    path: forward_slash_path(path),
                    icon: None,
                });
            }
        }
        if results.len() >= max_results {
            break;
        }
    }
    results
}

/// Build the Windows Everything scoped query exactly like the reference:
/// unscoped queries pass through; explicit paths become `"path\"` scopes with
/// forward slashes normalized to backslashes and `~` expanded.
pub fn scoped_everything_query(
    query: &str,
    paths: &[String],
    locations: &SearchLocations,
) -> String {
    if paths.is_empty() {
        return query.to_string();
    }
    let scopes: Vec<String> = paths
        .iter()
        .map(|p| {
            let mut win = locations
                .expand_tilde(p)
                .to_string_lossy()
                .replace('/', "\\");
            if !win.ends_with('\\') {
                win.push('\\');
            }
            format!("\"{}\"", win)
        })
        .collect();
    format!("<{}> {}", scopes.join("|"), query)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileInfo {
    pub size: u64,
    pub modified: Option<String>,
    pub is_dir: bool,
    /// Data URL of the raw image for common formats (detail-pane thumbnail)
    pub thumbnail: Option<String>,
}

/// File metadata and optional raw image thumbnail data URL. Blocking; call
/// from an application worker.
pub fn file_info(path: &str) -> Result<FileInfo, String> {
    let p = Path::new(path);
    let meta = std::fs::metadata(p).map_err(|e| e.to_string())?;
    let modified = meta
        .modified()
        .ok()
        .map(|t| chrono::DateTime::<chrono::Utc>::from(t).to_rfc3339());

    let ext = p
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_lowercase();
    let mime = match ext.as_str() {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "gif" => Some("image/gif"),
        "webp" => Some("image/webp"),
        "bmp" => Some("image/bmp"),
        "ico" => Some("image/x-icon"),
        _ => None,
    };
    let thumbnail = match mime {
        Some(mime) if !meta.is_dir() && meta.len() < 5 * 1024 * 1024 => std::fs::read(p)
            .ok()
            .map(|bytes| format!("data:{};base64,{}", mime, base64_encode(&bytes))),
        _ => None,
    };

    Ok(FileInfo {
        size: meta.len(),
        modified,
        is_dir: meta.is_dir(),
        thumbnail,
    })
}

/// Query the Everything (voidtools) index over its WM_COPYDATA IPC protocol.
/// No SDK DLL needed: we speak the wire format directly. Returns None when
/// Everything isn't running (callers fall back to the walkdir scan).
#[cfg(target_os = "windows")]
mod everything {
    use super::FileResult;
    use std::cell::RefCell;
    use std::sync::Once;
    use std::time::{Duration, Instant};
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::DataExchange::COPYDATASTRUCT;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, FindWindowW,
        HWND_MESSAGE, MSG, MsgWaitForMultipleObjects, PM_REMOVE, PeekMessageW, QS_ALLINPUT,
        RegisterClassW, SMTO_ABORTIFHUNG, SMTO_BLOCK, SendMessageTimeoutW, TranslateMessage,
        WINDOW_EX_STYLE, WINDOW_STYLE, WM_COPYDATA, WNDCLASSW,
    };
    use windows::core::{PCWSTR, w};

    /// dwData tag Everything echoes back in its reply so we can recognise it.
    const REPLY_ID: usize = 0xC0DE;
    /// EVERYTHING_IPC_COPYDATAQUERYW
    const COPYDATA_QUERYW: usize = 2;
    /// EVERYTHING_IPC_LISTW header: totitems, numitems, offset (3 × u32)
    const HEADER_SIZE: usize = 12;
    /// EVERYTHING_IPC_ITEMW: flags, filename_offset, path_offset (3 × u32)
    const ITEM_SIZE: usize = 12;
    const ITEM_FLAG_FOLDER: u32 = 0x1;
    const ITEM_FLAG_DRIVE: u32 = 0x2;

    // The reply lands in the wndproc on the thread that pumps the messages,
    // which is the same thread that runs query() — a thread-local hand-off
    // avoids any global state.
    thread_local! {
        static REPLY: RefCell<Option<Vec<u8>>> = const { RefCell::new(None) };
    }

    unsafe extern "system" fn wndproc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        unsafe {
            if msg == WM_COPYDATA {
                let cds = &*(lparam.0 as *const COPYDATASTRUCT);
                if cds.dwData == REPLY_ID {
                    let bytes =
                        std::slice::from_raw_parts(cds.lpData as *const u8, cds.cbData as usize)
                            .to_vec();
                    REPLY.with(|r| *r.borrow_mut() = Some(bytes));
                    return LRESULT(1);
                }
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
    }

    fn reply_class() -> PCWSTR {
        static REGISTER: Once = Once::new();
        let class = w!("commandeer_everything_ipc");
        REGISTER.call_once(|| unsafe {
            let wc = WNDCLASSW {
                lpfnWndProc: Some(wndproc),
                lpszClassName: class,
                ..Default::default()
            };
            RegisterClassW(&wc);
        });
        class
    }

    fn wide_str_at(data: &[u8], offset: usize) -> String {
        let mut out: Vec<u16> = Vec::new();
        let mut i = offset;
        while i + 1 < data.len() {
            let ch = u16::from_le_bytes([data[i], data[i + 1]]);
            if ch == 0 {
                break;
            }
            out.push(ch);
            i += 2;
        }
        String::from_utf16_lossy(&out)
    }

    pub(super) fn parse_reply(data: &[u8]) -> Option<Vec<FileResult>> {
        let u32_at = |off: usize| -> Option<u32> {
            data.get(off..off + 4)
                .map(|b| u32::from_le_bytes(b.try_into().unwrap()))
        };
        let numitems = u32_at(4)? as usize;
        let mut results = Vec::with_capacity(numitems);
        for i in 0..numitems {
            let base = HEADER_SIZE + i * ITEM_SIZE;
            let flags = u32_at(base)?;
            let name_off = u32_at(base + 4)? as usize;
            let path_off = u32_at(base + 8)? as usize;
            let name = wide_str_at(data, name_off);
            let dir = wide_str_at(data, path_off);
            if name.is_empty() {
                continue;
            }
            let full = if dir.is_empty() {
                name.clone()
            } else {
                format!("{}\\{}", dir, name)
            };
            results.push(FileResult {
                name,
                path: full.replace('\\', "/"),
                icon: ((flags & (ITEM_FLAG_FOLDER | ITEM_FLAG_DRIVE)) != 0)
                    .then(|| "folder".to_string()),
            });
        }
        Some(results)
    }

    /// Send `search` to Everything and wait for the reply. Returns None if
    /// Everything is not running or doesn't answer within `timeout`.
    pub fn query(search: &str, max_results: u32, timeout: Duration) -> Option<Vec<FileResult>> {
        unsafe {
            let target = FindWindowW(w!("EVERYTHING_TASKBAR_NOTIFICATION"), PCWSTR::null()).ok()?;
            let hwnd = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                reply_class(),
                PCWSTR::null(),
                WINDOW_STYLE(0),
                0,
                0,
                0,
                0,
                Some(HWND_MESSAGE),
                None,
                None,
                None,
            )
            .ok()?;
            REPLY.with(|r| *r.borrow_mut() = None);

            // EVERYTHING_IPC_QUERYW: reply_hwnd (DWORD — handles fit in 32 bits),
            // reply_copydata_message, search_flags, offset, max_results, search…\0
            let mut buf: Vec<u8> = Vec::new();
            buf.extend_from_slice(&(hwnd.0 as usize as u32).to_le_bytes());
            buf.extend_from_slice(&(REPLY_ID as u32).to_le_bytes());
            buf.extend_from_slice(&0u32.to_le_bytes());
            buf.extend_from_slice(&0u32.to_le_bytes());
            buf.extend_from_slice(&max_results.to_le_bytes());
            for ch in search.encode_utf16().chain(std::iter::once(0)) {
                buf.extend_from_slice(&ch.to_le_bytes());
            }
            let cds = COPYDATASTRUCT {
                dwData: COPYDATA_QUERYW,
                cbData: buf.len() as u32,
                lpData: buf.as_ptr() as *mut _,
            };
            let sent = SendMessageTimeoutW(
                target,
                WM_COPYDATA,
                WPARAM(hwnd.0 as usize),
                LPARAM(&cds as *const _ as isize),
                SMTO_BLOCK | SMTO_ABORTIFHUNG,
                timeout.as_millis() as u32,
                None,
            );

            let reply = if sent.0 == 0 {
                None
            } else {
                let deadline = Instant::now() + timeout;
                loop {
                    let mut msg = MSG::default();
                    while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                        let _ = TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                    if let Some(bytes) = REPLY.with(|r| r.borrow_mut().take()) {
                        break Some(bytes);
                    }
                    let now = Instant::now();
                    if now >= deadline {
                        break None;
                    }
                    MsgWaitForMultipleObjects(
                        None,
                        false,
                        (deadline - now).as_millis() as u32,
                        QS_ALLINPUT,
                    );
                }
            };
            let _ = DestroyWindow(hwnd);
            reply.as_deref().and_then(parse_reply)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::Mutex;

    fn write_file(path: &Path, content: &[u8]) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }

    #[test]
    fn index_match_short_circuits_everything_and_walk() {
        let dir = tempfile::tempdir().unwrap();
        let locations = SearchLocations::under_home(dir.path().join("home"));
        write_file(&locations.desktop.join("report-walk.txt"), b"walk");

        let index = FileIndex::open_in_memory().unwrap();
        index
            .upsert_path("C:/fixture/Desktop/report-index.pdf", 1, 2)
            .unwrap();
        let calls = Arc::new(Mutex::new(Vec::new()));
        let recorder = Arc::clone(&calls);
        let service = FileSearchService::with_everything(
            index,
            locations,
            move |search: &str, max_results: u32, timeout: Duration| {
                recorder
                    .lock()
                    .unwrap()
                    .push((search.to_string(), max_results, timeout));
                Some(vec![FileResult {
                    name: "wrong.txt".to_string(),
                    path: "wrong".to_string(),
                    icon: None,
                }])
            },
        );

        let results = service.search_files("report", &[]).unwrap();
        assert_eq!(
            results,
            vec![FileResult {
                name: "report-index.pdf".to_string(),
                path: "C:/fixture/Desktop/report-index.pdf".to_string(),
                icon: None,
            }]
        );
        assert!(calls.lock().unwrap().is_empty());
    }

    #[test]
    fn empty_query_returns_empty_without_calling_backends() {
        let dir = tempfile::tempdir().unwrap();
        let locations = SearchLocations::under_home(dir.path().join("home"));
        let index = FileIndex::open_in_memory().unwrap();
        let calls = Arc::new(Mutex::new(0usize));
        let recorder = Arc::clone(&calls);
        let service = FileSearchService::with_everything(
            index,
            locations,
            move |_search: &str, _max: u32, _timeout: Duration| {
                *recorder.lock().unwrap() += 1;
                Some(vec![])
            },
        );

        assert!(service.search_files("", &[]).unwrap().is_empty());
        assert_eq!(*calls.lock().unwrap(), 0);
    }

    #[test]
    fn everything_fallback_uses_scoped_query_and_limits() {
        let dir = tempfile::tempdir().unwrap();
        let locations = SearchLocations::under_home(dir.path().join("home"));
        let index = FileIndex::open_in_memory().unwrap();
        let calls = Arc::new(Mutex::new(Vec::new()));
        let recorder = Arc::clone(&calls);
        let service = FileSearchService::with_everything(
            index,
            locations.clone(),
            move |search: &str, max_results: u32, timeout: Duration| {
                recorder
                    .lock()
                    .unwrap()
                    .push((search.to_string(), max_results, timeout));
                Some(vec![FileResult {
                    name: "holiday.jpg".to_string(),
                    path: "D:/Photos/holiday.jpg".to_string(),
                    icon: None,
                }])
            },
        );

        let results = service
            .search_files(
                "holiday",
                &["~/Photos".to_string(), "D:/Pictures".to_string()],
            )
            .unwrap();
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].name, "holiday.jpg");

        let calls = calls.lock().unwrap();
        assert_eq!(calls.len(), 1);
        let expected_query = scoped_everything_query(
            "holiday",
            &["~/Photos".to_string(), "D:/Pictures".to_string()],
            &locations,
        );
        assert_eq!(calls[0].0, expected_query);
        assert_eq!(calls[0].1, 50);
        assert_eq!(calls[0].2, Duration::from_millis(600));
    }

    #[test]
    fn everything_some_empty_short_circuits_walk_fallback() {
        let dir = tempfile::tempdir().unwrap();
        let locations = SearchLocations::under_home(dir.path().join("home"));
        write_file(&locations.desktop.join("report.txt"), b"desktop");
        let index = FileIndex::open_in_memory().unwrap();
        let service = FileSearchService::with_everything(
            index,
            locations,
            |_search: &str, _max: u32, _timeout: Duration| Some(vec![]),
        );

        assert!(service.search_files("report", &[]).unwrap().is_empty());
    }

    #[test]
    fn everything_none_falls_through_to_walk_fallback() {
        let dir = tempfile::tempdir().unwrap();
        let locations = SearchLocations::under_home(dir.path().join("home"));
        write_file(&locations.desktop.join("Report.txt"), b"desktop");
        write_file(&locations.documents.join("report.pdf"), b"documents");
        write_file(&locations.downloads.join("sub/report.md"), b"downloads");
        write_file(&locations.home.join("report-outside.txt"), b"outside");
        // Depth 5 below Desktop is beyond the max_depth(4) walk cap.
        write_file(
            &locations.desktop.join("a/b/c/d/report-too-deep.txt"),
            b"deep",
        );
        let index = FileIndex::open_in_memory().unwrap();
        let service = FileSearchService::with_everything(
            index,
            locations,
            |_search: &str, _max: u32, _timeout: Duration| None,
        );

        let results = service.search_files("report", &[]).unwrap();
        let mut names: Vec<String> = results.iter().map(|r| r.name.clone()).collect();
        names.sort();
        assert_eq!(names, vec!["Report.txt", "report.md", "report.pdf"]);
        for result in &results {
            assert!(
                !result.path.contains('\\'),
                "path not normalized: {}",
                result.path
            );
            assert!(result.icon.is_none());
        }
    }

    #[test]
    fn walk_fallback_honors_explicit_paths_tilde_and_cap() {
        let dir = tempfile::tempdir().unwrap();
        let locations = SearchLocations::under_home(dir.path().join("home"));
        write_file(&locations.desktop.join("explicit/report.txt"), b"explicit");
        write_file(&locations.documents.join("report-ignored.txt"), b"ignored");
        for i in 0..25 {
            write_file(
                &locations.desktop.join(format!("bulk/bulk-{i:02}.txt")),
                b"bulk",
            );
        }
        let index = FileIndex::open_in_memory().unwrap();
        let service = FileSearchService::without_everything(index, locations);

        let scoped = service
            .search_files("report", &["~/Desktop/explicit".to_string()])
            .unwrap();
        assert_eq!(scoped.len(), 1);
        assert_eq!(scoped[0].name, "report.txt");

        let capped = service
            .search_files("bulk", &["~/Desktop/bulk".to_string()])
            .unwrap();
        assert_eq!(capped.len(), 20);
    }

    #[test]
    fn cancellable_search_skips_backends_and_walk_when_cancelled() {
        let dir = tempfile::tempdir().unwrap();
        let locations = SearchLocations::under_home(dir.path().join("home"));
        write_file(&locations.desktop.join("report.txt"), b"desktop");
        let index = FileIndex::open_in_memory().unwrap();
        let service = FileSearchService::without_everything(index, locations.clone());
        let cancel = AtomicBool::new(true);
        assert!(
            service
                .search_files_cancellable("report", &[], &cancel)
                .unwrap()
                .is_empty()
        );
        assert!(fallback_file_search_cancellable("report", &[], &locations, &cancel).is_empty());
    }

    #[test]
    fn scoped_everything_query_matches_reference_format() {
        let locations = SearchLocations::under_home(Path::new("C:/Users/fixture"));
        assert_eq!(scoped_everything_query("report", &[], &locations), "report");

        let first = locations
            .expand_tilde("~/Photos")
            .to_string_lossy()
            .replace('/', "\\")
            + "\\";
        let second = "D:\\Pictures\\";
        assert_eq!(
            scoped_everything_query(
                "holiday",
                &["~/Photos".to_string(), "D:/Pictures".to_string()],
                &locations
            ),
            format!("<\"{first}\"|\"{second}\"> holiday")
        );
    }

    #[test]
    fn file_info_reports_metadata_and_thumbnail_for_injected_image() {
        let dir = tempfile::tempdir().unwrap();
        let photo = dir.path().join("photo.png");
        let bytes = b"fixture-png-bytes";
        fs::write(&photo, bytes).unwrap();

        let info = file_info(&photo.to_string_lossy()).unwrap();
        assert_eq!(info.size, bytes.len() as u64);
        assert!(!info.is_dir);
        assert!(info.modified.is_some());
        assert_eq!(
            info.thumbnail.as_deref(),
            Some("data:image/png;base64,Zml4dHVyZS1wbmctYnl0ZXM=")
        );

        let text = dir.path().join("notes.txt");
        fs::write(&text, b"plain").unwrap();
        let info = file_info(&text.to_string_lossy()).unwrap();
        assert!(info.thumbnail.is_none());
        assert!(!info.is_dir);

        let folder = dir.path().join("folder");
        fs::create_dir_all(&folder).unwrap();
        let info = file_info(&folder.to_string_lossy()).unwrap();
        assert!(info.is_dir);
        assert!(info.thumbnail.is_none());
    }

    #[test]
    fn file_info_errors_on_missing_path() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("missing.txt");
        let error = file_info(&missing.to_string_lossy()).unwrap_err();
        assert!(!error.is_empty());
    }

    #[cfg(target_os = "windows")]
    fn synthetic_everything_reply(items: &[(u32, &str, &str)]) -> Vec<u8> {
        let header_size = 12usize;
        let item_size = 12usize;
        let base = header_size + items.len() * item_size;
        let mut strings = Vec::new();
        let mut offsets = Vec::new();
        for (_, name, dir) in items {
            let name_off = base + strings.len();
            for ch in name.encode_utf16().chain(std::iter::once(0)) {
                strings.extend_from_slice(&ch.to_le_bytes());
            }
            let path_off = base + strings.len();
            for ch in dir.encode_utf16().chain(std::iter::once(0)) {
                strings.extend_from_slice(&ch.to_le_bytes());
            }
            offsets.push((name_off, path_off));
        }

        let mut data = Vec::new();
        data.extend_from_slice(&(items.len() as u32).to_le_bytes());
        data.extend_from_slice(&(items.len() as u32).to_le_bytes());
        data.extend_from_slice(&0u32.to_le_bytes());
        for ((flags, _, _), (name_off, path_off)) in items.iter().zip(offsets) {
            data.extend_from_slice(&flags.to_le_bytes());
            data.extend_from_slice(&(name_off as u32).to_le_bytes());
            data.extend_from_slice(&(path_off as u32).to_le_bytes());
        }
        data.extend_from_slice(&strings);
        data
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn everything_parse_reply_decodes_items_and_flags() {
        let data = synthetic_everything_reply(&[
            (0, "report.pdf", r"C:\Users\fixture\Desktop"),
            (1, "Photos", r"C:\Users\fixture"),
            (2, "D:", ""),
            (0, "", r"C:\ignored"),
        ]);
        let results = everything::parse_reply(&data).unwrap();
        assert_eq!(
            results,
            vec![
                FileResult {
                    name: "report.pdf".to_string(),
                    path: "C:/Users/fixture/Desktop/report.pdf".to_string(),
                    icon: None,
                },
                FileResult {
                    name: "Photos".to_string(),
                    path: "C:/Users/fixture/Photos".to_string(),
                    icon: Some("folder".to_string()),
                },
                FileResult {
                    name: "D:".to_string(),
                    path: "D:".to_string(),
                    icon: Some("folder".to_string()),
                },
            ]
        );
        assert!(everything::parse_reply(&[0u8; 4]).is_none());
    }
}

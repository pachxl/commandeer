//! Windows clipboard history service.
//!
//! Extracted from `src-tauri/src/commands/clipboard.rs` and
//! `commands/clipboard/{crypto,db}.rs`: DPAPI-encrypted SQLite history, legacy
//! plaintext JSON migration, text read/write, and the message-only clipboard
//! monitor with its polling fallback.

mod crypto;
mod db;
mod monitor;

pub use db::{ClipboardDb, ClipboardItem, MAX_HISTORY};
pub use monitor::ClipboardMonitor;

/// Put `text` on the clipboard from a dedicated thread.
pub fn write_clipboard_text(text: &str) -> Result<(), String> {
    let text = text.to_string();
    std::thread::spawn(move || {
        let mut clipboard = arboard::Clipboard::new().map_err(|error| error.to_string())?;
        clipboard.set_text(text).map_err(|error| error.to_string())
    })
    .join()
    .map_err(|error| format!("{error:?}"))?
}

/// Read text from the clipboard from a dedicated thread.
pub fn read_clipboard_text() -> Result<String, String> {
    std::thread::spawn(|| {
        let mut clipboard = arboard::Clipboard::new().map_err(|error| error.to_string())?;
        clipboard.get_text().map_err(|error| error.to_string())
    })
    .join()
    .map_err(|error| format!("{error:?}"))?
}

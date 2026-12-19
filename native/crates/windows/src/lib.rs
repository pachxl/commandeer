//! Windows platform utilities for the Commandeer GPUI application.
//!
//! Extracted from the Windows reference implementation in
//! `src-tauri/src/commands/*` at commit
//! `91a4244d12e8d848e37d8a95c43da8074b35bc8a`.
//!
//! Scope and boundaries:
//! - Windows-only; Linux/macOS branches, Onix presentation code and Tauri
//!   command wrappers/handles are omitted.
//! - Blocking device/process/stat queries are synchronous. Callers should run
//!   them on a worker thread, never on the GPUI foreground thread.
//! - System power/session actions require the thread that owns the GUI message
//!   queue; call [`system::system_action`] from the GPUI foreground thread.
//! - Alt-drag and per-monitor Alt+Tab own their native hook/message-pump
//!   threads, keeping enumeration, painting and window operations out of hook
//!   callbacks.
//! - The `windows` 0.58 adapter stays private to this crate; no Win32 types
//!   leak through the public API.

#[cfg(target_os = "windows")]
pub mod alt_tab;
#[cfg(target_os = "windows")]
pub mod appearance;
#[cfg(target_os = "windows")]
pub mod audio;
#[cfg(target_os = "windows")]
pub mod monitor_input;
#[cfg(target_os = "windows")]
pub mod process;
#[cfg(target_os = "windows")]
pub mod stats;
#[cfg(target_os = "windows")]
pub mod system;
#[cfg(target_os = "windows")]
pub mod window_drag;

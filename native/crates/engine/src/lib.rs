//! GPUI-free palette orchestration engine for Windows Commandeer.

pub mod catalog;
pub mod engine;
pub mod host;
mod inline_files;
mod search_lane;
pub mod services;
pub mod view_model;

#[cfg(test)]
mod search_lane_tests;
#[cfg(test)]
mod tests;

#[cfg(target_os = "windows")]
pub mod windows_services;

pub use catalog::{Catalog, SharedCatalog};
pub use engine::{Engine, EngineEvent, KeyResult};
pub use host::{
    APP_LAUNCHER_TTL_MS, APPS_CACHE_FILE, CONFIG_WRITE_DEBOUNCE_MS, NativeHost,
    RUNNING_APPS_TTL_MS, UiReply, UiRequest, match_running_apps_windows,
};
pub use services::{
    AppsBackend, AudioBackend, AutostartBackend, BookmarkBackend, ClipboardBackend,
    ClipboardHandle, Clock, ConfigBackend, FileSearchBackend, HostServices, IndexedFileBatch,
    IndexedFileCandidate, MonitorBackend, PreferenceBackend, ProcessBackend, RatesBackend,
    ScriptBackend, ShellBackend, StoreBackend, SystemClock, WindowsSettingsBackend,
};
pub use view_model::{
    ActionPanelViewModel, BreadcrumbEntry, FooterViewModel, SliderViewModel, StatePanel, ViewModel,
    ViewModelCache, ViewModelInput, ViewModelRevisions, ViewModelRow, compute,
    compute_with_revisions, flat_cache_items, root_cache_items, root_tools_preview,
};

pub(crate) fn panic_text(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(text) = payload.downcast_ref::<&str>() {
        (*text).to_string()
    } else if let Some(text) = payload.downcast_ref::<String>() {
        text.clone()
    } else {
        "unknown panic".to_string()
    }
}

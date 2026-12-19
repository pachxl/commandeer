//! An explicit isolated profile for the migration executable.

use std::{path::PathBuf, sync::mpsc, thread::JoinHandle};

use commandeer_core::ranking::{CommandOverride, FrecencyEntry, FrecencyStore, Overrides};
use commandeer_preferences::{ImportStatus, PreferenceBridge, WINDOWS_TAURI_ORIGIN, unix_time_ms};
use commandeer_services::{AppPaths, ConfigService, StoreService};

use crate::theme::PaletteTheme;

pub fn paths() -> AppPaths {
    let root = std::env::var_os("COMMANDEER_PROFILE_ROOT")
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::temp_dir().join("commandeer-gpui-preview"));
    AppPaths::isolated(root)
}

pub struct Profile {
    pub theme: PaletteTheme,
    pub frecency: FrecencyStore,
    pub suppressed: Vec<String>,
    pub overrides: Overrides,
    pub rate_cache: Option<commandeer_tools::CurrencyRates>,
    pub writer: PreferenceWriter,
}

impl Profile {
    pub fn load(paths: AppPaths) -> anyhow::Result<Self> {
        let config = ConfigService::new(paths.clone()).load_config();
        let store = StoreService::new(paths.clone());
        let theme = PaletteTheme::resolve(
            config.theme.as_deref(),
            store.read_themes().unwrap_or_default(),
        );
        let overrides = store
            .read_overrides()
            .unwrap_or_default()
            .into_iter()
            .map(|(id, row)| {
                (
                    id,
                    CommandOverride {
                        alias: row.alias,
                        pinned: row.pinned.unwrap_or(false),
                        hotkey: row.hotkey,
                        show_at_root: row.show_at_root,
                    },
                )
            })
            .collect();
        let bridge = PreferenceBridge::new(
            paths.data_dir.join("ui-state-v1.json"),
            paths.data_dir.join("webview-prefs-export-v1.json"),
            WINDOWS_TAURI_ORIGIN,
        );
        let imported = bridge.import_now()?;
        anyhow::ensure!(
            !matches!(imported.status, ImportStatus::BadExport(_)),
            "The legacy preference export could not be validated"
        );
        let frecency = FrecencyStore::from_entries(
            imported
                .preferences
                .frecency
                .into_entries()
                .into_iter()
                .map(|(id, entry)| {
                    (
                        id,
                        FrecencyEntry {
                            visit_count: entry.visit_count,
                            last_visited_at: entry.last_visited_at,
                        },
                    )
                }),
        );
        Ok(Self {
            theme,
            frecency,
            suppressed: imported.preferences.suppressed_confirmations,
            overrides,
            rate_cache: commandeer_tools::read_rates_cache(&paths.rates_path())
                .map(|rates| rates.currency_rates()),
            writer: PreferenceWriter::start(bridge)?,
        })
    }
}

pub struct PreferenceWriter {
    events: Option<mpsc::Sender<String>>,
    worker: Option<JoinHandle<()>>,
}

impl PreferenceWriter {
    fn start(bridge: PreferenceBridge) -> anyhow::Result<Self> {
        let (send, receive) = mpsc::channel::<String>();
        let worker = std::thread::Builder::new()
            .name("commandeer-preferences".into())
            .spawn(move || {
                for id in receive {
                    let now = unix_time_ms();
                    if let Err(error) = bridge.update_native(now, |state| {
                        state.frecency.record_use(&id, now as f64);
                        state.last_command = Some(id);
                    }) {
                        eprintln!("Native preferences could not be saved: {error}");
                    }
                }
            })?;
        Ok(Self {
            events: Some(send),
            worker: Some(worker),
        })
    }

    pub fn record(&self, id: String) {
        if let Some(events) = &self.events {
            let _ = events.send(id);
        }
    }
}

impl Drop for PreferenceWriter {
    fn drop(&mut self) {
        self.events.take();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

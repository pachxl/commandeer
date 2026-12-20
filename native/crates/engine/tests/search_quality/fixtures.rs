//! Fixture loading and deterministic synthetic corpus construction for the
//! search-quality harness.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use commandeer_files::Bookmark;
use commandeer_providers::{
    APPS_PROVIDER, AppInfo, BOOKMARKS_PROVIDER, FeatureFlags, ProcessInfo, ProviderBucket,
    ProviderCommand, app_commands, bookmark_commands, build_root_catalog,
};
use commandeer_services::{CommandOverride, Note, Quicklink, ScriptInfo, ScriptMetadata};
use commandeer_tools::CurrencyRates;
use serde::Deserialize;

#[derive(Clone, Debug, Deserialize)]
pub struct AppEntry {
    pub name: String,
    pub path: String,
}

#[derive(Clone, Debug, Deserialize)]
pub struct ScriptEntry {
    pub name: String,
    pub path: String,
    pub ext: String,
    #[serde(default)]
    pub metadata: Option<ScriptMetadataEntry>,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct ScriptMetadataEntry {
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub keywords: Vec<String>,
    #[serde(default)]
    pub needs_confirmation: bool,
}

#[derive(Clone, Debug, Deserialize)]
pub struct QuicklinkEntry {
    pub id: String,
    pub name: String,
    pub url: String,
}

#[derive(Clone, Debug, Deserialize)]
pub struct NoteEntry {
    pub id: String,
    pub title: String,
    pub content: String,
}

#[derive(Clone, Debug, Deserialize)]
pub struct BookmarkEntry {
    pub name: String,
    pub url: String,
    pub browser: String,
}

#[derive(Clone, Debug, Deserialize)]
pub struct BookmarkFiller {
    pub count: usize,
    pub browser_cycle: Vec<String>,
    pub topics: Vec<String>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct AliasEntry {
    #[serde(default)]
    pub target_id: Option<String>,
    #[serde(default)]
    pub target_label: Option<String>,
    pub alias: String,
}

#[derive(Clone, Debug, Deserialize)]
pub struct PinEntry {
    #[serde(default)]
    pub target_id: Option<String>,
    #[serde(default)]
    pub target_label: Option<String>,
    pub pinned: bool,
}

#[derive(Clone, Debug, Deserialize)]
pub struct FrecencyFixture {
    #[serde(default)]
    pub target_id: Option<String>,
    #[serde(default)]
    pub target_label: Option<String>,
    pub visits: f64,
    pub seconds_ago: f64,
}

#[derive(Clone, Debug, Deserialize)]
pub struct ProcessFixture {
    pub pid: u32,
    pub name: String,
    pub memory_bytes: u64,
    #[serde(default)]
    pub exe_path: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct RatesFixture {
    pub base: String,
    pub date: String,
    pub rates: HashMap<String, f64>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct FilesFixture {
    pub special: Vec<String>,
    pub budget_distractor_count: usize,
    pub cache_noise_count: usize,
    pub total_paths: usize,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Corpus {
    pub clock_ms: u64,
    pub apps: Vec<AppEntry>,
    pub scripts: Vec<ScriptEntry>,
    pub quicklinks: Vec<QuicklinkEntry>,
    pub notes: Vec<NoteEntry>,
    pub bookmarks: Vec<BookmarkEntry>,
    pub bookmark_filler: BookmarkFiller,
    pub override_aliases: Vec<AliasEntry>,
    pub override_pins: Vec<PinEntry>,
    pub frecency: Vec<FrecencyFixture>,
    pub processes: Vec<ProcessFixture>,
    pub rates: RatesFixture,
    pub files: FilesFixture,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Case {
    pub query: String,
    #[serde(default)]
    pub expect_first: Option<String>,
    #[serde(default)]
    pub acceptable_top3: Vec<String>,
    #[serde(default)]
    pub must_not_top5: Vec<String>,
    #[serde(default)]
    pub must_not_first: Vec<String>,
    pub intent: String,
    #[serde(default)]
    pub notes: String,
}

#[derive(Clone, Debug, Deserialize)]
pub struct CaseSet {
    #[allow(dead_code)]
    pub name: String,
    pub cases: Vec<Case>,
}

#[derive(Clone, Debug)]
pub struct Fixtures {
    pub corpus: Corpus,
    pub tuning: CaseSet,
    pub holdout: CaseSet,
}

pub fn fixtures_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("fixtures")
        .join("search-quality")
}

fn read_json<T: for<'de> Deserialize<'de>>(name: &str) -> T {
    let path = fixtures_dir().join(name);
    let raw = std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("failed to read {}: {error}", path.display()));
    serde_json::from_str(&raw).unwrap_or_else(|error| panic!("invalid {}: {error}", path.display()))
}

pub fn load_fixtures() -> Fixtures {
    Fixtures {
        corpus: read_json("corpus.json"),
        tuning: read_json("tuning.json"),
        holdout: read_json("holdout.json"),
    }
}

pub const PADDED_APP_PREFIXES: &[&str] = &[
    "Contoso",
    "Fabrikam",
    "Northwind",
    "Adventure Works",
    "Litware",
    "Wingtip",
    "Proseware",
    "Tailspin",
    "Woodgrove",
    "Lucerne",
    "Alpine",
    "Blue Yonder",
];

pub const PADDED_APP_KINDS: &[&str] = &[
    "Utility",
    "Viewer",
    "Companion",
    "Studio",
    "Manager",
    "Toolbox",
    "Monitor",
    "Sync",
    "Notes",
    "Board",
    "Planner",
    "Tracker",
];

impl Corpus {
    pub fn script_infos(&self) -> Vec<ScriptInfo> {
        self.scripts
            .iter()
            .map(|entry| ScriptInfo {
                name: entry.name.clone(),
                path: entry.path.clone(),
                ext: entry.ext.clone(),
                icon: None,
                folder: None,
                is_folder: false,
                metadata: entry.metadata.as_ref().map(|metadata| ScriptMetadata {
                    title: metadata.title.clone(),
                    description: metadata.description.clone(),
                    keywords: metadata.keywords.clone(),
                    needs_confirmation: metadata.needs_confirmation,
                    ..ScriptMetadata::default()
                }),
            })
            .collect()
    }

    pub fn app_infos(&self, padded_count: usize) -> Vec<AppInfo> {
        let mut apps: Vec<AppInfo> = self
            .apps
            .iter()
            .map(|app| AppInfo::new(app.name.clone(), app.path.clone()))
            .collect();
        for index in 0..padded_count {
            let prefix = PADDED_APP_PREFIXES[index % PADDED_APP_PREFIXES.len()];
            let kind =
                PADDED_APP_KINDS[(index / PADDED_APP_PREFIXES.len()) % PADDED_APP_KINDS.len()];
            let number = index + 1;
            let name = format!("{prefix} {kind} {number:05}");
            let path = format!(
                "C:/Program Files/Synthetic Applications/{prefix}/{kind}/{prefix}{kind}{number:05}.exe"
            );
            apps.push(AppInfo::new(name, path));
        }
        apps
    }

    pub fn quicklinks(&self) -> Vec<Quicklink> {
        self.quicklinks
            .iter()
            .map(|entry| Quicklink {
                id: entry.id.clone(),
                name: entry.name.clone(),
                url: entry.url.clone(),
                icon: None,
            })
            .collect()
    }

    pub fn notes(&self) -> Vec<Note> {
        self.notes
            .iter()
            .map(|entry| Note {
                id: entry.id.clone(),
                title: entry.title.clone(),
                content: entry.content.clone(),
            })
            .collect()
    }

    pub fn bookmark_records(&self) -> Vec<Bookmark> {
        let mut bookmarks: Vec<Bookmark> = self
            .bookmarks
            .iter()
            .map(|entry| Bookmark {
                name: entry.name.clone(),
                url: entry.url.clone(),
                browser: entry.browser.clone(),
            })
            .collect();
        let filler = &self.bookmark_filler;
        for index in 0..filler.count {
            let topic = &filler.topics[index % filler.topics.len()];
            let subject = match (index / filler.topics.len()) % 6 {
                0 => "Workspace",
                1 => "Reference",
                2 => "Archive",
                3 => "Guide",
                4 => "Checklist",
                _ => "Manual",
            };
            let browser = &filler.browser_cycle[index % filler.browser_cycle.len()];
            bookmarks.push(Bookmark {
                name: format!("{topic} - {subject} {:03}", index + 1),
                url: format!(
                    "https://reference.example.invalid/{}/entry-{:03}",
                    subject.to_lowercase(),
                    index + 1
                ),
                browser: browser.clone(),
            });
        }
        bookmarks
    }

    pub fn process_infos(&self) -> Vec<ProcessInfo> {
        self.processes
            .iter()
            .map(|entry| ProcessInfo {
                pid: entry.pid,
                name: entry.name.clone(),
                memory_bytes: entry.memory_bytes,
                exe_path: entry.exe_path.clone(),
            })
            .collect()
    }

    pub fn currency_rates(&self) -> CurrencyRates {
        CurrencyRates {
            base: self.rates.base.clone(),
            date: self.rates.date.clone(),
            rates: self.rates.rates.clone(),
        }
    }

    /// Deterministic synthetic file tree of `files.total_paths` paths.
    pub fn file_paths(&self) -> Vec<String> {
        let mut paths: Vec<String> = Vec::with_capacity(self.files.total_paths);
        let mut seen: HashSet<String> = HashSet::with_capacity(self.files.total_paths);
        let mut push_unique = |path: String, paths: &mut Vec<String>| {
            if seen.insert(path.clone()) {
                paths.push(path);
            }
        };
        for path in &self.files.special {
            push_unique(path.clone(), &mut paths);
        }
        for index in 1..=self.files.budget_distractor_count {
            let year = 2020 + (index % 5);
            push_unique(
                format!(
                    "C:/Users/demo/FinanceArchive/{year}/Budget Reports/budget_statement_{index:04}.csv"
                ),
                &mut paths,
            );
        }
        for index in 1..=self.files.cache_noise_count {
            let bucket = index % 7;
            let suffix = match index % 4 {
                0 => "tmp",
                1 => "log",
                2 => "dat",
                _ => "bak",
            };
            push_unique(
                format!(
                    "C:/Users/demo/AppData/Local/Temp/cache_{bucket}/generated_{index:05}.{suffix}"
                ),
                &mut paths,
            );
        }
        let mut index = 1usize;
        while paths.len() < self.files.total_paths {
            let n = (index / 7) % 50 + 1;
            let path = match index % 8 {
                0 => format!(
                    "C:/Users/demo/Documents/Projects/Client {n:02}/src/module_{index:05}.rs"
                ),
                1 => format!(
                    "C:/Users/demo/Documents/Meeting Notes/2026/meeting_notes_{index:05}.md"
                ),
                2 => format!("C:/Users/demo/Pictures/Camera/IMG_{index:05}.jpg"),
                3 => format!("C:/Users/demo/Music/Library/Artist {n:02}/track_{index:05}.mp3"),
                4 => format!("C:/Users/demo/Videos/Captures/clip_{index:05}.mp4"),
                5 => format!("C:/Users/demo/Downloads/Packages/package_{index:05}.zip"),
                6 => format!("C:/Users/demo/Documents/Design/draft_{index:05}.png"),
                _ => format!("C:/Users/demo/Documents/Planning/plan_{index:05}.docx"),
            };
            push_unique(path, &mut paths);
            index += 1;
        }
        paths.truncate(self.files.total_paths);
        paths
    }

    /// Production catalog built through `commandeer_providers::build_root_catalog`
    /// using the synthetic corpus, used to resolve alias/frecency targets.
    pub fn reference_catalog(&self, padded_apps: usize) -> Vec<ProviderCommand> {
        let apps = app_commands(&self.app_infos(padded_apps), &[]);
        let bookmarks = bookmark_commands(&self.bookmark_records());
        let external = vec![
            ProviderBucket::new(APPS_PROVIDER, apps),
            ProviderBucket::new(BOOKMARKS_PROVIDER, bookmarks),
        ];
        build_root_catalog(
            &self.script_infos(),
            &self.quicklinks(),
            &self.notes(),
            &FeatureFlags::default(),
            &external,
        )
        .expect("synthetic root catalog")
    }

    pub fn resolve_target(
        commands: &[ProviderCommand],
        target_id: &Option<String>,
        target_label: &Option<String>,
    ) -> String {
        if let Some(id) = target_id {
            assert!(
                commands.iter().any(|command| command.id == *id),
                "fixture target_id not present in catalog: {id}"
            );
            return id.clone();
        }
        let label = target_label
            .as_deref()
            .expect("fixture target needs target_id or target_label");
        let matches: Vec<&ProviderCommand> = commands
            .iter()
            .filter(|command| command.label.eq_ignore_ascii_case(label))
            .collect();
        match matches.as_slice() {
            [single] => single.id.clone(),
            [] => panic!("fixture target_label not found: {label}"),
            many => panic!(
                "fixture target_label ambiguous: {label} -> {:?}",
                many.iter().map(|command| &command.id).collect::<Vec<_>>()
            ),
        }
    }

    pub fn overrides(&self, commands: &[ProviderCommand]) -> HashMap<String, CommandOverride> {
        let mut overrides: HashMap<String, CommandOverride> = HashMap::new();
        for alias in &self.override_aliases {
            let id = Self::resolve_target(commands, &alias.target_id, &alias.target_label);
            overrides.entry(id).or_default().alias = Some(alias.alias.clone());
        }
        for pin in &self.override_pins {
            let id = Self::resolve_target(commands, &pin.target_id, &pin.target_label);
            overrides.entry(id).or_default().pinned = Some(pin.pinned);
        }
        overrides
    }

    pub fn frecency_entries(
        &self,
        commands: &[ProviderCommand],
    ) -> Vec<(String, commandeer_core::ranking::FrecencyEntry)> {
        self.frecency
            .iter()
            .map(|entry| {
                let id = Self::resolve_target(commands, &entry.target_id, &entry.target_label);
                (
                    id,
                    commandeer_core::ranking::FrecencyEntry {
                        visit_count: entry.visits,
                        last_visited_at: self.clock_ms as f64 - entry.seconds_ago * 1000.0,
                    },
                )
            })
            .collect()
    }
}

use std::collections::HashMap;
use std::fs;

use commandeer_services::{
    AppPaths, CommandOverride, ConfigService, Note, Quicklink, ScriptService, StoreService, Theme,
    atomic_write, default_quicklinks, migrate_legacy_identifier,
};
use serde::{Deserialize, Serialize};

#[test]
fn isolated_profile_supports_migration_config_and_user_stores_end_to_end() {
    let root = tempfile::tempdir().unwrap();
    let paths = AppPaths::isolated(root.path());

    // Seed a synthetic legacy profile.
    let legacy_data = paths.legacy_data_dir().unwrap();
    fs::create_dir_all(&legacy_data).unwrap();
    fs::write(
        legacy_data.join("config.json"),
        r#"{"scripts_dir":"C:/fixture/scripts","ui_style":"Onix","future_key":{"a":1}}"#,
    )
    .unwrap();
    fs::write(
        legacy_data.join("notes.json"),
        r#"[{"id":"legacy-note","title":"Legacy","content":"kept content"}]"#,
    )
    .unwrap();

    let report = migrate_legacy_identifier(&paths).unwrap();
    assert!(!report.already_migrated);
    assert_eq!(report.data_files_copied, 2);
    assert!(paths.migration_marker_path().is_file());

    let config_service = ConfigService::new(paths.clone());
    let mut config = config_service.read_config().unwrap();
    assert_eq!(config.scripts_dir, "C:/fixture/scripts");
    assert_eq!(config.ui_style.as_deref(), Some("Onix"));
    assert_eq!(config.extra["future_key"]["a"], 1);
    config.theme = Some("Tokyo Night".to_string());
    config_service.write_config(&config).unwrap();

    let updated = config_service
        .update_config(|config| {
            config.window_drag = Some(true);
        })
        .unwrap();
    assert_eq!(updated.window_drag, Some(true));
    assert_eq!(updated.ui_style.as_deref(), Some("Onix"));
    assert_eq!(updated.extra["future_key"]["a"], 1);

    let store = StoreService::new(paths.clone());
    assert_eq!(store.read_notes().unwrap().len(), 1);
    let notes = vec![Note {
        id: "note-1".to_string(),
        title: "Title".to_string(),
        content: "Body".to_string(),
    }];
    store.write_notes(&notes).unwrap();
    assert_eq!(store.read_notes().unwrap(), notes);

    let seeded = store.read_quicklinks().unwrap();
    assert_eq!(seeded, default_quicklinks());
    let quicklinks = vec![Quicklink {
        id: "link-1".to_string(),
        name: "Example".to_string(),
        url: "https://example.test/{query}".to_string(),
        icon: None,
    }];
    store.write_quicklinks(&quicklinks).unwrap();
    assert_eq!(store.read_quicklinks().unwrap(), quicklinks);

    let mut overrides = HashMap::new();
    overrides.insert(
        "builtin:settings".to_string(),
        CommandOverride {
            alias: Some("prefs".to_string()),
            pinned: Some(true),
            ..CommandOverride::default()
        },
    );
    store.write_overrides(&overrides).unwrap();
    assert_eq!(store.read_overrides().unwrap(), overrides);

    fs::create_dir_all(paths.themes_dir()).unwrap();
    fs::write(
        paths.themes_dir().join("custom.json"),
        r##"{"name":"Custom","variables":{"--accent":"#123456"}}"##,
    )
    .unwrap();
    assert_eq!(
        store.read_themes().unwrap(),
        vec![Theme {
            name: "Custom".to_string(),
            variables: HashMap::from([("--accent".to_string(), "#123456".to_string())]),
        }]
    );
}

#[test]
fn script_fixture_discovery_and_preview_use_explicit_paths() {
    let root = tempfile::tempdir().unwrap();
    let scripts_dir = root.path().join("scripts");
    fs::create_dir_all(&scripts_dir).unwrap();
    let script_path = scripts_dir.join("fixture.ps1");
    fs::write(
        &script_path,
        "# @vicinae.title Fixture Script\n# @vicinae.mode inline\n# @vicinae.refreshTime 2m\nWrite-Output fixture\n",
    )
    .unwrap();

    let service = ScriptService::new();
    let scripts = service
        .list_scripts(&scripts_dir.to_string_lossy())
        .unwrap();
    assert_eq!(scripts.len(), 1);
    assert_eq!(scripts[0].name, "fixture");
    let metadata = scripts[0].metadata.as_ref().unwrap();
    assert_eq!(metadata.title.as_deref(), Some("Fixture Script"));
    assert_eq!(metadata.refresh_seconds, Some(120));

    let preview = service
        .read_text_preview(&script_path.to_string_lossy())
        .unwrap();
    assert!(preview.contains("Fixture Script"));
    assert!(preview.contains("Write-Output fixture"));
}

#[test]
fn windows_defaults_match_dev_commandeer_identity() {
    let paths = AppPaths::windows_defaults().unwrap();
    assert_eq!(
        paths.data_dir.file_name().and_then(|name| name.to_str()),
        Some("dev.commandeer")
    );
    assert_eq!(
        paths.cache_dir.file_name().and_then(|name| name.to_str()),
        Some("dev.commandeer")
    );
    assert!(!paths.home_dir.as_os_str().is_empty());
    assert_eq!(
        paths.legacy_data_dir().unwrap().file_name().unwrap(),
        "dev.commandeer.app"
    );
}

#[derive(Debug, Serialize, Deserialize, PartialEq)]
struct ReferenceAppConfig {
    scripts_dir: String,
    #[serde(default)]
    search_paths: Option<Vec<String>>,
    #[serde(default)]
    theme: Option<String>,
    #[serde(default)]
    transparency: Option<f64>,
    #[serde(default)]
    global_hotkey: Option<String>,
    #[serde(default)]
    global_hotkey_game: Option<String>,
    #[serde(default)]
    screenshot_hotkey: Option<String>,
    #[serde(default)]
    window_drag: Option<bool>,
    #[serde(default)]
    per_monitor_alt_tab: Option<bool>,
    #[serde(default)]
    palette_scale: Option<f64>,
    #[serde(default)]
    ui_style: Option<String>,
    #[serde(default)]
    auto_update: Option<bool>,
}

#[derive(Debug, Serialize, Deserialize, PartialEq)]
struct ReferenceQuicklink {
    id: String,
    name: String,
    url: String,
    icon: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, PartialEq)]
struct ReferenceNote {
    id: String,
    title: String,
    content: String,
}

#[derive(Debug, Serialize, Deserialize, PartialEq)]
struct ReferenceCommandOverride {
    #[serde(default)]
    alias: Option<String>,
    #[serde(default)]
    pinned: Option<bool>,
    #[serde(default)]
    hotkey: Option<String>,
    #[serde(default)]
    show_at_root: Option<bool>,
}

#[derive(Debug, Serialize, Deserialize, PartialEq)]
struct ReferenceTheme {
    name: String,
    variables: HashMap<String, String>,
}

#[test]
fn native_writes_round_trip_through_reference_field_names_for_rollback() {
    let root = tempfile::tempdir().unwrap();
    let paths = AppPaths::isolated(root.path());
    fs::create_dir_all(&paths.data_dir).unwrap();

    // Seed reference-format config with unknown fields and the legacy style
    // value, then let native services rewrite it.
    fs::write(
        paths.config_path(),
        r#"{
  "scripts_dir": "C:/fixture/scripts",
  "search_paths": ["C:/fixture/files"],
  "theme": "Tokyo Night",
  "transparency": 0.3,
  "global_hotkey": "Ctrl+Space",
  "global_hotkey_game": "Alt+Space",
  "screenshot_hotkey": "Insert",
  "window_drag": true,
  "per_monitor_alt_tab": false,
  "palette_scale": 1.0,
  "ui_style": "Onix",
  "auto_update": true,
  "future_toggle": true,
  "future_nested": {"kept": [1, 2, 3]}
}"#,
    )
    .unwrap();
    let config_service = ConfigService::new(paths.clone());
    config_service
        .update_config(|config| {
            config.theme = Some("Light".to_string());
            config.global_hotkey = Some("Ctrl+Shift+Space".to_string());
        })
        .unwrap();
    let raw_config: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(paths.config_path()).unwrap()).unwrap();
    let reference_config: ReferenceAppConfig = serde_json::from_value(raw_config.clone()).unwrap();
    assert_eq!(reference_config.scripts_dir, "C:/fixture/scripts");
    assert_eq!(
        reference_config.search_paths,
        Some(vec!["C:/fixture/files".to_string()])
    );
    assert_eq!(reference_config.theme.as_deref(), Some("Light"));
    assert_eq!(reference_config.transparency, Some(0.3));
    assert_eq!(
        reference_config.global_hotkey.as_deref(),
        Some("Ctrl+Shift+Space")
    );
    assert_eq!(
        reference_config.global_hotkey_game.as_deref(),
        Some("Alt+Space")
    );
    assert_eq!(
        reference_config.screenshot_hotkey.as_deref(),
        Some("Insert")
    );
    assert_eq!(reference_config.window_drag, Some(true));
    assert_eq!(reference_config.per_monitor_alt_tab, Some(false));
    assert_eq!(reference_config.palette_scale, Some(1.0));
    assert_eq!(reference_config.ui_style.as_deref(), Some("Onix"));
    assert_eq!(reference_config.auto_update, Some(true));
    assert_eq!(raw_config["ui_style"], "Onix");
    assert_eq!(raw_config["future_toggle"], true);
    assert_eq!(raw_config["future_nested"]["kept"][2], 3);

    let store = StoreService::new(paths.clone());
    let quicklinks = vec![Quicklink {
        id: "link-1".to_string(),
        name: "Example".to_string(),
        url: "https://example.test/{query}".to_string(),
        icon: Some("data:image/png;base64,AAAA".to_string()),
    }];
    store.write_quicklinks(&quicklinks).unwrap();
    let reference_quicklinks: Vec<ReferenceQuicklink> =
        serde_json::from_str(&fs::read_to_string(paths.quicklinks_path()).unwrap()).unwrap();
    assert_eq!(
        reference_quicklinks,
        vec![ReferenceQuicklink {
            id: "link-1".to_string(),
            name: "Example".to_string(),
            url: "https://example.test/{query}".to_string(),
            icon: Some("data:image/png;base64,AAAA".to_string()),
        }]
    );

    let notes = vec![Note {
        id: "note-1".to_string(),
        title: "Title".to_string(),
        content: "Line one\nLine two".to_string(),
    }];
    store.write_notes(&notes).unwrap();
    let reference_notes: Vec<ReferenceNote> =
        serde_json::from_str(&fs::read_to_string(paths.notes_path()).unwrap()).unwrap();
    assert_eq!(
        reference_notes,
        vec![ReferenceNote {
            id: "note-1".to_string(),
            title: "Title".to_string(),
            content: "Line one\nLine two".to_string(),
        }]
    );

    let overrides = HashMap::from([(
        "builtin:settings".to_string(),
        CommandOverride {
            alias: Some("prefs".to_string()),
            pinned: Some(true),
            hotkey: Some("Ctrl+Alt+S".to_string()),
            show_at_root: Some(false),
        },
    )]);
    store.write_overrides(&overrides).unwrap();
    let raw_overrides: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(paths.overrides_path()).unwrap()).unwrap();
    let reference_overrides: HashMap<String, ReferenceCommandOverride> =
        serde_json::from_value(raw_overrides.clone()).unwrap();
    let row = reference_overrides.get("builtin:settings").unwrap();
    assert_eq!(row.alias.as_deref(), Some("prefs"));
    assert_eq!(row.pinned, Some(true));
    assert_eq!(row.hotkey.as_deref(), Some("Ctrl+Alt+S"));
    assert_eq!(row.show_at_root, Some(false));
    assert!(raw_overrides["builtin:settings"].get("pinned").is_some());

    let theme = Theme {
        name: "Fixture Custom".to_string(),
        variables: HashMap::from([
            ("--accent".to_string(), "#123456".to_string()),
            ("--bg".to_string(), "var(--base)".to_string()),
        ]),
    };
    fs::create_dir_all(paths.themes_dir()).unwrap();
    atomic_write(
        &paths.themes_dir().join("fixture.json"),
        serde_json::to_string_pretty(&theme).unwrap(),
    )
    .unwrap();
    let reference_theme: ReferenceTheme =
        serde_json::from_str(&fs::read_to_string(paths.themes_dir().join("fixture.json")).unwrap())
            .unwrap();
    assert_eq!(
        reference_theme,
        ReferenceTheme {
            name: "Fixture Custom".to_string(),
            variables: theme.variables.clone(),
        }
    );
    assert_eq!(store.read_themes().unwrap(), vec![theme]);

    // Native reads its own files back after the reference-shaped rewrite and
    // round-trips without losing the migrated values.
    let reloaded = config_service.read_config().unwrap();
    assert_eq!(reloaded.theme.as_deref(), Some("Light"));
    assert_eq!(reloaded.global_hotkey.as_deref(), Some("Ctrl+Shift+Space"));
    assert_eq!(reloaded.ui_style.as_deref(), Some("Onix"));
    assert_eq!(reloaded.extra["future_toggle"], true);
}

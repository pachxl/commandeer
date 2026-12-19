use std::collections::HashMap;
use std::fs;

use commandeer_services::{
    AppPaths, CommandOverride, ConfigService, Note, Quicklink, ScriptService, StoreService, Theme,
    default_quicklinks, migrate_legacy_identifier,
};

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

use std::path::Path;

use commandeer_core::palette::ActionItem;

pub fn menu() -> Vec<ActionItem> {
    let item = |id: &str, label: &str, shortcut: Option<&str>| ActionItem {
        id: id.into(),
        label: label.into(),
        shortcut: shortcut.map(str::to_owned),
        icon: None,
        has_handler: true,
        submenu: Vec::new(),
    };
    vec![
        item("open", "Open file", Some("Enter")),
        item("reveal", "Reveal in File Explorer", Some("R")),
        ActionItem {
            has_handler: false,
            submenu: vec![
                item("copy-path", "Copy Full Path", None),
                item("copy-name", "Copy File Name", None),
                item("copy-dir", "Copy Containing Folder", None),
            ],
            ..item("copy", "Copy…", Some("C"))
        },
    ]
}

pub fn copy_text(action: &str, value: &str) -> Option<String> {
    let path = Path::new(value);
    match action {
        "copy-path" => Some(value.to_owned()),
        "copy-name" => Some(path.file_name()?.to_string_lossy().into_owned()),
        "copy-dir" => Some(path.parent()?.to_string_lossy().into_owned()),
        _ => None,
    }
}

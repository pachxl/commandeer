//! Windows AppsFolder discovery and ShellExecute, adapted from the reference launcher.

use std::{collections::HashSet, path::PathBuf};

use windows::{
    Win32::{
        System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize},
        UI::{
            Shell::{
                BHID_EnumItems, IEnumShellItems, IShellItem, SHCreateItemFromParsingName, SIGDN,
                SIGDN_NORMALDISPLAY, SIGDN_PARENTRELATIVEPARSING, ShellExecuteW,
            },
            WindowsAndMessaging::SW_SHOWNORMAL,
        },
    },
    core::{PCWSTR, w},
};

#[derive(Debug)]
pub struct AppEntry {
    pub name: String,
    pub path: String,
    pub name_lowercase: String,
}

impl AppEntry {
    fn new(name: String, path: String) -> Self {
        Self {
            name_lowercase: name.to_lowercase(),
            name,
            path,
        }
    }
}

struct Apartment;

impl Apartment {
    fn enter() -> windows::core::Result<Self> {
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()? };
        Ok(Self)
    }
}

impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe { CoUninitialize() };
    }
}

pub fn installed_apps() -> Vec<AppEntry> {
    let mut apps = apps_folder()
        .filter(|apps| !apps.is_empty())
        .unwrap_or_else(start_menu);
    apps.sort_by(|a, b| a.name_lowercase.cmp(&b.name_lowercase));
    apps
}

fn apps_folder() -> Option<Vec<AppEntry>> {
    let _apartment = Apartment::enter().ok()?;
    let mut apps = Vec::new();
    unsafe {
        let folder: IShellItem = SHCreateItemFromParsingName(w!("shell:AppsFolder"), None).ok()?;
        let enumerator: IEnumShellItems = folder.BindToHandler(None, &BHID_EnumItems).ok()?;
        loop {
            let mut items = [None];
            let mut fetched = 0;
            if enumerator.Next(&mut items, Some(&mut fetched)).is_err() || fetched == 0 {
                break;
            }
            let Some(item) = items[0].take() else { break };
            let Some(name) = display_name(&item, SIGDN_NORMALDISPLAY) else {
                continue;
            };
            let Some(path) = display_name(&item, SIGDN_PARENTRELATIVEPARSING) else {
                continue;
            };
            apps.push(AppEntry::new(name, format!("shell:AppsFolder\\{path}")));
        }
    }
    Some(apps)
}

fn display_name(item: &IShellItem, kind: SIGDN) -> Option<String> {
    unsafe {
        let wide = item.GetDisplayName(kind).ok()?;
        let name = wide.to_string().ok();
        CoTaskMemFree(Some(wide.0.cast()));
        name.filter(|name| !name.is_empty())
    }
}

fn start_menu() -> Vec<AppEntry> {
    let mut seen = HashSet::new();
    let mut apps = Vec::new();
    for base in ["APPDATA", "PROGRAMDATA"]
        .into_iter()
        .filter_map(std::env::var_os)
    {
        let directory = PathBuf::from(base).join("Microsoft/Windows/Start Menu/Programs");
        for entry in walkdir::WalkDir::new(directory)
            .max_depth(3)
            .into_iter()
            .flatten()
        {
            let path = entry.path();
            let extension = path.extension().and_then(|value| value.to_str());
            if !extension.is_some_and(|value| {
                value.eq_ignore_ascii_case("lnk") || value.eq_ignore_ascii_case("url")
            }) {
                continue;
            }
            let Some(name) = path.file_stem().and_then(|value| value.to_str()) else {
                continue;
            };
            if seen.insert(name.to_lowercase()) {
                apps.push(AppEntry::new(
                    name.to_owned(),
                    path.to_string_lossy().replace('\\', "/"),
                ));
            }
        }
    }
    apps
}

pub fn launch(path: &str) -> anyhow::Result<()> {
    shell_open(&path.replace('/', "\\"))
}

pub fn open_url(url: &str) -> anyhow::Result<()> {
    shell_open(url)
}

fn shell_open(target: &str) -> anyhow::Result<()> {
    let _apartment = Apartment::enter()?;
    let wide: Vec<_> = target.encode_utf16().chain([0]).collect();
    let result =
        unsafe { ShellExecuteW(None, None, PCWSTR(wide.as_ptr()), None, None, SW_SHOWNORMAL) };
    anyhow::ensure!(
        result.0 as isize > 32,
        "Failed to launch application (code {})",
        result.0 as isize
    );
    Ok(())
}

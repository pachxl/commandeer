#![cfg(target_os = "windows")]
//! Opt-in Windows integration harness for real legacy WebView2 preference
//! extraction.
//!
//! Unlike `tests/preflight.rs`, these tests launch the real WebView2 runtime
//! to populate a synthetic, isolated temporary user data folder, close the
//! fixture so LevelDB flushes/unlocks, and then invoke the actual
//! `commandeer-preflight` helper binary (CLI + production `WebView2Extractor` +
//! `PreferenceBridge`) against that temporary profile. Nothing reads or writes
//! production app data, the clipboard, or registry state, and no installer is
//! executed.
//!
//! Tauri origin reference:
//! - `src-tauri/Cargo.lock` pins `tauri 2.10.3` and `tauri-utils 2.8.3`.
//! - `tauri-2.10.3/src/manager/mod.rs` (`tauri_protocol_url`) maps Windows
//!   custom-protocol pages to `http://tauri.localhost` by default and to
//!   `https://tauri.localhost` when `use_https_scheme` is enabled.
//! - `tauri-utils-2.8.3/src/config.rs` (`WindowConfig::use_https_scheme`)
//!   defaults to `false` and warns that changing it changes the localStorage
//!   location.
//! - `src-tauri/tauri.conf.json` does not set `useHttpsScheme` on either
//!   window, so the configured legacy app origin is `http://tauri.localhost`.
//!
//! Run explicitly (the tests are `#[ignore]` so normal test runs stay
//! runtime-free) with an isolated target directory if Cargo is shared:
//!
//! ```text
//! cargo test --manifest-path native/crates/preflight/Cargo.toml \
//!   --target-dir <unique-temp-target> --test legacy_webview2_harness -- \
//!   --ignored --nocapture --test-threads=1
//! ```

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::fs::{self, File, OpenOptions};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::rc::Rc;
use std::time::{Duration, Instant};

use commandeer_preferences::{
    ALLOWLISTED_KEYS, KEY_ANTIGRAVITY_USAGE_VISIBLE, KEY_CLAUDE_USAGE_VISIBLE,
    KEY_CODEX_USAGE_VISIBLE, KEY_CONFIRM_SUPPRESSED, KEY_FRECENCY, KEY_GAME_MODE, KEY_LAST_COMMAND,
    KEY_SYSTEM_STATS_VISIBLE, KEY_WEB_SEARCH_VISIBLE, NativeUiPreferences, PreferenceBridge,
    WINDOWS_TAURI_ORIGIN, export_fingerprint,
};
use commandeer_preflight::{TAURI_ORIGIN, UDF_DIR_NAME, parse_cli};
use serde_json::{Value, json};
use tempfile::TempDir;
use webview2_com::{
    CoTaskMemPWSTR, CoreWebView2EnvironmentOptions, CreateCoreWebView2ControllerCompletedHandler,
    CreateCoreWebView2EnvironmentCompletedHandler, Microsoft::Web::WebView2::Win32::*,
    NavigationCompletedEventHandler, WebMessageReceivedEventHandler,
};
use windows::Win32::Foundation::{HINSTANCE, HWND, RECT};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, DispatchMessageW, MSG, PM_REMOVE, PeekMessageW,
    TranslateMessage, WINDOW_EX_STYLE, WS_POPUP,
};
use windows::core::{BOOL, Interface, PCWSTR, PWSTR, w};

const HTTP_ORIGIN: &str = "http://tauri.localhost";
const HTTPS_ORIGIN: &str = "https://tauri.localhost";
const SEED_MESSAGE_KIND: &str = "commandeer.fixture.seed.v1";
const FIXTURE_PAGE: &str = "commandeer-fixture.html";
const FIRST_NOW_MS: u64 = 1_765_000_000_000;
const SECOND_NOW_MS: u64 = 1_765_000_001_000;
const FIXTURE_BROWSER_ARGS: &str = concat!(
    "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection,CalculateNativeWinOcclusion ",
    "--disable-background-networking --disable-component-update --disable-sync ",
    "--disable-default-apps --disable-extensions --disable-domain-reliability ",
    "--disable-client-side-phishing-detection --no-first-run --no-default-browser-check ",
    "--disable-breakpad --disable-crash-reporter --metrics-recording-only ",
    "--host-resolver-rules=MAP * ~NOTFOUND, EXCLUDE tauri.localhost"
);

fn fixture_entries() -> BTreeMap<String, String> {
    let entries: BTreeMap<String, String> = [
        (KEY_GAME_MODE, "true"),
        (KEY_CLAUDE_USAGE_VISIBLE, "true"),
        (KEY_CODEX_USAGE_VISIBLE, "true"),
        (KEY_ANTIGRAVITY_USAGE_VISIBLE, "true"),
        (KEY_WEB_SEARCH_VISIBLE, "false"),
        (KEY_SYSTEM_STATS_VISIBLE, "false"),
        (
            KEY_FRECENCY,
            r#"{"builtin:calculator":{"visitCount":7,"lastVisitedAt":1764999999000},"builtin:notes":{"weight":2.5,"last":1764999900000}}"#,
        ),
        (
            KEY_CONFIRM_SUPPRESSED,
            r#"["delete-note","delete-quicklink"]"#,
        ),
        (KEY_LAST_COMMAND, "builtin:calculator"),
    ]
    .into_iter()
    .map(|(key, value)| (key.to_string(), value.to_string()))
    .collect();
    assert_eq!(entries.len(), 9);
    let actual: BTreeSet<&str> = entries.keys().map(String::as_str).collect();
    let expected: BTreeSet<&str> = ALLOWLISTED_KEYS.iter().copied().collect();
    assert_eq!(actual, expected);
    entries
}

struct Fixture {
    _temp: TempDir,
    root: PathBuf,
    data_dir: PathBuf,
    local_data_dir: PathBuf,
    udf_dir: PathBuf,
    state_path: PathBuf,
    export_path: PathBuf,
    report_first_path: PathBuf,
    report_second_path: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().expect("create synthetic fixture temp root");
        let root = temp.path().to_path_buf();
        let data_dir = root.join("roaming").join("dev.commandeer");
        let local_data_dir = root.join("local").join("dev.commandeer");
        // Resolve default state/export paths through the production CLI/config
        // resolver so renamed native-state/export files stay in sync with the
        // preflight crate.
        let resolved = parse_cli(vec![
            "--preflight".to_string(),
            "--data-dir".to_string(),
            data_dir.to_string_lossy().into_owned(),
            "--local-data-dir".to_string(),
            local_data_dir.to_string_lossy().into_owned(),
        ])
        .expect("parse synthetic fixture CLI")
        .resolve()
        .expect("resolve synthetic fixture config");
        assert_eq!(resolved.data_dir, data_dir);
        assert_eq!(resolved.local_data_dir, local_data_dir);
        assert_eq!(resolved.udf_dir, local_data_dir.join(UDF_DIR_NAME));
        let udf_dir = resolved.udf_dir;
        let state_path = resolved.state_path;
        let export_path = resolved.export_path;
        let report_first_path = root.join("preflight-report-first.json");
        let report_second_path = root.join("preflight-report-second.json");
        Self {
            _temp: temp,
            root,
            data_dir,
            local_data_dir,
            udf_dir,
            state_path,
            export_path,
            report_first_path,
            report_second_path,
        }
    }

    fn leveldb_path(&self) -> PathBuf {
        self.udf_dir
            .join("Default")
            .join("Local Storage")
            .join("leveldb")
    }

    fn read_leveldb_bytes(&self) -> BTreeMap<String, Vec<u8>> {
        let leveldb = self.leveldb_path();
        let mut files = BTreeMap::new();
        for entry in fs::read_dir(&leveldb).expect("read synthetic local storage leveldb") {
            let entry = entry.expect("read synthetic leveldb entry");
            let name = entry.file_name().to_string_lossy().into_owned();
            let metadata = entry.metadata().expect("stat synthetic leveldb entry");
            assert!(metadata.is_file(), "{name} must be a regular file");
            let bytes = fs::read(entry.path()).expect("read synthetic leveldb file");
            files.insert(name, bytes);
        }
        assert!(
            files.keys().any(|name| name == "CURRENT"),
            "fixture Local Storage leveldb lacks CURRENT"
        );
        assert!(
            files
                .keys()
                .any(|name| name.len() > "MANIFEST-".len() && name.starts_with("MANIFEST-")),
            "fixture Local Storage leveldb lacks MANIFEST-*"
        );
        files
    }
}

fn wide(value: &OsStr) -> Vec<u16> {
    value.encode_wide().chain(std::iter::once(0)).collect()
}

fn wide_str(value: &str) -> Vec<u16> {
    wide(OsStr::new(value))
}

fn take_com_string<F>(call: F) -> Result<String, String>
where
    F: FnOnce(&mut PWSTR) -> windows::core::Result<()>,
{
    let mut value = PWSTR::null();
    call(&mut value).map_err(|error| error.to_string())?;
    Ok(CoTaskMemPWSTR::from(value).to_string())
}

fn pump<T>(slot: &Rc<RefCell<Option<T>>>, deadline: Instant) -> Option<T> {
    let mut message = MSG::default();
    loop {
        if let Some(value) = slot.borrow_mut().take() {
            return Some(value);
        }
        if Instant::now() >= deadline {
            return None;
        }
        unsafe {
            while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
        if let Some(value) = slot.borrow_mut().take() {
            return Some(value);
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn set_once<T>(slot: &Rc<RefCell<Option<T>>>, value: T) {
    let mut guard = slot.borrow_mut();
    if guard.is_none() {
        *guard = Some(value);
    }
}

struct ComApartment;
impl ComApartment {
    fn init() -> Result<Self, String> {
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }
            .ok()
            .map_err(|error| format!("COM initialization failed: {error}"))?;
        Ok(Self)
    }
}
impl Drop for ComApartment {
    fn drop(&mut self) {
        unsafe { CoUninitialize() };
    }
}

struct HiddenWindow(HWND);
impl HiddenWindow {
    fn create() -> Result<Self, String> {
        let module = unsafe { GetModuleHandleW(None) }
            .map_err(|error| format!("GetModuleHandleW failed: {error}"))?;
        let hwnd = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("STATIC"),
                w!("commandeer-fixture"),
                WS_POPUP,
                -32000,
                -32000,
                1,
                1,
                None,
                None,
                Some(HINSTANCE(module.0)),
                None,
            )
        }
        .map_err(|error| format!("creating hidden fixture window failed: {error}"))?;
        Ok(Self(hwnd))
    }
}
impl Drop for HiddenWindow {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.0);
        }
    }
}

struct ControllerGuard(Option<ICoreWebView2Controller>);
impl ControllerGuard {
    fn new(controller: ICoreWebView2Controller) -> Self {
        Self(Some(controller))
    }
    fn controller(&self) -> &ICoreWebView2Controller {
        self.0.as_ref().expect("controller present")
    }
}
impl Drop for ControllerGuard {
    fn drop(&mut self) {
        if let Some(controller) = self.0.take() {
            unsafe {
                let _ = controller.Close();
            }
        }
    }
}

fn fixture_html(origin: &str, entries: &BTreeMap<String, String>) -> String {
    let entries_json = serde_json::to_string(entries).expect("fixture entries serialize");
    let origin_json = serde_json::to_string(origin).expect("fixture origin serializes");
    let expected_len = entries.len().to_string();
    let template = r#"<!doctype html>
<html>
<head>
<meta charset="utf-8">
<title>Commandeer fixture seeder</title>
</head>
<body>
<script>
(function () {
  var entries = __ENTRIES_JSON__;
  var payload = {
    kind: "__KIND__",
    origin: window.location.origin,
    originMatched: window.location.origin === __ORIGIN_JSON__,
    expectedKeys: __EXPECTED_LEN__,
    localStorageLength: -1,
    ok: false
  };
  try {
    for (var key in entries) {
      if (Object.prototype.hasOwnProperty.call(entries, key)) {
        window.localStorage.setItem(key, entries[key]);
      }
    }
    payload.localStorageLength = window.localStorage.length;
    payload.ok = payload.originMatched && payload.localStorageLength === payload.expectedKeys;
  } catch (error) {
    payload.error = String(error);
  }
  window.chrome.webview.postMessage(payload);
})();
</script>
</body>
</html>
"#;
    template
        .replace("__ENTRIES_JSON__", &entries_json)
        .replace("__KIND__", SEED_MESSAGE_KIND)
        .replace("__ORIGIN_JSON__", &origin_json)
        .replace("__EXPECTED_LEN__", &expected_len)
}

fn run_fixture_webview(
    udf_dir: &Path,
    web_dir: &Path,
    origin: &str,
    timeout: Duration,
) -> Result<String, String> {
    let deadline = Instant::now() + timeout;
    let _com = ComApartment::init()?;
    (|| -> Result<String, String> {
        let window = HiddenWindow::create()?;
        let options = CoreWebView2EnvironmentOptions::default();
        unsafe {
            options.set_additional_browser_arguments(FIXTURE_BROWSER_ARGS.to_string());
            options.set_are_browser_extensions_enabled(false);
            options.set_exclusive_user_data_folder_access(true);
            options.set_is_custom_crash_reporting_enabled(false);
            options.set_allow_single_sign_on_using_os_primary_account(false);
        }

        let udf_wide = wide(udf_dir.as_os_str());
        let env_slot: Rc<RefCell<Option<Result<ICoreWebView2Environment, String>>>> =
            Rc::new(RefCell::new(None));
        let environment_handler = {
            let slot = env_slot.clone();
            CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(
                move |error_code, env| {
                    let result = match (error_code, env) {
                        (Ok(()), Some(env)) => Ok(env),
                        (Err(error), _) => {
                            Err(format!("fixture environment creation failed: {error}"))
                        }
                        (Ok(()), None) => {
                            Err("fixture environment creation returned no environment".to_string())
                        }
                    };
                    set_once(&slot, result);
                    Ok(())
                },
            ))
        };
        unsafe {
            CreateCoreWebView2EnvironmentWithOptions(
                PCWSTR::null(),
                PCWSTR(udf_wide.as_ptr()),
                &ICoreWebView2EnvironmentOptions::from(options),
                &environment_handler,
            )
            .map_err(|error| format!("CreateCoreWebView2EnvironmentWithOptions failed: {error}"))?;
        }
        let environment = match pump(&env_slot, deadline) {
            Some(Ok(environment)) => environment,
            Some(Err(message)) => return Err(message),
            None => return Err("fixture WebView2 environment timed out".to_string()),
        };

        let controller_slot: Rc<RefCell<Option<Result<ICoreWebView2Controller, String>>>> =
            Rc::new(RefCell::new(None));
        let controller_handler = {
            let slot = controller_slot.clone();
            CreateCoreWebView2ControllerCompletedHandler::create(Box::new(
                move |error_code, controller| {
                    let result = match (error_code, controller) {
                        (Ok(()), Some(controller)) => Ok(controller),
                        (Err(error), _) => {
                            Err(format!("fixture controller creation failed: {error}"))
                        }
                        (Ok(()), None) => {
                            Err("fixture controller creation returned no controller".to_string())
                        }
                    };
                    set_once(&slot, result);
                    Ok(())
                },
            ))
        };
        unsafe {
            environment
                .CreateCoreWebView2Controller(window.0, &controller_handler)
                .map_err(|error| format!("CreateCoreWebView2Controller failed: {error}"))?;
        }
        let controller = match pump(&controller_slot, deadline) {
            Some(Ok(controller)) => controller,
            Some(Err(message)) => return Err(message),
            None => return Err("fixture WebView2 controller timed out".to_string()),
        };
        let controller_guard = ControllerGuard::new(controller);
        let controller = controller_guard.controller();
        unsafe {
            controller
                .SetBounds(RECT {
                    left: 0,
                    top: 0,
                    right: 1,
                    bottom: 1,
                })
                .map_err(|error| format!("setting fixture WebView2 bounds failed: {error}"))?;
            controller
                .SetIsVisible(true)
                .map_err(|error| format!("setting fixture WebView2 visibility failed: {error}"))?;
        }
        let webview = unsafe { controller.CoreWebView2() }
            .map_err(|error| format!("fixture CoreWebView2 failed: {error}"))?;
        let settings = unsafe { webview.Settings() }
            .map_err(|error| format!("fixture WebView2 Settings failed: {error}"))?;
        unsafe {
            settings
                .SetIsScriptEnabled(true)
                .map_err(|error| format!("enabling fixture script failed: {error}"))?;
            settings
                .SetIsWebMessageEnabled(true)
                .map_err(|error| format!("enabling fixture web message failed: {error}"))?;
            settings
                .SetAreDefaultScriptDialogsEnabled(false)
                .map_err(|error| format!("disabling fixture script dialogs failed: {error}"))?;
            settings
                .SetAreDevToolsEnabled(false)
                .map_err(|error| format!("disabling fixture devtools failed: {error}"))?;
            settings
                .SetAreDefaultContextMenusEnabled(false)
                .map_err(|error| format!("disabling fixture context menus failed: {error}"))?;
        }

        let webview3: ICoreWebView2_3 = webview
            .cast()
            .map_err(|error| format!("fixture folder mapping unsupported: {error}"))?;
        let web_dir_wide = wide(web_dir.as_os_str());
        unsafe {
            webview3
                .SetVirtualHostNameToFolderMapping(
                    w!("tauri.localhost"),
                    PCWSTR(web_dir_wide.as_ptr()),
                    COREWEBVIEW2_HOST_RESOURCE_ACCESS_KIND_DENY_CORS,
                )
                .map_err(|error| format!("SetVirtualHostNameToFolderMapping failed: {error}"))?;
        }

        let result_slot: Rc<RefCell<Option<Result<String, String>>>> = Rc::new(RefCell::new(None));
        {
            let slot = result_slot.clone();
            let handler = WebMessageReceivedEventHandler::create(Box::new(move |_sender, args| {
                let Some(args) = args else {
                    set_once(
                        &slot,
                        Err("fixture web message received without args".to_string()),
                    );
                    return Ok(());
                };
                let raw = match take_com_string(|value| unsafe { args.WebMessageAsJson(value) }) {
                    Ok(raw) => Ok(raw),
                    Err(error) => Err(format!("reading fixture web message failed: {error}")),
                };
                set_once(&slot, raw);
                Ok(())
            }));
            let mut token = 0;
            unsafe { webview.add_WebMessageReceived(&handler, &mut token) }
                .map_err(|error| format!("add_WebMessageReceived failed: {error}"))?;
        }
        {
            let slot = result_slot.clone();
            let handler =
                NavigationCompletedEventHandler::create(Box::new(move |_sender, args| {
                    let Some(args) = args else {
                        set_once(
                            &slot,
                            Err("fixture navigation completed without args".to_string()),
                        );
                        return Ok(());
                    };
                    let mut success = BOOL::default();
                    let ok = unsafe { args.IsSuccess(&mut success) }.is_ok() && success.as_bool();
                    if !ok {
                        let mut status = COREWEBVIEW2_WEB_ERROR_STATUS_UNKNOWN;
                        let status = unsafe { args.WebErrorStatus(&mut status) }
                            .ok()
                            .map(|_| status)
                            .unwrap_or(status);
                        set_once(
                            &slot,
                            Err(format!("fixture navigation failed ({status:?})")),
                        );
                    }
                    Ok(())
                }));
            let mut token = 0;
            unsafe { webview.add_NavigationCompleted(&handler, &mut token) }
                .map_err(|error| format!("add_NavigationCompleted failed: {error}"))?;
        }

        let url = format!("{origin}/{FIXTURE_PAGE}");
        let url_wide = wide_str(&url);
        unsafe {
            webview
                .Navigate(PCWSTR(url_wide.as_ptr()))
                .map_err(|error| format!("fixture Navigate failed: {error}"))?;
        }

        let message = match pump(&result_slot, deadline) {
            Some(result) => result?,
            None => return Err("fixture page timed out before posting seed result".to_string()),
        };
        // Give the renderer a moment to settle before ControllerGuard::drop
        // calls Close(), which flushes localStorage to LevelDB.
        std::thread::sleep(Duration::from_millis(200));
        Ok(message)
    })()
}

fn validate_seed_payload(raw: &str, expected_origin: &str, expected_count: usize) -> Value {
    let payload: Value = serde_json::from_str(raw)
        .unwrap_or_else(|error| panic!("fixture seed result was not JSON ({error}): {raw}"));
    assert_eq!(
        payload["kind"], SEED_MESSAGE_KIND,
        "unexpected fixture message: {payload}"
    );
    assert_eq!(
        payload["origin"], expected_origin,
        "fixture page did not run at expected origin: {payload}"
    );
    assert_eq!(
        payload["originMatched"], true,
        "fixture page origin check failed: {payload}"
    );
    assert_eq!(
        payload["localStorageLength"], expected_count,
        "fixture page must hold exactly the allowlisted entries: {payload}"
    );
    assert_eq!(
        payload["ok"], true,
        "fixture page failed to seed local storage: {payload}"
    );
    assert!(
        payload.get("error").is_none(),
        "fixture page reported an error: {payload}"
    );
    payload
}

fn populate_fixture_origin(
    local_data_dir: &Path,
    origin: &str,
    entries: &BTreeMap<String, String>,
) -> Value {
    assert!(
        origin == HTTP_ORIGIN || origin == HTTPS_ORIGIN,
        "fixture only supports the two Tauri origin settings"
    );
    // WebView2 treats the path passed to
    // CreateCoreWebView2EnvironmentWithOptions as the user-data parent and
    // creates its own `EBWebView` child (`<local_data_dir>/EBWebView/Default/...`),
    // matching Tauri's legacy profile layout and what the helper snapshots.
    fs::create_dir_all(local_data_dir).expect("create synthetic fixture local data directory");
    let web_dir = tempfile::Builder::new()
        .prefix("commandeer-fixture-web-")
        .tempdir()
        .expect("create fixture web directory");
    fs::write(
        web_dir.path().join(FIXTURE_PAGE),
        fixture_html(origin, entries),
    )
    .expect("write fixture seed page");
    let raw = run_fixture_webview(
        local_data_dir,
        web_dir.path(),
        origin,
        Duration::from_secs(30),
    )
    .unwrap_or_else(|error| panic!("fixture WebView2 seed failed: {error}"));
    drop(web_dir);
    validate_seed_payload(&raw, origin, entries.len())
}

fn wait_for_quiescent_leveldb(leveldb: &Path, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    let mut last_error = String::from("leveldb directory not checked yet");
    loop {
        match fs::read_dir(leveldb) {
            Ok(entries) => {
                let names: Vec<String> = entries
                    .map(|entry| entry.expect("read fixture leveldb entry"))
                    .filter(|entry| entry.metadata().map(|m| m.is_file()).unwrap_or(false))
                    .map(|entry| entry.file_name().to_string_lossy().into_owned())
                    .collect();
                let has_current = names.iter().any(|name| name == "CURRENT");
                let has_manifest = names.iter().any(|name| {
                    name.len() > "MANIFEST-".len()
                        && name.to_ascii_uppercase().starts_with("MANIFEST-")
                });
                if has_current && has_manifest {
                    let mut unlocked = true;
                    for name in &names {
                        match OpenOptions::new()
                            .read(true)
                            .share_mode(0)
                            .open(leveldb.join(name))
                        {
                            Ok(_) => {}
                            Err(error) => {
                                unlocked = false;
                                last_error = format!("{name} still locked: {error}");
                                break;
                            }
                        }
                    }
                    if unlocked {
                        // Require two consecutive clean checks so a closing
                        // WebView2 process cannot race the snapshot.
                        std::thread::sleep(Duration::from_millis(150));
                        let mut still_unlocked = true;
                        for name in &names {
                            if OpenOptions::new()
                                .read(true)
                                .share_mode(0)
                                .open(leveldb.join(name))
                                .is_err()
                            {
                                still_unlocked = false;
                                break;
                            }
                        }
                        if still_unlocked {
                            return;
                        }
                    }
                } else {
                    last_error = "fixture leveldb lacks CURRENT or MANIFEST-*".to_string();
                }
            }
            Err(error) => {
                last_error = format!("fixture leveldb directory unavailable: {error}");
            }
        }
        if Instant::now() >= deadline {
            panic!(
                "fixture WebView2 profile did not flush/unlock within {}s: {last_error}",
                timeout.as_secs()
            );
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn helper_args(fixture: &Fixture, report_path: &Path, now_ms: u64) -> Vec<String> {
    vec![
        "--preflight".to_string(),
        "--install-dir".to_string(),
        fixture.root.join("install").to_string_lossy().into_owned(),
        "--legacy-version".to_string(),
        "1.0.0-synthetic-fixture".to_string(),
        "--data-dir".to_string(),
        fixture.data_dir.to_string_lossy().into_owned(),
        "--local-data-dir".to_string(),
        fixture.local_data_dir.to_string_lossy().into_owned(),
        "--report".to_string(),
        report_path.to_string_lossy().into_owned(),
        "--now-ms".to_string(),
        now_ms.to_string(),
    ]
}

struct HelperRun {
    status: ExitStatus,
    stdout: String,
    stderr: String,
}

fn run_helper(args: &[String], label: &str, timeout: Duration) -> HelperRun {
    let log_dir = tempfile::Builder::new()
        .prefix("commandeer-preflight-harness-log-")
        .tempdir()
        .expect("create helper log directory");
    let stdout_path = log_dir.path().join(format!("{label}.stdout"));
    let stderr_path = log_dir.path().join(format!("{label}.stderr"));
    let stdout = File::create(&stdout_path).expect("create helper stdout log");
    let stderr = File::create(&stderr_path).expect("create helper stderr log");
    let binary = env!("CARGO_BIN_EXE_commandeer-preflight");
    let mut child = Command::new(binary)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::from(stdout))
        .stderr(Stdio::from(stderr))
        .spawn()
        .unwrap_or_else(|error| panic!("failed to spawn {binary}: {error}"));
    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait().expect("poll helper process") {
            Some(status) => break status,
            None if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                let stdout = fs::read_to_string(&stdout_path).unwrap_or_default();
                let stderr = fs::read_to_string(&stderr_path).unwrap_or_default();
                panic!(
                    "helper timed out after {}s\nstdout:\n{stdout}\nstderr:\n{stderr}",
                    timeout.as_secs()
                );
            }
            None => std::thread::sleep(Duration::from_millis(50)),
        }
    };
    let stdout = fs::read_to_string(&stdout_path).unwrap_or_default();
    let stderr = fs::read_to_string(&stderr_path).unwrap_or_default();
    HelperRun {
        status,
        stdout,
        stderr,
    }
}

fn read_json(path: &Path) -> Value {
    let bytes = fs::read(path).unwrap_or_else(|error| panic!("read {}: {error}", path.display()));
    serde_json::from_slice(&bytes)
        .unwrap_or_else(|error| panic!("parse {} as JSON: {error}", path.display()))
}

fn assert_expected_native_state(
    fixture: &Fixture,
    updated_at_ms: u64,
    expected_export_fingerprint: &str,
) {
    let bridge = PreferenceBridge::new(&fixture.state_path, &fixture.export_path, TAURI_ORIGIN);
    let state = bridge
        .load_native(updated_at_ms)
        .expect("load migrated native state")
        .expect("native state exists after helper run");
    assert_eq!(state.updated_at_ms, updated_at_ms);
    assert!(state.preferences.game_mode);
    assert!(state.preferences.visibility.claude_usage);
    assert!(state.preferences.visibility.codex_usage);
    assert!(state.preferences.visibility.antigravity_usage);
    assert!(!state.preferences.visibility.web_search);
    assert!(!state.preferences.visibility.system_stats);
    let frecency: Vec<(&str, f64, f64)> = state
        .preferences
        .frecency
        .entries()
        .iter()
        .map(|(id, entry)| (id.as_str(), entry.visit_count, entry.last_visited_at))
        .collect();
    assert_eq!(
        frecency,
        vec![
            ("builtin:calculator", 7.0, 1_764_999_999_000.0),
            ("builtin:notes", 3.0, 1_764_999_900_000.0),
        ]
    );
    assert_eq!(
        state.preferences.last_command.as_deref(),
        Some("builtin:calculator")
    );
    assert_eq!(
        state.preferences.suppressed_confirmations,
        vec!["delete-note".to_string(), "delete-quicklink".to_string()]
    );
    let import = state.import.expect("import provenance present");
    assert_eq!(import.export_fingerprint, expected_export_fingerprint);
    assert_eq!(import.exported_at_ms, FIRST_NOW_MS);
    assert_eq!(import.imported_at_ms, FIRST_NOW_MS);
    assert_eq!(import.origin, TAURI_ORIGIN);
    assert!(
        !bridge.journal_path().exists(),
        "preference journal must be removed after successful import"
    );
    assert!(
        !bridge.backup_path().exists(),
        "backup must not be created for a fresh first import"
    );
}

#[test]
#[ignore = "launches a synthetic WebView2 fixture and the real preflight helper binary; run explicitly on Windows desktop"]
fn synthetic_legacy_http_profile_migrates_once_and_second_run_preserves() {
    assert_eq!(TAURI_ORIGIN, HTTP_ORIGIN);
    assert_eq!(WINDOWS_TAURI_ORIGIN, HTTP_ORIGIN);
    let fixture = Fixture::new();
    let entries = fixture_entries();

    let payload = populate_fixture_origin(&fixture.local_data_dir, HTTP_ORIGIN, &entries);
    assert_eq!(payload["localStorageLength"], 9);
    wait_for_quiescent_leveldb(&fixture.leveldb_path(), Duration::from_secs(30));
    let original_local_storage_before = fixture.read_leveldb_bytes();
    eprintln!(
        "HTTP fixture seeded {} leveldb files at {} (profile bytes={})",
        original_local_storage_before.len(),
        HTTP_ORIGIN,
        original_local_storage_before
            .values()
            .map(Vec::len)
            .sum::<usize>()
    );

    let first_args = helper_args(&fixture, &fixture.report_first_path, FIRST_NOW_MS);
    let first = run_helper(&first_args, "first", Duration::from_secs(90));
    eprintln!(
        "first helper run: status={:?}\nstdout: {}\nstderr: {}",
        first.status,
        first.stdout.trim(),
        first.stderr.trim()
    );
    assert!(
        first.status.success(),
        "first helper run failed: status={:?}\nstdout:\n{}\nstderr:\n{}",
        first.status,
        first.stdout,
        first.stderr
    );
    assert!(
        first.stdout.contains("legacy-profile-imported"),
        "unexpected first helper stdout: {}",
        first.stdout
    );
    assert_eq!(
        fixture.read_leveldb_bytes(),
        original_local_storage_before,
        "legacy Local Storage bytes must be unchanged after helper extraction"
    );

    let first_report = read_json(&fixture.report_first_path);
    assert_eq!(first_report["ok"], true, "first report: {first_report}");
    assert_eq!(first_report["action"], "legacy-profile-imported");
    assert_eq!(first_report["origin"], HTTP_ORIGIN);
    assert_eq!(first_report["profilePresent"], true);
    assert_eq!(first_report["localStoragePresent"], true);
    assert_eq!(first_report["checkedAtMs"], FIRST_NOW_MS);
    assert_eq!(first_report["warnings"], json!([]));
    assert_eq!(first_report["ignoredEntries"], 0);
    assert_eq!(first_report["error"], Value::Null);
    let snapshot = &first_report["snapshot"];
    assert_eq!(snapshot["extractedEntries"], 9);
    assert_eq!(snapshot["droppedNonAllowlisted"], 0);
    assert!(
        snapshot["filesCopied"].as_u64().unwrap() >= 2,
        "expected snapshot files: {snapshot}"
    );
    assert!(
        snapshot["bytesCopied"].as_u64().unwrap() > 0,
        "expected snapshot bytes: {snapshot}"
    );
    assert_eq!(
        snapshot["contentDigest"].as_str().unwrap().len(),
        16,
        "expected 16 hex digest chars: {snapshot}"
    );
    let first_migration = &first_report["migration"];
    assert_eq!(first_migration["exportedAtMs"], FIRST_NOW_MS);
    assert_eq!(first_migration["importedAtMs"], FIRST_NOW_MS);
    assert_eq!(first_migration["nativeUpdatedAtMs"], FIRST_NOW_MS);
    assert_eq!(first_migration["previousStateReplaced"], false);
    assert_eq!(first_migration["interruptionRecovered"], false);
    assert_eq!(first_migration["staleReason"], Value::Null);
    let first_report_text = fs::read_to_string(&fixture.report_first_path).unwrap();
    for secret in [
        "builtin:calculator",
        "delete-quicklink",
        "1764999999000",
        "commandeer:gamemode",
    ] {
        assert!(
            !first_report_text.contains(secret),
            "report unexpectedly exposed preference data {secret:?}"
        );
    }

    let export_bytes = fs::read(&fixture.export_path).expect("read raw export");
    let export_json: Value = serde_json::from_slice(&export_bytes).expect("parse raw export");
    assert_eq!(export_json["origin"], HTTP_ORIGIN);
    assert_eq!(export_json["exportedAtMs"], FIRST_NOW_MS);
    let exported_entries: BTreeMap<String, String> =
        serde_json::from_value(export_json["entries"].clone()).expect("parse export entries");
    assert_eq!(exported_entries, entries);
    let export_fp = export_fingerprint(&export_bytes);
    assert_eq!(first_migration["exportFingerprint"], export_fp);
    assert_expected_native_state(&fixture, FIRST_NOW_MS, &export_fp);
    let state_bytes_after_first =
        fs::read(&fixture.state_path).expect("read native state after first run");
    let export_bytes_after_first = export_bytes.clone();

    let second_args = helper_args(&fixture, &fixture.report_second_path, SECOND_NOW_MS);
    let second = run_helper(&second_args, "second", Duration::from_secs(30));
    eprintln!(
        "second helper run: status={:?}\nstdout: {}\nstderr: {}",
        second.status,
        second.stdout.trim(),
        second.stderr.trim()
    );
    assert!(
        second.status.success(),
        "second helper run failed: status={:?}\nstdout:\n{}\nstderr:\n{}",
        second.status,
        second.stdout,
        second.stderr
    );
    assert!(
        second.stdout.contains("stale-export-preserved"),
        "unexpected second helper stdout: {}",
        second.stdout
    );

    let second_report = read_json(&fixture.report_second_path);
    assert_eq!(second_report["ok"], true, "second report: {second_report}");
    assert_eq!(second_report["action"], "stale-export-preserved");
    assert_eq!(second_report["origin"], HTTP_ORIGIN);
    assert_eq!(second_report["checkedAtMs"], SECOND_NOW_MS);
    assert_eq!(second_report["profilePresent"], false);
    assert_eq!(second_report["localStoragePresent"], false);
    assert_eq!(second_report["snapshot"], Value::Null);
    assert_eq!(second_report["error"], Value::Null);
    let second_migration = &second_report["migration"];
    assert_eq!(second_migration["exportFingerprint"], export_fp);
    assert_eq!(second_migration["exportedAtMs"], FIRST_NOW_MS);
    assert_eq!(second_migration["importedAtMs"], Value::Null);
    assert_eq!(second_migration["nativeUpdatedAtMs"], FIRST_NOW_MS);
    assert_eq!(second_migration["previousStateReplaced"], false);
    assert_eq!(second_migration["interruptionRecovered"], false);
    assert_eq!(second_migration["staleReason"], "already-imported");

    assert_eq!(
        fs::read(&fixture.state_path).unwrap(),
        state_bytes_after_first,
        "native state bytes must be unchanged by the second helper run"
    );
    assert_eq!(
        fs::read(&fixture.export_path).unwrap(),
        export_bytes_after_first,
        "raw export bytes must be unchanged by the second helper run"
    );
    assert_eq!(
        fixture.read_leveldb_bytes(),
        original_local_storage_before,
        "legacy Local Storage bytes must remain unchanged after the second helper run"
    );
    assert_expected_native_state(&fixture, FIRST_NOW_MS, &export_fp);

    eprintln!(
        "HTTP legacy extraction verified: 9/9 entries migrated, native state preserved, \
         original local storage bytes unchanged across two helper runs."
    );
}

#[test]
#[ignore = "launches a synthetic WebView2 fixture and the real preflight helper binary; run explicitly on Windows desktop"]
fn https_origin_fixture_records_configured_http_extractor_behavior() {
    let fixture = Fixture::new();
    let entries = fixture_entries();

    let payload = populate_fixture_origin(&fixture.local_data_dir, HTTPS_ORIGIN, &entries);
    assert_eq!(payload["origin"], HTTPS_ORIGIN);
    assert_eq!(payload["localStorageLength"], 9);
    wait_for_quiescent_leveldb(&fixture.leveldb_path(), Duration::from_secs(30));
    let original_local_storage_before = fixture.read_leveldb_bytes();
    eprintln!(
        "HTTPS fixture seeded {} leveldb files at {} (profile bytes={})",
        original_local_storage_before.len(),
        HTTPS_ORIGIN,
        original_local_storage_before
            .values()
            .map(Vec::len)
            .sum::<usize>()
    );

    let args = helper_args(&fixture, &fixture.report_first_path, FIRST_NOW_MS);
    let run = run_helper(&args, "https-reference", Duration::from_secs(90));
    eprintln!(
        "HTTPS fixture helper run: status={:?}\nstdout: {}\nstderr: {}",
        run.status,
        run.stdout.trim(),
        run.stderr.trim()
    );
    assert!(
        run.status.success(),
        "helper failed against https-origin fixture: status={:?}\nstdout:\n{}\nstderr:\n{}",
        run.status,
        run.stdout,
        run.stderr
    );
    assert_eq!(
        fixture.read_leveldb_bytes(),
        original_local_storage_before,
        "legacy Local Storage bytes must be unchanged after the HTTPS-origin diagnostic"
    );

    // Observed with the current fixed-http extractor: WebView2 keeps
    // https://tauri.localhost localStorage separate from the configured
    // http://tauri.localhost origin. The helper succeeds but extracts zero
    // entries and imports default preferences rather than failing. The legacy
    // Tauri config in this repository uses the default http scheme, so this is
    // a diagnostic of the non-default useHttpsScheme=True setting, not the
    // migration path for the shipped reference app.
    let report = read_json(&fixture.report_first_path);
    assert_eq!(report["ok"], true, "HTTPS diagnostic report: {report}");
    assert_eq!(report["action"], "legacy-profile-imported");
    assert_eq!(report["origin"], HTTP_ORIGIN);
    assert_eq!(report["snapshot"]["extractedEntries"], 0);
    assert_eq!(report["snapshot"]["droppedNonAllowlisted"], 0);

    let export_json = read_json(&fixture.export_path);
    assert_eq!(export_json["origin"], HTTP_ORIGIN);
    assert_eq!(export_json["entries"], json!({}));
    let bridge = PreferenceBridge::new(&fixture.state_path, &fixture.export_path, TAURI_ORIGIN);
    let state = bridge
        .load_native(FIRST_NOW_MS)
        .expect("load diagnostic native state")
        .expect("diagnostic native state exists");
    assert_eq!(state.preferences, NativeUiPreferences::default());
    eprintln!(
        "Observed HTTPS-origin behavior: helper exited 0, extracted 0/9 http-origin entries, \
         imported default native preferences, and left original local storage bytes unchanged. \
         Tauri's default (and this repository's legacy config) is http://tauri.localhost."
    );
}

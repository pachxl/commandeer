//! Native WebView2 extraction over a disposable snapshot.
//!
//! Security boundary:
//! - The WebView2 runtime only ever opens the disposable snapshot's
//!   `EBWebView` profile, never the original app profile.
//! - A fixed embedded HTML page is served from a fresh temp directory mapped
//!   to the official own origin host `tauri.localhost` with
//!   `SetVirtualHostNameToFolderMapping`; the page is navigated as
//!   `http://tauri.localhost/commandeer-preflight.html`.
//! - The page reads only the fixed nine-key allowlist from `localStorage` and
//!   posts one JSON object back through WebView2's web message channel.
//! - No caller-supplied URL, page, path, script or arbitrary origin is ever
//!   accepted. Navigation away from the own origin, new windows, permissions
//!   and network resource requests are cancelled or returned 403.
//! - Every phase has a single deadline; timeout, protocol mismatch, runtime
//!   failure or malformed allowlist data fails closed.
//!
//! This module is installer-only and is not linked into the GPUI runtime.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fs;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::rc::Rc;
use std::time::{Duration, Instant};

use commandeer_preferences::{ALLOWLISTED_KEYS, MAX_ENTRY_VALUE_BYTES, is_allowlisted_key};
use serde::Deserialize;
use webview2_com::{
    CoTaskMemPWSTR, CoreWebView2EnvironmentOptions, CreateCoreWebView2ControllerCompletedHandler,
    CreateCoreWebView2EnvironmentCompletedHandler, Microsoft::Web::WebView2::Win32::*,
    NavigationCompletedEventHandler, NavigationStartingEventHandler,
    NewWindowRequestedEventHandler, PermissionRequestedEventHandler, ProcessFailedEventHandler,
    WebMessageReceivedEventHandler, WebResourceRequestedEventHandler,
};
use windows::Win32::Foundation::{HINSTANCE, HWND, RECT};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, DispatchMessageW, MSG, PM_REMOVE, PeekMessageW,
    TranslateMessage, WINDOW_EX_STYLE, WS_POPUP,
};
use windows::core::{BOOL, Interface, PCWSTR, PWSTR, w};

use crate::config::TAURI_ORIGIN;
use crate::error::PreflightError;
use crate::extractor::{EXTRACT_MESSAGE_KIND, ExtractedEntries};

const PREFLIGHT_FILE_NAME: &str = "commandeer-preflight.html";
const PREFLIGHT_URL: &str = "http://tauri.localhost/commandeer-preflight.html";
const MAX_WEB_MESSAGE_BYTES: usize = 8 * 1024 * 1024;
const ENVIRONMENT_OVERRIDES: &[&str] = &[
    "WEBVIEW2_USER_DATA_FOLDER",
    "WEBVIEW2_BROWSER_EXECUTABLE_FOLDER",
    "WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS",
    "WEBVIEW2_WAIT_FOR_SCRIPT_DEBUGGER",
    "WEBVIEW2_PIPE_FOR_SCRIPT_DEBUGGER",
];

// Deliberately conservative browser arguments: no background networking,
// component updates, extensions, sync, crash reporting or DNS resolution for
// anything except the folder-mapped own host.
const BROWSER_ARGS: &str = concat!(
    "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection,CalculateNativeWinOcclusion,",
    "Translate,OptimizationHints,MediaRouter,InterestFeedContentSuggestions ",
    "--disable-background-networking --disable-component-update --disable-sync ",
    "--disable-default-apps --disable-extensions --disable-domain-reliability ",
    "--disable-client-side-phishing-detection --disable-push-api --no-first-run ",
    "--no-default-browser-check --disable-breakpad --disable-crash-reporter ",
    "--metrics-recording-only --no-pings ",
    "--disable-component-extensions-with-background-pages ",
    "--host-resolver-rules=MAP * ~NOTFOUND, EXCLUDE tauri.localhost"
);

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

fn preflight_html() -> String {
    let keys = serde_json::to_string(ALLOWLISTED_KEYS).expect("static allowlist serializes");
    format!(
        r#"<!doctype html>
<html>
<head>
<meta charset="utf-8">
<meta http-equiv="Content-Security-Policy" content="default-src 'none'; script-src 'unsafe-inline'">
<title>Commandeer preflight</title>
</head>
<body>
<script>
(function () {{
  var payload = {{
    kind: "{kind}",
    origin: window.location.origin,
    entries: {{}}
  }};
  try {{
    if (window.location.origin !== "{origin}") {{
      payload.error = "origin-mismatch";
    }} else {{
      var keys = {keys};
      for (var i = 0; i < keys.length; i++) {{
        var value = window.localStorage.getItem(keys[i]);
        if (typeof value === "string") {{
          payload.entries[keys[i]] = value;
        }}
      }}
    }}
  }} catch (error) {{
    payload.error = "storage-error";
  }}
  if (window.chrome && window.chrome.webview && typeof window.chrome.webview.postMessage === "function") {{
    window.chrome.webview.postMessage(payload);
  }}
}})();
</script>
</body>
</html>
"#,
        kind = EXTRACT_MESSAGE_KIND,
        origin = TAURI_ORIGIN,
        keys = keys
    )
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct WebMessagePayload {
    kind: String,
    origin: String,
    #[serde(default)]
    entries: BTreeMap<String, String>,
    #[serde(default)]
    error: Option<String>,
}

fn validate_web_message(raw: &str) -> Result<ExtractedEntries, PreflightError> {
    if raw.len() > MAX_WEB_MESSAGE_BYTES {
        return Err(PreflightError::ExtractorProtocol(
            "web message exceeded size limit".to_string(),
        ));
    }
    let payload: WebMessagePayload = serde_json::from_str(raw).map_err(|error| {
        PreflightError::ExtractorProtocol(format!("invalid web message JSON: {error}"))
    })?;
    if payload.kind != EXTRACT_MESSAGE_KIND {
        return Err(PreflightError::ExtractorProtocol(
            "unexpected web message kind".to_string(),
        ));
    }
    if payload.origin != TAURI_ORIGIN {
        return Err(PreflightError::ExtractorProtocol(
            "web message came from an unexpected origin".to_string(),
        ));
    }
    if let Some(error) = payload.error {
        let safe = match error.as_str() {
            "origin-mismatch" => "origin-mismatch",
            "storage-error" => "storage-error",
            _ => "page-error",
        };
        return Err(PreflightError::ExtractorProtocol(format!(
            "preflight page reported {safe}"
        )));
    }
    if payload.entries.len() > ALLOWLISTED_KEYS.len() {
        return Err(PreflightError::ExtractorProtocol(
            "web message contained too many entries".to_string(),
        ));
    }
    for (key, value) in &payload.entries {
        if !is_allowlisted_key(key) {
            return Err(PreflightError::ExtractorProtocol(
                "web message contained a non-allowlisted key".to_string(),
            ));
        }
        if value.len() > MAX_ENTRY_VALUE_BYTES {
            return Err(PreflightError::ExtractorProtocol(format!(
                "allowlisted value for {key:?} exceeded the per-entry size limit"
            )));
        }
    }
    Ok(ExtractedEntries {
        entries: payload.entries,
        dropped_keys: 0,
    })
}

struct ComApartment;
impl ComApartment {
    fn init() -> Result<Self, PreflightError> {
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }
            .ok()
            .map_err(|error| {
                PreflightError::ExtractorRuntime(format!("COM initialization failed: {error}"))
            })?;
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
    fn create() -> Result<Self, PreflightError> {
        let module = unsafe { GetModuleHandleW(None) }.map_err(|error| {
            PreflightError::ExtractorRuntime(format!("GetModuleHandleW failed: {error}"))
        })?;
        let hwnd = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("STATIC"),
                w!("commandeer-preflight"),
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
        .map_err(|error| {
            PreflightError::ExtractorRuntime(format!("creating hidden window failed: {error}"))
        })?;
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

fn set_result_once<T>(slot: &Rc<RefCell<Option<T>>>, value: T) {
    let mut guard = slot.borrow_mut();
    if guard.is_none() {
        *guard = Some(value);
    }
}

fn set_extract_error(
    slot: &Rc<RefCell<Option<Result<ExtractedEntries, PreflightError>>>>,
    error: PreflightError,
) {
    let mut guard = slot.borrow_mut();
    if guard.is_none() {
        *guard = Some(Err(error));
    }
}

fn is_own_origin_url(uri: &str) -> bool {
    uri == TAURI_ORIGIN || uri.starts_with("http://tauri.localhost/")
}

fn is_allowed_resource_uri(uri: &str) -> bool {
    is_own_origin_url(uri)
}

fn webview2_environment_error(error: windows::core::Error, context: &str) -> PreflightError {
    const ERROR_FILE_NOT_FOUND_HRESULT: u32 = 0x8007_0002;
    const ERROR_PATH_NOT_FOUND_HRESULT: u32 = 0x8007_0003;
    const CLASS_NOT_REGISTERED_HRESULT: u32 = 0x8004_0154;
    let code = error.code().0 as u32;
    if matches!(
        code,
        ERROR_FILE_NOT_FOUND_HRESULT | ERROR_PATH_NOT_FOUND_HRESULT | CLASS_NOT_REGISTERED_HRESULT
    ) {
        PreflightError::ExtractorUnavailable(
            "WebView2 runtime is not installed; cannot extract legacy preferences".to_string(),
        )
    } else {
        PreflightError::ExtractorRuntime(format!("{context}: {error}"))
    }
}

/// Extract allowlisted own-origin `localStorage` entries from the snapshot's
/// WebView2 user data folder.
pub fn extract_snapshot(
    user_data_folder: &Path,
    timeout: Duration,
) -> Result<ExtractedEntries, PreflightError> {
    if ENVIRONMENT_OVERRIDES
        .iter()
        .any(|name| std::env::var_os(name).is_some_and(|value| !value.is_empty()))
    {
        return Err(PreflightError::ExtractorRuntime(
            "WebView2 process overrides prevent isolated preference extraction".to_owned(),
        ));
    }
    let deadline = Instant::now() + timeout;
    let _com = ComApartment::init()?;

    let web_dir = tempfile::Builder::new()
        .prefix("commandeer-preflight-web-")
        .tempdir()
        .map_err(|error| {
            PreflightError::ExtractorRuntime(format!(
                "creating fixed preflight page directory failed: {error}"
            ))
        })?;
    let page_path = web_dir.path().join(PREFLIGHT_FILE_NAME);
    fs::write(&page_path, preflight_html()).map_err(|error| {
        PreflightError::ExtractorRuntime(format!("writing fixed preflight page failed: {error}"))
    })?;

    let window = HiddenWindow::create()?;

    let options = CoreWebView2EnvironmentOptions::default();
    unsafe {
        options.set_additional_browser_arguments(BROWSER_ARGS.to_string());
        options.set_are_browser_extensions_enabled(false);
        options.set_exclusive_user_data_folder_access(true);
        options.set_is_custom_crash_reporting_enabled(false);
        options.set_allow_single_sign_on_using_os_primary_account(false);
    }

    let udf_wide = wide(user_data_folder.as_os_str());
    let env_slot: Rc<RefCell<Option<Result<ICoreWebView2Environment, PreflightError>>>> =
        Rc::new(RefCell::new(None));
    let environment_handler = {
        let slot = env_slot.clone();
        CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(move |error_code, env| {
            let result = match (error_code, env) {
                (Ok(()), Some(env)) => Ok(env),
                (Err(error), _) => Err(webview2_environment_error(
                    error,
                    "WebView2 environment creation failed",
                )),
                (Ok(()), None) => Err(PreflightError::ExtractorRuntime(
                    "WebView2 environment creation returned no environment".to_string(),
                )),
            };
            set_result_once(&slot, result);
            Ok(())
        }))
    };
    unsafe {
        CreateCoreWebView2EnvironmentWithOptions(
            PCWSTR::null(),
            PCWSTR(udf_wide.as_ptr()),
            &ICoreWebView2EnvironmentOptions::from(options),
            &environment_handler,
        )
        .map_err(|error| {
            webview2_environment_error(error, "CreateCoreWebView2EnvironmentWithOptions failed")
        })?;
    }
    let environment = match pump(&env_slot, deadline) {
        Some(Ok(environment)) => environment,
        Some(Err(error)) => return Err(error),
        None => return Err(PreflightError::ExtractorTimeout),
    };
    let folder = environment
        .cast::<ICoreWebView2Environment7>()
        .map_err(|_| {
            PreflightError::ExtractorRuntime(
                "WebView2 cannot verify its effective user data folder".to_owned(),
            )
        })?;
    let effective_folder = take_com_string(|path| unsafe { folder.UserDataFolder(path) })
        .map_err(PreflightError::ExtractorRuntime)?;
    let expected_folder = std::path::absolute(user_data_folder)
        .map_err(|error| PreflightError::ExtractorRuntime(error.to_string()))?;
    if !expected_folder
        .to_string_lossy()
        .eq_ignore_ascii_case(&effective_folder)
    {
        return Err(PreflightError::ExtractorRuntime(
            "WebView2 did not use the disposable user data folder".to_owned(),
        ));
    }

    let controller_slot: Rc<RefCell<Option<Result<ICoreWebView2Controller, String>>>> =
        Rc::new(RefCell::new(None));
    let controller_handler = {
        let slot = controller_slot.clone();
        CreateCoreWebView2ControllerCompletedHandler::create(Box::new(
            move |error_code, controller| {
                let result = match (error_code, controller) {
                    (Ok(()), Some(controller)) => Ok(controller),
                    (Err(error), _) => Err(format!("WebView2 controller creation failed: {error}")),
                    (Ok(()), None) => {
                        Err("WebView2 controller creation returned no controller".to_string())
                    }
                };
                set_result_once(&slot, result);
                Ok(())
            },
        ))
    };
    unsafe {
        environment
            .CreateCoreWebView2Controller(window.0, &controller_handler)
            .map_err(|error| {
                PreflightError::ExtractorRuntime(format!(
                    "CreateCoreWebView2Controller failed: {error}"
                ))
            })?;
    }
    let controller = match pump(&controller_slot, deadline) {
        Some(Ok(controller)) => controller,
        Some(Err(message)) => return Err(PreflightError::ExtractorRuntime(message)),
        None => return Err(PreflightError::ExtractorTimeout),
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
            .map_err(|error| {
                PreflightError::ExtractorRuntime(format!("setting WebView2 bounds failed: {error}"))
            })?;
        controller.SetIsVisible(true).map_err(|error| {
            PreflightError::ExtractorRuntime(format!("setting WebView2 visibility failed: {error}"))
        })?;
    }
    let webview = unsafe { controller.CoreWebView2() }.map_err(|error| {
        PreflightError::ExtractorRuntime(format!("CoreWebView2 failed: {error}"))
    })?;

    let settings = unsafe { webview.Settings() }.map_err(|error| {
        PreflightError::ExtractorRuntime(format!("WebView2 Settings failed: {error}"))
    })?;
    unsafe {
        settings
            .SetIsScriptEnabled(true)
            .map_err(|e| runtime(e, "enable fixed script"))?;
        settings
            .SetIsWebMessageEnabled(true)
            .map_err(|e| runtime(e, "enable web message"))?;
        settings
            .SetAreDefaultScriptDialogsEnabled(false)
            .map_err(|e| runtime(e, "disable script dialogs"))?;
        settings
            .SetAreDevToolsEnabled(false)
            .map_err(|e| runtime(e, "disable devtools"))?;
        settings
            .SetAreDefaultContextMenusEnabled(false)
            .map_err(|e| runtime(e, "disable context menus"))?;
        settings
            .SetIsStatusBarEnabled(false)
            .map_err(|e| runtime(e, "disable status bar"))?;
        settings
            .SetIsZoomControlEnabled(false)
            .map_err(|e| runtime(e, "disable zoom control"))?;
        settings
            .SetIsBuiltInErrorPageEnabled(false)
            .map_err(|e| runtime(e, "disable error pages"))?;
        settings
            .SetAreHostObjectsAllowed(false)
            .map_err(|e| runtime(e, "disable host objects"))?;
    }

    let webview3: ICoreWebView2_3 = webview.cast().map_err(|error| {
        PreflightError::ExtractorRuntime(format!(
            "WebView2 runtime does not support folder mapping: {error}"
        ))
    })?;
    let web_dir_wide = wide(web_dir.path().as_os_str());
    unsafe {
        webview3
            .SetVirtualHostNameToFolderMapping(
                w!("tauri.localhost"),
                PCWSTR(web_dir_wide.as_ptr()),
                COREWEBVIEW2_HOST_RESOURCE_ACCESS_KIND_DENY_CORS,
            )
            .map_err(|error| {
                PreflightError::ExtractorRuntime(format!(
                    "SetVirtualHostNameToFolderMapping failed: {error}"
                ))
            })?;
    }

    let result_slot: Rc<RefCell<Option<Result<ExtractedEntries, PreflightError>>>> =
        Rc::new(RefCell::new(None));

    // Message from the fixed page. Only the own-origin, fixed-shape message
    // with allowlisted keys is accepted.
    {
        let slot = result_slot.clone();
        let handler = WebMessageReceivedEventHandler::create(Box::new(move |_sender, args| {
            let Some(args) = args else {
                set_extract_error(
                    &slot,
                    PreflightError::ExtractorProtocol("missing web message args".to_string()),
                );
                return Ok(());
            };
            let raw = match take_com_string(|value| unsafe { args.WebMessageAsJson(value) }) {
                Ok(raw) => raw,
                Err(error) => {
                    set_extract_error(
                        &slot,
                        PreflightError::ExtractorProtocol(format!(
                            "reading web message failed: {error}"
                        )),
                    );
                    return Ok(());
                }
            };
            let parsed = validate_web_message(&raw);
            let mut guard = slot.borrow_mut();
            if guard.is_none() {
                *guard = Some(parsed);
            }
            Ok(())
        }));
        let mut token = 0;
        unsafe { webview.add_WebMessageReceived(&handler, &mut token) }.map_err(|error| {
            PreflightError::ExtractorRuntime(format!("add_WebMessageReceived failed: {error}"))
        })?;
    }

    // Navigation is locked to the folder-mapped own origin.
    {
        let slot = result_slot.clone();
        let handler = NavigationStartingEventHandler::create(Box::new(move |_sender, args| {
            let Some(args) = args else {
                return Ok(());
            };
            let uri = take_com_string(|value| unsafe { args.Uri(value) }).unwrap_or_default();
            if uri == "about:blank" || is_own_origin_url(&uri) {
                return Ok(());
            }
            let _ = unsafe { args.SetCancel(true) };
            set_extract_error(
                &slot,
                PreflightError::ExtractorProtocol(
                    "blocked navigation outside the fixed own origin".to_string(),
                ),
            );
            Ok(())
        }));
        let mut token = 0;
        unsafe { webview.add_NavigationStarting(&handler, &mut token) }.map_err(|error| {
            PreflightError::ExtractorRuntime(format!("add_NavigationStarting failed: {error}"))
        })?;
    }

    {
        let slot = result_slot.clone();
        let handler = NavigationCompletedEventHandler::create(Box::new(move |_sender, args| {
            let Some(args) = args else {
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
                set_extract_error(
                    &slot,
                    PreflightError::ExtractorRuntime(format!(
                        "fixed preflight page navigation failed ({status:?})"
                    )),
                );
            }
            Ok(())
        }));
        let mut token = 0;
        unsafe { webview.add_NavigationCompleted(&handler, &mut token) }.map_err(|error| {
            PreflightError::ExtractorRuntime(format!("add_NavigationCompleted failed: {error}"))
        })?;
    }

    // Block every network resource outside the folder-mapped own origin.
    {
        let environment = environment.clone();
        let slot = result_slot.clone();
        let handler = WebResourceRequestedEventHandler::create(Box::new(move |_sender, args| {
            let Some(args) = args else {
                return Ok(());
            };
            let Ok(request) = (unsafe { args.Request() }) else {
                return Ok(());
            };
            let uri = take_com_string(|value| unsafe { request.Uri(value) }).unwrap_or_default();
            if is_allowed_resource_uri(&uri) || uri.is_empty() {
                return Ok(());
            }
            set_extract_error(
                &slot,
                PreflightError::ExtractorProtocol(
                    "blocked network/resource request outside the fixed own origin".to_string(),
                ),
            );
            if let Ok(response) = unsafe {
                environment.CreateWebResourceResponse(
                    None,
                    403,
                    w!("Forbidden"),
                    w!("Content-Type: text/plain"),
                )
            } {
                let _ = unsafe { args.SetResponse(&response) };
            }
            Ok(())
        }));
        let mut token = 0;
        unsafe {
            for pattern in [
                w!("http://*/*"),
                w!("https://*/*"),
                w!("ws://*/*"),
                w!("wss://*/*"),
                w!("ftp://*/*"),
            ] {
                webview
                    .AddWebResourceRequestedFilter(pattern, COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL)
                    .map_err(|error| {
                        PreflightError::ExtractorRuntime(format!(
                            "AddWebResourceRequestedFilter failed: {error}"
                        ))
                    })?;
            }
            webview
                .add_WebResourceRequested(&handler, &mut token)
                .map_err(|error| {
                    PreflightError::ExtractorRuntime(format!(
                        "add_WebResourceRequested failed: {error}"
                    ))
                })?;
        }
    }

    {
        let handler = NewWindowRequestedEventHandler::create(Box::new(move |_sender, args| {
            if let Some(args) = args {
                let _ = unsafe { args.SetHandled(true) };
            }
            Ok(())
        }));
        let mut token = 0;
        unsafe { webview.add_NewWindowRequested(&handler, &mut token) }.map_err(|error| {
            PreflightError::ExtractorRuntime(format!("add_NewWindowRequested failed: {error}"))
        })?;
    }
    {
        let slot = result_slot.clone();
        let handler = PermissionRequestedEventHandler::create(Box::new(move |_sender, args| {
            if let Some(args) = args {
                let _ = unsafe { args.SetState(COREWEBVIEW2_PERMISSION_STATE_DENY) };
            } else {
                set_extract_error(
                    &slot,
                    PreflightError::ExtractorProtocol("missing permission args".to_string()),
                );
            }
            Ok(())
        }));
        let mut token = 0;
        unsafe { webview.add_PermissionRequested(&handler, &mut token) }.map_err(|error| {
            PreflightError::ExtractorRuntime(format!("add_PermissionRequested failed: {error}"))
        })?;
    }
    {
        let slot = result_slot.clone();
        let handler = ProcessFailedEventHandler::create(Box::new(move |_sender, _args| {
            set_extract_error(
                &slot,
                PreflightError::ExtractorRuntime(
                    "WebView2 process failed while reading snapshot".to_string(),
                ),
            );
            Ok(())
        }));
        let mut token = 0;
        unsafe { webview.add_ProcessFailed(&handler, &mut token) }.map_err(|error| {
            PreflightError::ExtractorRuntime(format!("add_ProcessFailed failed: {error}"))
        })?;
    }

    let url_wide = wide_str(PREFLIGHT_URL);
    unsafe {
        webview
            .Navigate(PCWSTR(url_wide.as_ptr()))
            .map_err(|error| {
                PreflightError::ExtractorRuntime(format!("Navigate failed: {error}"))
            })?;
    }

    match pump(&result_slot, deadline) {
        Some(result) => result,
        None => Err(PreflightError::ExtractorTimeout),
    }
}

fn runtime(error: windows::core::Error, operation: &str) -> PreflightError {
    PreflightError::ExtractorRuntime(format!("{operation} failed: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixed_page_is_offline_and_lists_only_allowlisted_keys() {
        let html = preflight_html();
        assert!(html.contains(TAURI_ORIGIN));
        assert!(html.contains(EXTRACT_MESSAGE_KIND));
        assert!(html.contains("Content-Security-Policy"));
        assert!(html.contains("default-src 'none'"));
        for key in ALLOWLISTED_KEYS {
            assert!(html.contains(key), "missing fixed allowlisted key {key}");
        }
        for forbidden in [
            "https://",
            "http://localhost",
            "fetch(",
            "XMLHttpRequest",
            "WebSocket",
            "<script src",
        ] {
            assert!(
                !html.contains(forbidden),
                "fixed page must not contain {forbidden}"
            );
        }
    }

    #[test]
    fn message_validation_enforces_kind_origin_and_allowlist() {
        let good = r#"{
            "kind":"commandeer.preflight.extract.v1",
            "origin":"http://tauri.localhost",
            "entries":{"commandeer:gamemode":"true","commandeer:last":"builtin:calc"}
        }"#;
        let extracted = validate_web_message(good).unwrap();
        assert_eq!(
            extracted
                .entries
                .get("commandeer:gamemode")
                .map(String::as_str),
            Some("true")
        );
        assert_eq!(
            extracted.entries.get("commandeer:last").map(String::as_str),
            Some("builtin:calc")
        );

        let foreign = r#"{
            "kind":"commandeer.preflight.extract.v1",
            "origin":"https://evil.example",
            "entries":{}
        }"#;
        assert!(matches!(
            validate_web_message(foreign),
            Err(PreflightError::ExtractorProtocol(_))
        ));

        let extra = r#"{
            "kind":"commandeer.preflight.extract.v1",
            "origin":"http://tauri.localhost",
            "entries":{"commandeer:scripts":"[]"}
        }"#;
        assert!(matches!(
            validate_web_message(extra),
            Err(PreflightError::ExtractorProtocol(_))
        ));

        let wrong_kind = r#"{
            "kind":"other",
            "origin":"http://tauri.localhost",
            "entries":{}
        }"#;
        assert!(matches!(
            validate_web_message(wrong_kind),
            Err(PreflightError::ExtractorProtocol(_))
        ));

        let error_payload = r#"{
            "kind":"commandeer.preflight.extract.v1",
            "origin":"http://tauri.localhost",
            "entries":{},
            "error":"storage-error"
        }"#;
        let error = validate_web_message(error_payload).unwrap_err();
        assert!(error.to_string().contains("storage-error"));
    }
}

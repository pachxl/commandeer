//! Script discovery, metadata, execution, capture, reveal, and preview.
//!
//! Ported from `src-tauri/src/commands/fs.rs` (Windows behavior). All methods
//! are synchronous so the application can call them from its own workers.

use std::collections::HashMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScriptInfo {
    pub name: String,
    pub path: String,
    pub ext: String,
    pub icon: Option<String>,
    pub folder: Option<String>,
    pub is_folder: bool,
    /// Raycast/vicinae-style `@raycast.*` / `@vicinae.*` comment directives
    /// parsed from the script header. `None` when the file has no such
    /// metadata (the common case — bare executables and shortcuts).
    pub metadata: Option<ScriptMetadata>,
}

/// One declared script argument (`@vicinae.argument1`/`argument2`/`argument3`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ScriptArgument {
    /// 1-based position (1..=3).
    pub index: u8,
    /// `text` | `password` | `dropdown`
    pub arg_type: String,
    pub placeholder: Option<String>,
    pub optional: bool,
    /// Dropdown options as `(title, value)` pairs.
    pub data: Vec<(String, String)>,
}

/// Parsed `@raycast.*` / `@vicinae.*` script metadata.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ScriptMetadata {
    pub title: Option<String>,
    pub description: Option<String>,
    /// Named icon resolvable by the frontend `Icon` library (e.g. "calendar").
    pub icon_name: Option<String>,
    pub icon_name_dark: Option<String>,
    /// `fullOutput` | `compact` | `inline` | `silent` | `terminal`
    pub mode: Option<String>,
    pub keywords: Vec<String>,
    pub needs_confirmation: bool,
    pub author: Option<String>,
    pub package_name: Option<String>,
    pub current_directory_path: Option<String>,
    /// Parsed `@vicinae.refreshTime` ("5s"/"2m"/"1h"/"1d") → seconds.
    pub refresh_seconds: Option<u64>,
    pub arguments: Vec<ScriptArgument>,
}

/// Synchronous facade over the script service functions.
#[derive(Debug, Clone, Default)]
pub struct ScriptService;

impl ScriptService {
    pub fn new() -> Self {
        Self
    }

    pub fn list_scripts(&self, scripts_dir: &str) -> Result<Vec<ScriptInfo>, String> {
        list_scripts(scripts_dir)
    }

    pub fn run_script(&self, path: &str) -> Result<(), String> {
        run_script(path)
    }

    pub fn run_script_capture(&self, path: &str) -> Result<String, String> {
        run_script_capture(path)
    }

    pub fn reveal_path(&self, path: &str) -> Result<(), String> {
        reveal_path(path)
    }

    pub fn read_text_preview(&self, path: &str) -> Result<String, String> {
        read_text_preview(path)
    }
}

// --- Script metadata parser ------------------------------------------------
//
// Reads the head of a script file and extracts `@raycast.*` / `@vicinae.*`
// comment directives — the Raycast script-command metadata format with the
// vicinae additions (`keywords`, `refreshTime`, `exec`). Any comment marker
// (`//`, `--`, `#`, `;`) is accepted so bash/python/lua/js all work. Binary
// files without recognizable directives yield no metadata.

const METADATA_HEAD_BYTES: usize = 8192;

/// Strip a single pair of surrounding matching quotes from a value, if present.
fn unquote(value: &str) -> &str {
    let value = value.trim();
    let bytes = value.as_bytes();
    if bytes.len() >= 2 {
        let first = bytes[0] as char;
        let last = bytes[bytes.len() - 1] as char;
        if (first == '"' && last == '"') || (first == '\'' && last == '\'') {
            return &value[1..value.len() - 1];
        }
    }
    value
}

/// Parse `@vicinae.refreshTime` ("5s"/"2m"/"1h"/"1d") into seconds. A bare
/// number with no unit is rejected (a unit is required to avoid ambiguity).
fn parse_refresh_time(value: &str) -> Option<u64> {
    let value = value.trim();
    let mut chars = value.chars();
    let last = chars.next_back()?;
    if last.is_ascii_digit() {
        return None;
    }
    let n: u64 = chars.as_str().trim().parse().ok()?;
    if n == 0 {
        return None;
    }
    let multiplier = match last {
        's' => 1,
        'm' => 60,
        'h' => 3600,
        'd' => 86400,
        _ => return None,
    };
    n.checked_mul(multiplier)
}

/// Parse one `@raycast.argumentN` / `@vicinae.argumentN` JSON value.
fn parse_argument(json: &str, index: u8) -> Option<ScriptArgument> {
    #[derive(Deserialize)]
    struct ArgOption {
        title: String,
        value: String,
    }
    #[derive(Deserialize)]
    struct ArgJson {
        #[serde(rename = "type")]
        arg_type: Option<String>,
        placeholder: Option<String>,
        optional: Option<bool>,
        required: Option<bool>,
        #[serde(default)]
        data: Vec<ArgOption>,
        // Legacy Raycast field: `secure: true` → password.
        secure: Option<bool>,
    }
    let argument: ArgJson = serde_json::from_str(json).ok()?;
    let arg_type = argument.arg_type.unwrap_or_else(|| {
        if argument.secure.unwrap_or(false) {
            "password".into()
        } else {
            "text".into()
        }
    });
    // `optional` wins; else `optional = !required`; default required → not optional.
    let optional = argument
        .optional
        .unwrap_or_else(|| !argument.required.unwrap_or(true));
    Some(ScriptArgument {
        index,
        arg_type,
        placeholder: argument.placeholder,
        optional,
        data: argument
            .data
            .into_iter()
            .map(|option| (option.title, option.value))
            .collect(),
    })
}

fn apply_metadata(meta: &mut ScriptMetadata, key: &str, value: &str) {
    match key {
        "title" => meta.title = Some(unquote(value).to_string()),
        "description" => meta.description = Some(unquote(value).to_string()),
        "icon" => meta.icon_name = Some(unquote(value).to_string()),
        "iconDark" => meta.icon_name_dark = Some(unquote(value).to_string()),
        "mode" => meta.mode = Some(unquote(value).to_string()),
        "packageName" => meta.package_name = Some(unquote(value).to_string()),
        "author" => meta.author = Some(unquote(value).to_string()),
        "currentDirectoryPath" => meta.current_directory_path = Some(unquote(value).to_string()),
        "needsConfirmation" => {
            meta.needs_confirmation = unquote(value).eq_ignore_ascii_case("true")
        }
        "keywords" => {
            if let Ok(array) = serde_json::from_str::<Vec<String>>(unquote(value)) {
                meta.keywords = array;
            }
        }
        "refreshTime" => meta.refresh_seconds = parse_refresh_time(unquote(value)),
        "argument1" | "argument2" | "argument3" => {
            let index: u8 = key[8..].parse().unwrap_or(0);
            if let Some(argument) = parse_argument(unquote(value), index) {
                meta.arguments.push(argument);
            }
        }
        // schemaVersion, authorURL, exec, terminal: stored/ignored as needed.
        _ => {}
    }
}

/// Parse `@raycast.*`/`@vicinae.*` directives from a script's text head.
/// Returns `None` when no such metadata is present.
fn parse_metadata_from_text(head: &str) -> Option<ScriptMetadata> {
    let mut meta = ScriptMetadata::default();
    let mut found_any = false;

    for raw in head.lines() {
        let line = raw.trim_start();
        let after_marker = if let Some(rest) = line.strip_prefix("//") {
            rest
        } else if let Some(rest) = line.strip_prefix("--") {
            rest
        } else if let Some(rest) = line.strip_prefix('#') {
            rest
        } else if let Some(rest) = line.strip_prefix(';') {
            rest
        } else {
            continue;
        };
        let after_marker = after_marker.trim_start();
        let rest = after_marker
            .strip_prefix("@raycast.")
            .or_else(|| after_marker.strip_prefix("@vicinae."))
            .or_else(|| after_marker.strip_prefix("@Raycast."))
            .or_else(|| after_marker.strip_prefix("@Vicinae."));
        let rest = match rest {
            Some(rest) => rest,
            None => continue,
        };
        found_any = true;
        let (key, value) = match rest.find(char::is_whitespace) {
            Some(index) => (&rest[..index], rest[index..].trim()),
            None => (rest, ""),
        };
        apply_metadata(&mut meta, key, value);
    }

    if found_any { Some(meta) } else { None }
}

/// Read at most the metadata-sized prefix and parse `@raycast.*`/`@vicinae.*`
/// directives. Lossy decoding keeps an otherwise valid header usable when the
/// byte limit lands in the middle of a UTF-8 code point.
fn parse_script_metadata_reader(reader: impl Read) -> Option<ScriptMetadata> {
    let mut bytes = Vec::with_capacity(METADATA_HEAD_BYTES);
    reader
        .take(METADATA_HEAD_BYTES as u64)
        .read_to_end(&mut bytes)
        .ok()?;
    parse_metadata_from_text(&String::from_utf8_lossy(&bytes))
}

/// Open a script and parse only its bounded metadata header.
fn parse_script_metadata(path: &Path) -> Option<ScriptMetadata> {
    parse_script_metadata_reader(fs::File::open(path).ok()?)
}

// --- Discovery -------------------------------------------------------------

/// Windows script extensions surfaced by the reference scanner.
fn is_script_file(path: &Path) -> bool {
    let ext = path.extension().and_then(|value| value.to_str());
    matches!(
        ext,
        Some("bat") | Some("cmd") | Some("ps1") | Some("lnk") | Some("code-workspace")
    )
}

fn collect_script_files(dir: &Path, folder: Option<String>) -> Vec<ScriptInfo> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(_) => return vec![],
    };

    entries
        .filter_map(|entry| entry.ok())
        .filter(|entry| is_script_file(&entry.path()))
        .filter_map(|entry| {
            let path = entry.path();
            let ext = path
                .extension()
                .map(|value| value.to_string_lossy().into_owned())
                .unwrap_or_default();
            let stem = path.file_stem()?.to_string_lossy().into_owned();
            let path_str = path.to_string_lossy().replace('\\', "/");

            // Use <stem>.png if it exists; for .code-workspace fall back to vscode.png
            let stem_png = path.with_extension("png");
            let png_path = if ext == "code-workspace" && !stem_png.exists() {
                path.parent()
                    .map(|parent| parent.join("vscode.png"))
                    .unwrap_or(stem_png)
            } else {
                stem_png
            };
            let icon = if png_path.exists() {
                fs::read(&png_path)
                    .ok()
                    .map(|bytes| format!("data:image/png;base64,{}", base64_encode(&bytes)))
            } else {
                None
            };

            // Parse @raycast.*/@vicinae.* header metadata. Binary files
            // (.lnk) and bare scripts without directives → None.
            let metadata = parse_script_metadata(&path);

            Some(ScriptInfo {
                name: stem,
                path: path_str,
                ext,
                icon,
                folder: folder.clone(),
                is_folder: false,
                metadata,
            })
        })
        .collect()
}

fn discover_scripts_with(
    scripts_dir: &str,
    with_lnk_icons: bool,
) -> Result<Vec<ScriptInfo>, String> {
    if scripts_dir.is_empty() {
        return Ok(vec![]);
    }
    let dir = Path::new(scripts_dir);
    if !dir.exists() {
        return Ok(vec![]);
    }

    let mut scripts: Vec<ScriptInfo> = Vec::new();

    // Root-level scripts
    scripts.extend(collect_script_files(dir, None));

    // Subdirectories: folder entry + their scripts
    let entries = fs::read_dir(dir).map_err(|error| error.to_string())?;
    for entry in entries.filter_map(|entry| entry.ok()) {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }

        let folder_name = match path.file_name().and_then(|name| name.to_str()) {
            Some(name) => name.to_string(),
            None => continue,
        };

        // Folder icon: look for <FolderName>.png alongside the folder in scripts_dir
        let folder_png = dir.join(format!("{folder_name}.png"));
        let folder_icon = if folder_png.exists() {
            fs::read(&folder_png)
                .ok()
                .map(|bytes| format!("data:image/png;base64,{}", base64_encode(&bytes)))
        } else {
            None
        };

        scripts.push(ScriptInfo {
            name: folder_name.clone(),
            path: path.to_string_lossy().replace('\\', "/"),
            ext: String::new(),
            icon: folder_icon,
            folder: None,
            is_folder: true,
            metadata: None,
        });

        scripts.extend(collect_script_files(&path, Some(folder_name)));
    }

    if with_lnk_icons {
        let lnk_indices: Vec<usize> = scripts
            .iter()
            .enumerate()
            .filter(|(_, script)| script.ext == "lnk" && script.icon.is_none())
            .map(|(index, _)| index)
            .collect();

        if !lnk_indices.is_empty() {
            let win_paths: Vec<String> = lnk_indices
                .iter()
                .map(|&index| scripts[index].path.replace('/', "\\"))
                .collect();
            let icons = extract_lnk_icons(&win_paths);
            for index in lnk_indices {
                let win_path = scripts[index].path.replace('/', "\\");
                if let Some(icon) = icons.get(&win_path) {
                    scripts[index].icon = Some(icon.clone());
                }
            }
        }
    }

    Ok(scripts)
}

/// Discover scripts from `scripts_dir`, including `.lnk` shell icon extraction
/// on Windows. Missing directories and an empty directory return an empty list.
pub fn list_scripts(scripts_dir: &str) -> Result<Vec<ScriptInfo>, String> {
    discover_scripts_with(scripts_dir, true)
}

#[cfg(target_os = "windows")]
#[derive(Deserialize)]
struct IconResult {
    path: String,
    icon: Option<String>,
}

#[cfg(target_os = "windows")]
fn extract_lnk_icons(paths: &[String]) -> HashMap<String, String> {
    if paths.is_empty() {
        return HashMap::new();
    }

    // Build a PowerShell array literal with properly escaped paths
    let arr = paths
        .iter()
        .map(|path| format!("'{}'", path.replace('\'', "''")))
        .collect::<Vec<_>>()
        .join(",");

    let ps_script = format!(
        r#"Add-Type -AssemblyName System.Drawing
$shell = New-Object -ComObject WScript.Shell
$paths = @({arr})

function Resolve-IconSource($lnkPath) {{
    try {{
        $sc = $shell.CreateShortcut($lnkPath)
        $iconLoc = $sc.IconLocation
        if ($iconLoc) {{
            $parts = $iconLoc -split ','
            $iconPath = $parts[0].Trim()
            if ($iconPath -and (Test-Path -LiteralPath $iconPath)) {{
                $idx = 0
                if ($parts.Count -gt 1) {{ [void][int]::TryParse($parts[1].Trim(), [ref]$idx) }}
                return @{{ path = $iconPath; index = $idx }}
            }}
        }}
        $tgt = $sc.TargetPath
        if ($tgt -and (Test-Path -LiteralPath $tgt)) {{
            return @{{ path = $tgt; index = 0 }}
        }}
    }} catch {{}}
    return @{{ path = $lnkPath; index = 0 }}
}}

if (-not ([System.Management.Automation.PSTypeName]'Win32IconExtractor').Type) {{
    Add-Type -TypeDefinition @"
using System;
using System.Drawing;
using System.Runtime.InteropServices;
public static class Win32IconExtractor {{
    [DllImport("shell32.dll", CharSet = CharSet.Unicode)]
    public static extern int ExtractIconEx(string lpszFile, int nIconIndex, IntPtr[] phiconLarge, IntPtr[] phiconSmall, int nIcons);
    [DllImport("user32.dll")] public static extern bool DestroyIcon(IntPtr hIcon);
    public static Icon Get(string path, int index) {{
        IntPtr[] large = new IntPtr[1];
        int n = ExtractIconEx(path, index, large, null, 1);
        if (n > 0 && large[0] != IntPtr.Zero) {{
            Icon ico = (Icon)Icon.FromHandle(large[0]).Clone();
            DestroyIcon(large[0]);
            return ico;
        }}
        return null;
    }}
}}
"@ -ReferencedAssemblies System.Drawing
}}

$result = $paths | ForEach-Object {{
    $p = $_
    try {{
        $src = Resolve-IconSource $p
        $ico = [Win32IconExtractor]::Get($src.path, $src.index)
        if ($ico -eq $null) {{
            $ico = [System.Drawing.Icon]::ExtractAssociatedIcon($src.path)
        }}
        $bmp = $ico.ToBitmap()
        $ms  = New-Object System.IO.MemoryStream
        $bmp.Save($ms, [System.Drawing.Imaging.ImageFormat]::Png)
        $bmp.Dispose(); $ico.Dispose()
        [pscustomobject]@{{path=$p; icon=[Convert]::ToBase64String($ms.ToArray())}}
    }} catch {{
        [pscustomobject]@{{path=$p; icon=$null}}
    }}
}}
ConvertTo-Json -InputObject @($result) -Compress"#,
        arr = arr
    );

    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let output = std::process::Command::new("powershell.exe")
        .args(["-NonInteractive", "-Command", &ps_script])
        .creation_flags(CREATE_NO_WINDOW)
        .output();

    let bytes = match output {
        Ok(output) => output.stdout,
        Err(_) => return HashMap::new(),
    };

    let json = String::from_utf8_lossy(&bytes);
    let results: Vec<IconResult> = serde_json::from_str(&json).unwrap_or_default();

    results
        .into_iter()
        .filter_map(|result| {
            result
                .icon
                .map(|icon| (result.path, format!("data:image/png;base64,{icon}")))
        })
        .collect()
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn extract_lnk_icons(_paths: &[String]) -> HashMap<String, String> {
    HashMap::new()
}

fn base64_encode(input: &[u8]) -> String {
    const CHARS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as usize;
        let b1 = if chunk.len() > 1 {
            chunk[1] as usize
        } else {
            0
        };
        let b2 = if chunk.len() > 2 {
            chunk[2] as usize
        } else {
            0
        };
        out.push(CHARS[b0 >> 2] as char);
        out.push(CHARS[((b0 & 3) << 4) | (b1 >> 4)] as char);
        out.push(if chunk.len() > 1 {
            CHARS[((b1 & 0xf) << 2) | (b2 >> 6)] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            CHARS[b2 & 0x3f] as char
        } else {
            '='
        });
    }
    out
}

// --- Text preview ----------------------------------------------------------

const TEXT_PREVIEW_MAX_BYTES: usize = 32_768;
const TEXT_PREVIEW_MAX_LINES: usize = 80;

/// Best-effort plain-text preview of a file. Returns the first few thousand
/// bytes truncated to a safe line count. Binary files are rejected by a simple
/// null-byte check so the preview pane doesn't render garbage.
pub fn read_text_preview(path: &str) -> Result<String, String> {
    let file = fs::File::open(path).map_err(|error| error.to_string())?;
    let mut bytes = Vec::with_capacity(TEXT_PREVIEW_MAX_BYTES);
    file.take(TEXT_PREVIEW_MAX_BYTES as u64)
        .read_to_end(&mut bytes)
        .map_err(|error| error.to_string())?;
    if bytes.contains(&0) {
        return Err("Binary file".to_string());
    }
    let mut text = String::from_utf8_lossy(&bytes).to_string();
    let lines: Vec<&str> = text.lines().collect();
    if lines.len() > TEXT_PREVIEW_MAX_LINES {
        text = lines[..TEXT_PREVIEW_MAX_LINES].join("\n");
        text.push_str("\n…");
    }
    Ok(text)
}

// --- Running scripts -------------------------------------------------------

#[derive(Debug, PartialEq, Eq)]
struct RunInvocation {
    program: &'static str,
    args: Vec<String>,
    working_dir: Option<PathBuf>,
}

fn build_run_invocation(path: &str) -> RunInvocation {
    let win_path = path.replace('/', "\\");
    let script_path = Path::new(&win_path);
    let working_dir = script_path.parent().map(Path::to_path_buf);
    let ext = script_path
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or("")
        .to_lowercase();
    let escaped = win_path.replace('\'', "''");

    if ext == "ps1" {
        RunInvocation {
            program: "powershell.exe",
            args: vec![
                "-NoProfile".to_string(),
                "-NonInteractive".to_string(),
                "-ExecutionPolicy".to_string(),
                "Bypass".to_string(),
                "-File".to_string(),
                win_path,
            ],
            working_dir,
        }
    } else {
        let ps_cmd = if ext == "code-workspace" {
            // Open directly with VS Code; -WindowStyle Hidden suppresses the code.cmd console window
            format!("Start-Process code -ArgumentList '\"{escaped}\"' -WindowStyle Hidden")
        } else {
            // Everything else: let Windows shell handle via file association
            format!("Start-Process -FilePath '{escaped}' -WindowStyle Hidden")
        };
        RunInvocation {
            program: "powershell.exe",
            args: vec![
                "-NonInteractive".to_string(),
                "-Command".to_string(),
                ps_cmd,
            ],
            working_dir,
        }
    }
}

#[cfg(target_os = "windows")]
pub fn run_script(path: &str) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    let invocation = build_run_invocation(path);
    let mut cmd = std::process::Command::new(invocation.program);
    cmd.args(&invocation.args);
    cmd.creation_flags(CREATE_NO_WINDOW);
    if let Some(dir) = invocation.working_dir {
        cmd.current_dir(dir);
    }
    cmd.spawn().map(|_| ()).map_err(|error| error.to_string())
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub fn run_script(_path: &str) -> Result<(), String> {
    Err("run_script is only implemented for Windows in the native services crate".to_string())
}

const INLINE_SCRIPT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);
const INLINE_LINE_MAX_CHARS: usize = 200;
// Every Unicode scalar is at most four UTF-8 bytes. Capture only enough bytes
// to render the visible prefix, then keep draining without retaining output so
// a noisy child can never fill its pipe or grow our memory use without bound.
const INLINE_LINE_MAX_BYTES: usize = INLINE_LINE_MAX_CHARS * 4;
type PipeDrainResult = Result<Vec<u8>, String>;
type PipeDrain = (
    std::sync::mpsc::Receiver<PipeDrainResult>,
    std::thread::JoinHandle<()>,
);

fn drain_first_line(mut pipe: impl Read) -> std::io::Result<Vec<u8>> {
    let mut captured = Vec::with_capacity(INLINE_LINE_MAX_BYTES);
    let mut keep_capturing = true;
    let mut buffer = [0u8; 4096];

    loop {
        let read = pipe.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        if !keep_capturing {
            continue;
        }

        let chunk = &buffer[..read];
        let line_end = chunk.iter().position(|byte| *byte == b'\n').unwrap_or(read);
        let remaining = INLINE_LINE_MAX_BYTES.saturating_sub(captured.len());
        captured.extend_from_slice(&chunk[..line_end.min(remaining)]);
        if line_end < read || captured.len() == INLINE_LINE_MAX_BYTES {
            keep_capturing = false;
        }
    }

    Ok(captured)
}

fn visible_first_line(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes)
        .trim()
        .chars()
        .take(INLINE_LINE_MAX_CHARS)
        .collect()
}

fn spawn_pipe_drain<R>(pipe: R, stream: &'static str) -> Result<PipeDrain, String>
where
    R: Read + Send + 'static,
{
    let (tx, rx) = std::sync::mpsc::channel();
    let thread = std::thread::Builder::new()
        .name(format!("inline-script-{stream}"))
        .spawn(move || {
            let result = drain_first_line(pipe)
                .map_err(|error| format!("Failed to read script {stream}: {error}"));
            let _ = tx.send(result);
        })
        .map_err(|error| format!("Failed to start script {stream} reader: {error}"))?;
    Ok((rx, thread))
}

fn terminate_script_child(child: &mut std::process::Child) {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let pid = child.id().to_string();
        let _ = std::process::Command::new("taskkill")
            .args(["/PID", pid.as_str(), "/T", "/F"])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .status();
    }

    // Always target the direct child too: this is the fallback if group/tree
    // termination was unavailable or raced with process exit. wait() reaps it.
    let _ = child.kill();
    let _ = child.wait();
}

fn poll_pipe_result(
    receiver: &std::sync::mpsc::Receiver<Result<Vec<u8>, String>>,
    result: &mut Option<Result<Vec<u8>, String>>,
    stream: &str,
) {
    if result.is_some() {
        return;
    }
    match receiver.try_recv() {
        Ok(value) => *result = Some(value),
        Err(std::sync::mpsc::TryRecvError::Empty) => {}
        Err(std::sync::mpsc::TryRecvError::Disconnected) => {
            *result = Some(Err(format!("Script {stream} reader stopped unexpectedly")));
        }
    }
}

fn run_and_read_first_line_with_timeout(
    cmd: &mut std::process::Command,
    timeout: std::time::Duration,
) -> Result<String, String> {
    cmd.stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());

    let mut child = cmd
        .spawn()
        .map_err(|error| format!("Failed to run script: {error}"))?;
    let Some(stdout) = child.stdout.take() else {
        terminate_script_child(&mut child);
        return Err("Failed to open script stdout".to_string());
    };
    let Some(stderr) = child.stderr.take() else {
        terminate_script_child(&mut child);
        return Err("Failed to open script stderr".to_string());
    };

    let (stdout_rx, stdout_thread) = match spawn_pipe_drain(stdout, "stdout") {
        Ok(reader) => reader,
        Err(error) => {
            terminate_script_child(&mut child);
            return Err(error);
        }
    };
    let (stderr_rx, stderr_thread) = match spawn_pipe_drain(stderr, "stderr") {
        Ok(reader) => reader,
        Err(error) => {
            terminate_script_child(&mut child);
            let _ = stdout_thread.join();
            return Err(error);
        }
    };

    let deadline = std::time::Instant::now() + timeout;
    let mut child_exited = false;
    let mut stdout_result = None;
    let mut stderr_result = None;
    let failure = loop {
        poll_pipe_result(&stdout_rx, &mut stdout_result, "stdout");
        poll_pipe_result(&stderr_rx, &mut stderr_result, "stderr");

        if let Some(Err(error)) = stdout_result.as_ref() {
            break Some(error.clone());
        }
        if let Some(Err(error)) = stderr_result.as_ref() {
            break Some(error.clone());
        }
        if !child_exited {
            match child.try_wait() {
                Ok(Some(_)) => child_exited = true,
                Ok(None) => {}
                Err(error) => break Some(format!("Failed waiting for script: {error}")),
            }
        }
        if child_exited && stdout_result.is_some() && stderr_result.is_some() {
            break None;
        }

        let now = std::time::Instant::now();
        if now >= deadline {
            break Some("Script timed out (>10s)".to_string());
        }
        std::thread::sleep(
            deadline
                .saturating_duration_since(now)
                .min(std::time::Duration::from_millis(10)),
        );
    };

    if failure.is_some() {
        terminate_script_child(&mut child);
    } else {
        // try_wait() already reaped the child; wait() returns the cached status.
        let _ = child.wait();
    }
    let stdout_join = stdout_thread.join();
    let stderr_join = stderr_thread.join();

    if let Some(error) = failure {
        return Err(error);
    }
    stdout_join.map_err(|_| "Script stdout reader panicked".to_string())?;
    stderr_join.map_err(|_| "Script stderr reader panicked".to_string())?;

    let stdout = visible_first_line(
        &stdout_result.ok_or_else(|| "Script stdout reader returned no result".to_string())??,
    );
    if !stdout.is_empty() {
        return Ok(stdout);
    }
    let stderr = visible_first_line(
        &stderr_result.ok_or_else(|| "Script stderr reader returned no result".to_string())??,
    );
    if !stderr.is_empty() {
        return Err(stderr);
    }
    Err("Script produced no output".into())
}

fn run_and_read_first_line(cmd: &mut std::process::Command) -> Result<String, String> {
    run_and_read_first_line_with_timeout(cmd, INLINE_SCRIPT_TIMEOUT)
}

#[cfg(target_os = "windows")]
fn capture_script_output(path: &str) -> Result<String, String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    let script_path = Path::new(path);
    let ext = script_path
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or("")
        .to_lowercase();

    if ext != "bat" && ext != "cmd" && ext != "ps1" && ext != "sh" {
        return Err("inline mode only supports .bat/.cmd/.ps1/.sh scripts on Windows".into());
    }
    let mut cmd = if ext == "ps1" {
        let mut command = std::process::Command::new("powershell.exe");
        command.args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-File",
            path,
        ]);
        command
    } else {
        let mut command = std::process::Command::new("cmd");
        command.arg("/c").arg(path);
        command
    };
    cmd.creation_flags(CREATE_NO_WINDOW);
    if let Some(dir) = script_path.parent() {
        cmd.current_dir(dir);
    }
    run_and_read_first_line(&mut cmd)
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn capture_script_output(_path: &str) -> Result<String, String> {
    Err("script capture is only implemented for Windows in the native services crate".to_string())
}

#[cfg(any(target_os = "windows", target_os = "linux", target_os = "macos"))]
pub fn run_script_capture(path: &str) -> Result<String, String> {
    capture_script_output(path)
}

// --- Reveal ----------------------------------------------------------------

fn explorer_select_arg(path: &str) -> String {
    format!("/select,\"{path}\"")
}

#[cfg(target_os = "windows")]
fn spawn_explorer_select(path: &str) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    // explorer.exe has its own quirky command-line parsing: the switch and
    // path must arrive as the single token `/select,"C:\the\path"`. std's
    // `.arg()` quotes the whole argument when it contains a space, which
    // explorer can't parse, so `raw_arg` writes the command line verbatim.
    std::process::Command::new("explorer")
        .raw_arg(explorer_select_arg(path))
        .spawn()
        .map_err(|error| format!("explorer failed to run: {error}"))?;
    Ok(())
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn spawn_explorer_select(_path: &str) -> Result<(), String> {
    Err("reveal_path is only implemented for Windows in the native services crate".to_string())
}

/// Reveal a file or folder in File Explorer with the item selected.
pub fn reveal_path(path: &str) -> Result<(), String> {
    let target = Path::new(path);
    if !target.exists() {
        return Err(format!("Path does not exist: {path}"));
    }
    spawn_explorer_select(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refresh_time_parses_units() {
        assert_eq!(parse_refresh_time("5s"), Some(5));
        assert_eq!(parse_refresh_time("2m"), Some(120));
        assert_eq!(parse_refresh_time("1h"), Some(3600));
        assert_eq!(parse_refresh_time("1d"), Some(86400));
        // No unit → rejected.
        assert_eq!(parse_refresh_time("30"), None);
        // Zero would create a tight polling loop; overflow must not wrap.
        assert_eq!(parse_refresh_time("0s"), None);
        assert_eq!(parse_refresh_time(&format!("{}m", u64::MAX)), None);
        // Garbage.
        assert_eq!(parse_refresh_time(""), None);
        assert_eq!(parse_refresh_time("abc"), None);
    }

    #[test]
    fn inline_first_line_capture_is_bounded_and_unicode_safe() {
        let first_line = format!("a{}", "🙂".repeat(300));
        let input = format!("{first_line}\nignored");
        let captured = drain_first_line(std::io::Cursor::new(input)).unwrap();

        assert!(captured.len() <= INLINE_LINE_MAX_BYTES);
        assert_eq!(
            visible_first_line(&captured),
            first_line
                .chars()
                .take(INLINE_LINE_MAX_CHARS)
                .collect::<String>()
        );
    }

    #[test]
    fn unquote_strips_matching_quotes() {
        assert_eq!(unquote("\"hello\""), "hello");
        assert_eq!(unquote("'hello'"), "hello");
        assert_eq!(unquote("hello"), "hello");
        // Mismatched quotes are left intact.
        assert_eq!(unquote("\"hello'"), "\"hello'");
    }

    #[test]
    fn metadata_parses_raycast_style() {
        let src = "#!/bin/bash\n# @raycast.schemaVersion 1\n# @raycast.title Git Status\n# @raycast.description Show the working tree status\n# @raycast.icon git\n# @raycast.mode inline\n# @raycast.needsConfirmation true\n# @raycast.packageName dev\n";
        let m = parse_metadata_from_text(src).expect("metadata should be found");
        assert_eq!(m.title.as_deref(), Some("Git Status"));
        assert_eq!(
            m.description.as_deref(),
            Some("Show the working tree status")
        );
        assert_eq!(m.icon_name.as_deref(), Some("git"));
        assert_eq!(m.mode.as_deref(), Some("inline"));
        assert!(m.needs_confirmation);
        assert_eq!(m.package_name.as_deref(), Some("dev"));
    }

    #[test]
    fn metadata_parses_vicinae_keywords_and_refresh() {
        let src = "-- @vicinae.schemaVersion 1\n-- @vicinae.title CPU Load\n-- @vicinae.keywords [\"cpu\", \"load\", \"monitor\"]\n-- @vicinae.refreshTime 5s\n-- @vicinae.mode inline\n";
        let m = parse_metadata_from_text(src).expect("metadata should be found");
        assert_eq!(m.title.as_deref(), Some("CPU Load"));
        assert_eq!(m.keywords, vec!["cpu", "load", "monitor"]);
        assert_eq!(m.refresh_seconds, Some(5));
    }

    #[test]
    fn metadata_parses_arguments() {
        let src = "# @vicinae.title Echo\n# @vicinae.argument1 {\"type\": \"text\", \"placeholder\": \"Message\", \"required\": true}\n# @vicinae.argument2 {\"type\": \"dropdown\", \"placeholder\": \"Level\", \"data\": [{\"title\": \"Info\", \"value\": \"info\"}, {\"title\": \"Error\", \"value\": \"err\"}]}\n";
        let m = parse_metadata_from_text(src).expect("metadata should be found");
        assert_eq!(m.arguments.len(), 2);
        assert_eq!(m.arguments[0].index, 1);
        assert_eq!(m.arguments[0].arg_type, "text");
        assert!(!m.arguments[0].optional);
        assert_eq!(m.arguments[1].arg_type, "dropdown");
        assert_eq!(
            m.arguments[1].data,
            vec![
                ("Info".into(), "info".into()),
                ("Error".into(), "err".into())
            ]
        );
    }

    #[test]
    fn metadata_secure_argument_becomes_password() {
        // Legacy Raycast `secure: true` (no `type`) → password.
        let src = "# @raycast.argument1 {\"secure\": true, \"placeholder\": \"Token\"}\n";
        let m = parse_metadata_from_text(src).expect("metadata should be found");
        assert_eq!(m.arguments[0].arg_type, "password");
        assert_eq!(m.arguments[0].placeholder.as_deref(), Some("Token"));
    }

    #[test]
    fn metadata_none_for_plain_script() {
        // No @raycast.*/@vicinae.* directives → None.
        assert!(parse_metadata_from_text("#!/bin/bash\necho hello\n").is_none());
        // A plain comment without the directive prefix is ignored.
        assert!(parse_metadata_from_text("# just a comment\n").is_none());
    }

    #[test]
    fn metadata_accepts_mixed_comment_markers() {
        // `//` (js), `--` (lua), `;` (ini-style) all work.
        let src = "// @vicinae.title JS Task\n-- @vicinae.author me\n; @vicinae.packageName misc\n";
        let m = parse_metadata_from_text(src).expect("metadata should be found");
        assert_eq!(m.title.as_deref(), Some("JS Task"));
        assert_eq!(m.author.as_deref(), Some("me"));
        assert_eq!(m.package_name.as_deref(), Some("misc"));
    }

    #[test]
    fn metadata_reader_does_not_read_large_script_body() {
        let mut script = b"#!/bin/sh\n# @vicinae.title Bounded read\n".to_vec();
        script.resize(METADATA_HEAD_BYTES * 128, b'x');
        let mut reader = std::io::Cursor::new(script);

        let metadata = parse_script_metadata_reader(&mut reader).expect("metadata should parse");

        assert_eq!(metadata.title.as_deref(), Some("Bounded read"));
        assert_eq!(reader.position(), METADATA_HEAD_BYTES as u64);
    }

    #[test]
    fn metadata_beyond_reader_prefix_is_ignored() {
        let mut script = vec![b'x'; METADATA_HEAD_BYTES];
        script.extend_from_slice(b"\n# @vicinae.title Too late\n");
        let mut reader = std::io::Cursor::new(script);

        assert!(parse_script_metadata_reader(&mut reader).is_none());
        assert_eq!(reader.position(), METADATA_HEAD_BYTES as u64);
    }

    #[test]
    fn metadata_survives_utf8_code_point_split_at_reader_limit() {
        let mut script = b"# @vicinae.title Unicode boundary\n".to_vec();
        script.resize(METADATA_HEAD_BYTES - 1, b' ');
        script.extend_from_slice("é".as_bytes());
        let mut reader = std::io::Cursor::new(script);

        let metadata = parse_script_metadata_reader(&mut reader).expect("metadata should parse");

        assert_eq!(metadata.title.as_deref(), Some("Unicode boundary"));
        assert_eq!(reader.position(), METADATA_HEAD_BYTES as u64);
    }

    #[test]
    fn discovery_reads_windows_scripts_folders_and_png_icons() {
        let root = tempfile::tempdir().unwrap();
        let scripts_dir = root.path().join("scripts");
        let folder = scripts_dir.join("Tools");
        fs::create_dir_all(&folder).unwrap();
        fs::write(
            scripts_dir.join("hello.ps1"),
            "# @vicinae.title Hello There\nWrite-Output hi\n",
        )
        .unwrap();
        fs::write(scripts_dir.join("ignored.txt"), "not a script").unwrap();
        fs::write(scripts_dir.join("hello.png"), [0x89, b'P', b'N', b'G']).unwrap();
        fs::write(scripts_dir.join("Tools.png"), [1, 2, 3]).unwrap();
        fs::write(folder.join("nested.cmd"), "@echo off\r\necho hi\r\n").unwrap();
        fs::write(folder.join("workspace.code-workspace"), "{}").unwrap();
        fs::write(folder.join("vscode.png"), [9, 9]).unwrap();

        let scripts = list_scripts(&scripts_dir.to_string_lossy()).unwrap();
        let hello = scripts
            .iter()
            .find(|script| script.name == "hello")
            .unwrap();
        assert_eq!(hello.ext, "ps1");
        assert!(!hello.is_folder);
        assert_eq!(hello.folder, None);
        assert_eq!(
            hello.icon.as_deref(),
            Some("data:image/png;base64,iVBORw==")
        );
        assert_eq!(
            hello.metadata.as_ref().and_then(|m| m.title.as_deref()),
            Some("Hello There")
        );
        assert!(!hello.path.contains('\\'));
        assert!(scripts.iter().all(|script| script.ext != "txt"));
        assert!(scripts.iter().all(|script| script.name != "ignored"));

        let folder_entry = scripts
            .iter()
            .find(|script| script.is_folder && script.name == "Tools")
            .unwrap();
        assert_eq!(folder_entry.ext, "");
        assert_eq!(folder_entry.folder, None);
        assert_eq!(
            folder_entry.icon.as_deref(),
            Some("data:image/png;base64,AQID")
        );

        let nested = scripts
            .iter()
            .find(|script| script.name == "nested")
            .unwrap();
        assert_eq!(nested.ext, "cmd");
        assert_eq!(nested.folder.as_deref(), Some("Tools"));
        let workspace = scripts
            .iter()
            .find(|script| script.name == "workspace")
            .unwrap();
        assert_eq!(workspace.ext, "code-workspace");
        assert_eq!(
            workspace.icon.as_deref(),
            Some("data:image/png;base64,CQk=")
        );
    }

    #[test]
    fn discovery_without_lnk_extraction_includes_lnk_entries() {
        let root = tempfile::tempdir().unwrap();
        fs::write(root.path().join("shortcut.lnk"), [0u8, 1, 2]).unwrap();
        let scripts = discover_scripts_with(&root.path().to_string_lossy(), false).unwrap();
        assert_eq!(scripts.len(), 1);
        assert_eq!(scripts[0].name, "shortcut");
        assert_eq!(scripts[0].ext, "lnk");
        assert_eq!(scripts[0].icon, None);
        assert_eq!(scripts[0].metadata, None);
    }

    #[test]
    fn discovery_handles_missing_empty_and_empty_arg() {
        let root = tempfile::tempdir().unwrap();
        assert!(list_scripts("").unwrap().is_empty());
        assert!(
            list_scripts(&root.path().join("missing").to_string_lossy())
                .unwrap()
                .is_empty()
        );
        assert!(
            list_scripts(&root.path().to_string_lossy())
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn base64_encoder_matches_padding_cases() {
        assert_eq!(base64_encode(b""), "");
        assert_eq!(base64_encode(b"f"), "Zg==");
        assert_eq!(base64_encode(b"fo"), "Zm8=");
        assert_eq!(base64_encode(b"foo"), "Zm9v");
        assert_eq!(base64_encode(b"foobar"), "Zm9vYmFy");
    }

    #[test]
    fn run_invocation_matches_reference_windows_commands() {
        let ps1 = build_run_invocation("C:/fixture/scripts/task.ps1");
        assert_eq!(ps1.program, "powershell.exe");
        assert_eq!(
            ps1.args,
            vec![
                "-NoProfile",
                "-NonInteractive",
                "-ExecutionPolicy",
                "Bypass",
                "-File",
                r"C:\fixture\scripts\task.ps1",
            ]
        );
        assert_eq!(ps1.working_dir, Some(PathBuf::from(r"C:\fixture\scripts")));

        let bat = build_run_invocation("C:/fixture/dir's/task.cmd");
        assert_eq!(
            bat.args,
            vec![
                "-NonInteractive",
                "-Command",
                r"Start-Process -FilePath 'C:\fixture\dir''s\task.cmd' -WindowStyle Hidden",
            ]
        );

        let workspace = build_run_invocation("C:/fixture/my.code-workspace");
        assert_eq!(
            workspace.args,
            vec![
                "-NonInteractive",
                "-Command",
                r#"Start-Process code -ArgumentList '"C:\fixture\my.code-workspace"' -WindowStyle Hidden"#,
            ]
        );
    }

    #[test]
    fn reveal_checks_existence_and_builds_raw_explorer_argument() {
        let root = tempfile::tempdir().unwrap();
        let missing = root.path().join("missing.txt");
        assert_eq!(
            reveal_path(&missing.to_string_lossy()).unwrap_err(),
            format!("Path does not exist: {}", missing.to_string_lossy())
        );
        assert_eq!(
            explorer_select_arg(r"C:\the path\file.txt"),
            "/select,\"C:\\the path\\file.txt\""
        );
    }

    #[test]
    fn preview_rejects_binary_and_truncates_lines_and_bytes() {
        let root = tempfile::tempdir().unwrap();
        let binary = root.path().join("binary.dat");
        fs::write(&binary, b"abc\0def").unwrap();
        assert_eq!(
            read_text_preview(&binary.to_string_lossy()).unwrap_err(),
            "Binary file"
        );

        let long = root.path().join("long.txt");
        fs::write(&long, vec![b'a'; TEXT_PREVIEW_MAX_BYTES + 100]).unwrap();
        let preview = read_text_preview(&long.to_string_lossy()).unwrap();
        assert_eq!(preview.len(), TEXT_PREVIEW_MAX_BYTES);

        let many_lines = root.path().join("lines.txt");
        let content = (0..100)
            .map(|index| format!("line {index}"))
            .collect::<Vec<_>>()
            .join("\n");
        fs::write(&many_lines, content).unwrap();
        let preview = read_text_preview(&many_lines.to_string_lossy()).unwrap();
        let lines: Vec<_> = preview.lines().collect();
        assert_eq!(lines.len(), TEXT_PREVIEW_MAX_LINES + 1);
        assert_eq!(lines[TEXT_PREVIEW_MAX_LINES], "…");
        assert_eq!(lines[0], "line 0");

        assert!(read_text_preview(&root.path().join("absent").to_string_lossy()).is_err());
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn capture_runs_cmd_and_reports_first_line_stdout_stderr_and_errors() {
        let root = tempfile::tempdir().unwrap();
        let ok = root.path().join("ok.cmd");
        fs::write(
            &ok,
            "@echo off\r\necho synthetic-capture\r\necho second\r\n",
        )
        .unwrap();
        assert_eq!(
            run_script_capture(&ok.to_string_lossy()).unwrap(),
            "synthetic-capture"
        );

        let empty = root.path().join("empty.cmd");
        fs::write(&empty, "@echo off\r\nexit /b 0\r\n").unwrap();
        assert_eq!(
            run_script_capture(&empty.to_string_lossy()).unwrap_err(),
            "Script produced no output"
        );

        let failing = root.path().join("failing.cmd");
        fs::write(
            &failing,
            "@echo off\r\necho synthetic-error 1>&2\r\nexit /b 1\r\n",
        )
        .unwrap();
        assert_eq!(
            run_script_capture(&failing.to_string_lossy()).unwrap_err(),
            "synthetic-error"
        );

        let unsupported = root.path().join("note.txt");
        fs::write(&unsupported, "x").unwrap();
        assert_eq!(
            run_script_capture(&unsupported.to_string_lossy()).unwrap_err(),
            "inline mode only supports .bat/.cmd/.ps1/.sh scripts on Windows"
        );
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn capture_timeout_terminates_the_script_process_tree() {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;

        let root = tempfile::tempdir().unwrap();
        let slow = root.path().join("slow.cmd");
        fs::write(&slow, "@echo off\r\nping -n 6 127.0.0.1 >nul\r\n").unwrap();
        let mut cmd = std::process::Command::new("cmd");
        cmd.arg("/c").arg(&slow);
        cmd.creation_flags(CREATE_NO_WINDOW);

        let started = std::time::Instant::now();
        let error =
            run_and_read_first_line_with_timeout(&mut cmd, std::time::Duration::from_millis(150))
                .unwrap_err();
        assert_eq!(error, "Script timed out (>10s)");
        assert!(started.elapsed() < std::time::Duration::from_secs(5));
    }
}

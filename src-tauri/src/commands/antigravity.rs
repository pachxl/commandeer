use serde::Serialize;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tauri::Manager;

const AGY_NOT_FOUND: &str =
    "Antigravity CLI (agy) not found. Install it, sign in by running agy once, then reopen Commandeer.";
const AGY_SIGNED_OUT: &str =
    "Antigravity is signed out. Run agy in a terminal and sign in, then reopen Commandeer.";
/// `agy usage` boots the CLI's language server and makes two network calls;
/// it normally finishes in ~3 s. Anything past this is treated as a hang.
const USAGE_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug, Serialize, PartialEq)]
pub struct AntigravityLimit {
    pub id: String,
    /// `"5h"` or `"weekly"` as reported by the CLI.
    pub window: String,
    pub percent_used: f64,
    /// RFC 3339 reset time, or empty when the bucket is untouched (the CLI
    /// reports the Unix epoch for a bucket that has no usage yet).
    pub resets_at: String,
}

#[derive(Debug, Serialize, PartialEq)]
pub struct AntigravityGroup {
    pub name: String,
    pub models: String,
    pub limits: Vec<AntigravityLimit>,
}

#[derive(Debug, Serialize, PartialEq)]
pub struct AntigravityUsage {
    pub groups: Vec<AntigravityGroup>,
}

fn home_dir() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
}

fn exe_name() -> &'static str {
    if cfg!(target_os = "windows") {
        "agy.exe"
    } else {
        "agy"
    }
}

/// Locate the `agy` executable. PATH first, then the installer's default
/// locations — a GUI-launched app (macOS especially) does not inherit the
/// login shell's PATH, so the PATH lookup alone is not enough.
fn find_agy() -> Option<PathBuf> {
    let name = exe_name();
    if let Some(path) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path) {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }

    let mut candidates: Vec<PathBuf> = Vec::new();
    #[cfg(target_os = "windows")]
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        candidates.push(PathBuf::from(local).join("agy").join("bin").join(name));
    }
    if let Some(home) = home_dir() {
        candidates.push(home.join(".local").join("bin").join(name));
        candidates.push(home.join(".agy").join("bin").join(name));
        candidates.push(
            home.join(".local")
                .join("share")
                .join("agy")
                .join("bin")
                .join(name),
        );
    }
    #[cfg(target_os = "macos")]
    {
        candidates.push(PathBuf::from("/opt/homebrew/bin/agy"));
        candidates.push(PathBuf::from("/usr/local/bin/agy"));
    }
    #[cfg(target_os = "linux")]
    candidates.push(PathBuf::from("/usr/local/bin/agy"));

    candidates.into_iter().find(|p| p.is_file())
}

fn looks_signed_out(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.contains("not logged in") || lower.contains("sign in") || lower.contains("login")
}

fn models_list(description: &str) -> String {
    description
        .strip_prefix("Models within this group:")
        .unwrap_or(description)
        .trim()
        .to_string()
}

/// Normalize `agy usage --json` output into the panel's display model. The
/// CLI reports *remaining* fractions; the panel shows percent *used* like the
/// Claude and Codex panels.
fn parse_usage_output(stdout: &str) -> Result<AntigravityUsage, String> {
    let payload: Value =
        serde_json::from_str(stdout.trim()).map_err(|e| format!("parse agy usage output: {e}"))?;

    let status = payload.get("status").and_then(Value::as_str).unwrap_or("");
    if status != "SUCCESS" {
        let response = payload
            .get("response")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        if looks_signed_out(response) {
            return Err(AGY_SIGNED_OUT.to_string());
        }
        return Err(if response.is_empty() {
            format!("agy usage failed ({status})")
        } else {
            format!("agy usage failed: {response}")
        });
    }

    let groups = payload
        .pointer("/command/data/groups")
        .and_then(Value::as_array)
        .ok_or("agy usage response did not include quota groups")?;

    let groups = groups
        .iter()
        .filter_map(|group| {
            let name = group.get("name")?.as_str()?.to_string();
            let models = models_list(
                group
                    .get("description")
                    .and_then(Value::as_str)
                    .unwrap_or(""),
            );
            let mut limits = group
                .get("buckets")
                .and_then(Value::as_array)
                .map(|buckets| {
                    buckets
                        .iter()
                        .filter_map(|bucket| {
                            let remaining = bucket.get("remaining_fraction")?.as_f64()?;
                            let reset = bucket
                                .get("reset_time")
                                .and_then(Value::as_str)
                                .unwrap_or("");
                            Some(AntigravityLimit {
                                id: bucket
                                    .get("id")
                                    .and_then(Value::as_str)
                                    .unwrap_or("")
                                    .to_string(),
                                window: bucket
                                    .get("window")
                                    .and_then(Value::as_str)
                                    .unwrap_or("")
                                    .to_string(),
                                percent_used: ((1.0 - remaining) * 100.0).clamp(0.0, 100.0),
                                resets_at: if reset.starts_with("1970-") {
                                    String::new()
                                } else {
                                    reset.to_string()
                                },
                            })
                        })
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            // Shortest window first, matching the Claude panel's session → week order.
            limits.sort_by_key(|l| if l.window == "5h" { 0 } else { 1 });
            (!limits.is_empty()).then_some(AntigravityGroup {
                name,
                models,
                limits,
            })
        })
        .collect::<Vec<_>>();

    if groups.is_empty() {
        return Err("agy usage response did not include any quota buckets".to_string());
    }
    Ok(AntigravityUsage { groups })
}

fn run_agy_usage(agy: &Path, log_file: Option<&Path>) -> Result<String, String> {
    let mut cmd = std::process::Command::new(agy);
    // Each run otherwise writes a fresh timestamped file into agy's own log
    // directory; polling would pile those up. A fixed path is overwritten.
    if let Some(log) = log_file {
        cmd.arg("--log-file").arg(log);
    }
    cmd.args(["usage", "--json"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let child = cmd.spawn().map_err(|e| format!("run agy: {e}"))?;
    let (tx, rx) = std::sync::mpsc::channel();
    let pid = child.id();
    std::thread::spawn(move || {
        let _ = tx.send(child.wait_with_output());
    });
    let output = match rx.recv_timeout(USAGE_TIMEOUT) {
        Ok(result) => result.map_err(|e| format!("run agy: {e}"))?,
        Err(_) => {
            kill_pid(pid);
            return Err("agy usage timed out".to_string());
        }
    };

    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    if !output.status.success() && stdout.trim().is_empty() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        if looks_signed_out(&stderr) {
            return Err(AGY_SIGNED_OUT.to_string());
        }
        let detail = stderr.trim().lines().last().unwrap_or("").to_string();
        return Err(format!("agy usage exited with {}: {detail}", output.status));
    }
    Ok(stdout)
}

fn kill_pid(pid: u32) {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let _ = std::process::Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/T", "/F"])
            .creation_flags(CREATE_NO_WINDOW)
            .status();
    }
    #[cfg(unix)]
    {
        let _ = std::process::Command::new("kill")
            .args(["-9", &pid.to_string()])
            .status();
    }
}

/// Antigravity quota usage via the `agy usage --json` CLI subcommand. The CLI
/// owns Antigravity's Google sign-in and token refresh, so Commandeer never
/// touches the credentials; only the quota numbers reach the webview.
#[tauri::command]
pub async fn antigravity_usage(app: tauri::AppHandle) -> Result<AntigravityUsage, String> {
    let agy = find_agy().ok_or(AGY_NOT_FOUND)?;
    let log_file = app.path().app_cache_dir().ok().and_then(|dir| {
        std::fs::create_dir_all(&dir).ok()?;
        Some(dir.join("agy-usage.log"))
    });
    let stdout = tokio::task::spawn_blocking(move || run_agy_usage(&agy, log_file.as_deref()))
        .await
        .map_err(|e| format!("agy usage task failed: {e}"))??;
    parse_usage_output(&stdout)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"{"conversation_id":"","status":"SUCCESS","response":"...","command":{"name":"usage","data":{"description":"Within each group...","groups":[
        {"name":"Gemini Models","description":"Models within this group: Gemini 4 Neon, Gemini 4 Carbon","buckets":[
            {"id":"gemini-weekly","name":"Weekly Limit Remaining","window":"weekly","remaining_fraction":0.9273344874382019,"reset_time":"2026-12-15T15:49:26Z"},
            {"id":"gemini-5h","name":"Five Hour Limit Remaining","window":"5h","remaining_fraction":0.96,"reset_time":"2026-12-09T12:41:58Z"}]},
        {"name":"Claude and GPT models","description":"Models within this group: Claude Opus 5.5","buckets":[
            {"id":"3p-weekly","name":"Weekly Limit Remaining","window":"weekly","remaining_fraction":1,"reset_time":"1970-01-01T00:00:00Z"},
            {"id":"3p-5h","name":"Five Hour Limit Remaining","window":"5h","remaining_fraction":1,"reset_time":"1970-01-01T00:00:00Z"}]}]}}}"#;

    #[test]
    fn parses_groups_and_converts_remaining_to_used() {
        let usage = parse_usage_output(SAMPLE).unwrap();
        assert_eq!(usage.groups.len(), 2);

        let gemini = &usage.groups[0];
        assert_eq!(gemini.name, "Gemini Models");
        assert_eq!(gemini.models, "Gemini 4 Neon, Gemini 4 Carbon");
        assert_eq!(gemini.limits[0].window, "5h");
        assert!((gemini.limits[0].percent_used - 4.0).abs() < 1e-9);
        assert_eq!(gemini.limits[0].resets_at, "2026-12-09T12:41:58Z");
        assert_eq!(gemini.limits[1].window, "weekly");
        assert!((gemini.limits[1].percent_used - 7.27).abs() < 0.01);
    }

    #[test]
    fn untouched_bucket_has_no_reset_time() {
        let usage = parse_usage_output(SAMPLE).unwrap();
        let third_party = &usage.groups[1];
        assert_eq!(third_party.limits[0].percent_used, 0.0);
        assert_eq!(third_party.limits[0].resets_at, "");
    }

    #[test]
    fn signed_out_status_maps_to_guidance() {
        let err = parse_usage_output(
            r#"{"status":"ERROR","response":"error getting token source: You are not logged into Antigravity."}"#,
        )
        .unwrap_err();
        assert_eq!(err, AGY_SIGNED_OUT);
    }

    #[test]
    fn other_failures_surface_the_response() {
        let err = parse_usage_output(r#"{"status":"ERROR","response":"backend unavailable"}"#)
            .unwrap_err();
        assert_eq!(err, "agy usage failed: backend unavailable");
    }
}

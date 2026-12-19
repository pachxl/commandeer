//! Antigravity quota command port backed by the `agy usage --json` CLI.

use std::{
    ffi::OsString,
    path::{Path, PathBuf},
    time::Duration,
};

use serde_json::Value;

use crate::{
    context::UsageContext,
    process::{ProcessError, ProcessSpec},
    types::{AntigravityGroup, AntigravityLimit, AntigravityUsage},
};

pub const AGY_NOT_FOUND: &str = "Antigravity CLI (agy) not found. Install it, sign in by running agy once, then reopen Commandeer.";
pub const AGY_SIGNED_OUT: &str =
    "Antigravity is signed out. Run agy in a terminal and sign in, then reopen Commandeer.";
/// `agy usage` boots the CLI's language server and makes two network calls;
/// it normally finishes in ~3 s. Anything past this is treated as a hang.
pub const USAGE_TIMEOUT: Duration = Duration::from_secs(30);
pub const AGY_LOG_FILE_NAME: &str = "agy-usage.log";
pub const AGY_USAGE_ERROR: &str = "agy usage returned no quota groups";

fn exe_name() -> &'static str {
    if cfg!(target_os = "windows") {
        "agy.exe"
    } else {
        "agy"
    }
}

/// PATH first, then the installer's default locations.
pub fn find_agy(context: &UsageContext) -> Option<PathBuf> {
    let name = exe_name();
    if let Some(path) = context.env.path_var() {
        for dir in std::env::split_paths(path) {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }

    let mut candidates: Vec<PathBuf> = Vec::new();
    #[cfg(target_os = "windows")]
    if let Some(local) = context.env.local_app_data() {
        candidates.push(local.join("agy").join("bin").join(name));
    }
    if let Ok(home) = context.env.home_dir() {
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
    candidates.into_iter().find(|path| path.is_file())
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
        .to_owned()
}

/// Normalize `agy usage --json` output into the panel's display model. The CLI
/// reports remaining fractions; the panel shows percent used.
pub fn parse_usage_output(stdout: &str) -> Result<AntigravityUsage, String> {
    let payload: Value = serde_json::from_str(stdout.trim())
        .map_err(|error| format!("parse agy usage output: {error}"))?;

    let status = payload.get("status").and_then(Value::as_str).unwrap_or("");
    if status != "SUCCESS" {
        let response = payload
            .get("response")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        if looks_signed_out(response) {
            return Err(AGY_SIGNED_OUT.to_owned());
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
        .ok_or_else(|| "agy usage response did not include quota groups".to_owned())?;

    let groups = groups
        .iter()
        .filter_map(|group| {
            let name = group.get("name")?.as_str()?.to_owned();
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
                                    .to_owned(),
                                window: bucket
                                    .get("window")
                                    .and_then(Value::as_str)
                                    .unwrap_or("")
                                    .to_owned(),
                                percent_used: ((1.0 - remaining) * 100.0).clamp(0.0, 100.0),
                                resets_at: if reset.starts_with("1970-") {
                                    String::new()
                                } else {
                                    reset.to_owned()
                                },
                            })
                        })
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            // Shortest window first, matching the Claude panel's session -> week order.
            limits.sort_by_key(|limit| if limit.window == "5h" { 0 } else { 1 });
            (!limits.is_empty()).then_some(AntigravityGroup {
                name,
                models,
                limits,
            })
        })
        .collect::<Vec<_>>();

    if groups.is_empty() {
        return Err("agy usage response did not include any quota buckets".to_owned());
    }
    Ok(AntigravityUsage { groups })
}

fn run_agy_usage(
    context: &UsageContext,
    agy: &Path,
    log_file: Option<&Path>,
) -> Result<String, String> {
    let mut args: Vec<OsString> = Vec::new();
    // Each run otherwise writes a fresh timestamped file into agy's own log
    // directory; polling would pile those up. A fixed path is overwritten.
    if let Some(log) = log_file {
        args.push("--log-file".into());
        args.push(log.as_os_str().to_owned());
    }
    args.push("usage".into());
    args.push("--json".into());
    let spec = ProcessSpec {
        program: agy.to_path_buf(),
        args,
        timeout: USAGE_TIMEOUT,
    };
    let output = match context.process.run(&spec) {
        Ok(output) => output,
        Err(ProcessError::Timeout) => return Err("agy usage timed out".to_owned()),
        Err(ProcessError::Failed(error)) => return Err(format!("run agy: {error}")),
    };

    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    if !output.success && stdout.trim().is_empty() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        if looks_signed_out(&stderr) {
            return Err(AGY_SIGNED_OUT.to_owned());
        }
        let detail = stderr.trim().lines().last().unwrap_or("");
        return Err(format!("agy usage exited with {}: {detail}", output.status));
    }
    Ok(stdout)
}

pub fn fetch_antigravity_usage(context: &UsageContext) -> Result<AntigravityUsage, String> {
    let agy = find_agy(context).ok_or_else(|| AGY_NOT_FOUND.to_owned())?;
    let log_file = std::fs::create_dir_all(&context.cache_dir)
        .ok()
        .map(|()| context.cache_dir.join(AGY_LOG_FILE_NAME));
    let stdout = run_agy_usage(context, &agy, log_file.as_deref())?;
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
        let error = parse_usage_output(
            r#"{"status":"ERROR","response":"error getting token source: You are not logged into Antigravity."}"#,
        )
        .unwrap_err();
        assert_eq!(error, AGY_SIGNED_OUT);
    }

    #[test]
    fn other_failures_surface_the_response() {
        let error = parse_usage_output(r#"{"status":"ERROR","response":"backend unavailable"}"#)
            .unwrap_err();
        assert_eq!(error, "agy usage failed: backend unavailable");
    }
}

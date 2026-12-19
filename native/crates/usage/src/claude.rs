//! Claude Code OAuth usage command port.

use serde_json::Value;

use crate::{
    context::UsageContext,
    http::HttpRequest,
    secret::SecretString,
    types::{ClaudeLimit, ClaudeModel, ClaudeScope, ClaudeUsage},
};

pub fn credentials_path(env: &crate::env::UsageEnvironment) -> Result<std::path::PathBuf, String> {
    let home = env.home_dir()?;
    Ok(home.join(".claude").join(".credentials.json"))
}

fn credentials_from_file(env: &crate::env::UsageEnvironment) -> Result<SecretString, String> {
    let path = credentials_path(env)?;
    std::fs::read_to_string(&path)
        .map(SecretString::new)
        .map_err(|error| format!("read {}: {error}", path.display()))
}

fn normalized_window(payload: &Value, source_key: &str, kind: &str) -> Option<ClaudeLimit> {
    let window = payload.get(source_key)?.as_object()?;
    let percent = window.get("utilization")?.as_f64()?;
    let resets_at = window
        .get("resets_at")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    Some(ClaudeLimit {
        kind: kind.to_owned(),
        percent,
        severity: if percent >= 90.0 {
            "error"
        } else if percent >= 75.0 {
            "warning"
        } else {
            "normal"
        }
        .to_owned(),
        resets_at,
        scope: None,
    })
}

fn limit_from_value(value: &Value) -> ClaudeLimit {
    ClaudeLimit {
        kind: value
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        percent: value
            .get("percent")
            .and_then(Value::as_f64)
            .unwrap_or_default(),
        severity: value
            .get("severity")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        resets_at: value
            .get("resets_at")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        scope: value.get("scope").and_then(Value::as_object).map(|scope| {
            let model = scope
                .get("model")
                .and_then(Value::as_object)
                .map(|model| ClaudeModel {
                    display_name: model
                        .get("display_name")
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                });
            ClaudeScope { model }
        }),
    }
}

/// Accept both the current top-level `five_hour` / `seven_day` windows and
/// the legacy `limits` array, producing one typed contract.
pub fn normalize_usage_payload(payload: &Value) -> ClaudeUsage {
    if let Some(limits) = payload.get("limits").and_then(Value::as_array) {
        return ClaudeUsage {
            limits: limits.iter().map(limit_from_value).collect(),
        };
    }
    let limits = [
        normalized_window(payload, "five_hour", "session"),
        normalized_window(payload, "seven_day", "weekly_all"),
    ]
    .into_iter()
    .flatten()
    .collect();
    ClaudeUsage { limits }
}

pub fn fetch_claude_usage(context: &UsageContext) -> Result<ClaudeUsage, String> {
    let raw = credentials_from_file(&context.env)?;
    let credentials: Value = serde_json::from_str(raw.expose())
        .map_err(|error| format!("parse credentials: {error}"))?;
    let token = credentials
        .get("claudeAiOauth")
        .and_then(|oauth| oauth.get("accessToken"))
        .and_then(Value::as_str)
        .ok_or_else(|| "no Claude OAuth access token found".to_owned())?;
    let token = SecretString::new(token);

    let request = HttpRequest::get(context.endpoints.claude_usage.clone())
        .bearer_auth(&token)
        .header("anthropic-beta", "oauth-2025-04-20")
        .header("Content-Type", "application/json");
    let response = context
        .http
        .get(&request)
        .map_err(|error| format!("usage request failed: {error}"))?;

    let status = response.status();
    if status == reqwest::StatusCode::TOO_MANY_REQUESTS {
        let retry_after = response
            .header("retry-after")
            .and_then(|value| value.parse::<u64>().ok())
            .unwrap_or(300);
        return Err(format!("rate limited; retry after {retry_after}s"));
    }
    if !status.is_success() {
        return Err(format!("usage endpoint returned {status}"));
    }
    let body = response
        .into_body()
        .map_err(|error| format!("parse usage response: {error}"))?;
    let payload: Value =
        serde_json::from_str(&body).map_err(|error| format!("parse usage response: {error}"))?;
    Ok(normalize_usage_payload(&payload))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn normalizes_current_usage_windows() {
        let normalized = normalize_usage_payload(&json!({
            "five_hour": {
                "utilization": 24.5,
                "resets_at": "2026-08-08T17:00:00Z"
            },
            "seven_day": {
                "utilization": 81.0,
                "resets_at": "2026-08-12T09:00:00Z"
            },
            "seven_day_sonnet": null,
            "extra_usage": { "is_enabled": false }
        }));

        assert_eq!(normalized.limits.len(), 2);
        assert_eq!(normalized.limits[0].kind, "session");
        assert_eq!(normalized.limits[0].percent, 24.5);
        assert_eq!(normalized.limits[0].severity, "normal");
        assert_eq!(normalized.limits[1].kind, "weekly_all");
        assert_eq!(normalized.limits[1].percent, 81.0);
        assert_eq!(normalized.limits[1].severity, "warning");
    }

    #[test]
    fn preserves_legacy_limits_payload() {
        let payload = json!({
            "limits": [{
                "kind": "session",
                "percent": 42,
                "severity": "normal",
                "resets_at": "2026-08-08T17:00:00Z",
                "scope": null
            }]
        });
        let normalized = normalize_usage_payload(&payload);
        assert_eq!(normalized.limits.len(), 1);
        assert_eq!(normalized.limits[0].kind, "session");
        assert_eq!(normalized.limits[0].percent, 42.0);
        assert_eq!(normalized.limits[0].scope, None);
    }

    #[test]
    fn skips_absent_or_null_windows() {
        let normalized = normalize_usage_payload(&json!({
            "five_hour": null,
            "seven_day": { "utilization": 12.0, "resets_at": null }
        }));
        assert_eq!(normalized.limits.len(), 1);
        assert_eq!(normalized.limits[0].kind, "weekly_all");
        assert_eq!(normalized.limits[0].resets_at, "");
    }
}

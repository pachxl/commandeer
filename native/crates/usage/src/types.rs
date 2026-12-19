//! Typed data shapes matching the Tauri command responses consumed by the
//! usage panels. Only display-safe usage fields are represented; Codex account
//! identifiers and email fields are ignored during deserialization.

use serde::{Deserialize, Deserializer, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct ClaudeModel {
    #[serde(default)]
    pub display_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct ClaudeScope {
    #[serde(default)]
    pub model: Option<ClaudeModel>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct ClaudeLimit {
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub percent: f64,
    #[serde(default)]
    pub severity: String,
    #[serde(default)]
    pub resets_at: String,
    #[serde(default)]
    pub scope: Option<ClaudeScope>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct ClaudeUsage {
    #[serde(default)]
    pub limits: Vec<ClaudeLimit>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CodexRateLimitWindow {
    pub used_percent: u32,
    pub limit_window_seconds: Option<u64>,
    pub reset_at: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CodexRateLimit {
    pub allowed: bool,
    pub limit_reached: bool,
    pub primary_window: Option<CodexRateLimitWindow>,
    pub secondary_window: Option<CodexRateLimitWindow>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CodexAdditionalRateLimit {
    pub limit_name: String,
    pub metered_feature: String,
    pub rate_limit: CodexRateLimit,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CodexCredits {
    pub has_credits: bool,
    pub unlimited: bool,
    pub balance: Option<String>,
}

fn null_to_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de> + Default,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

/// Deliberately contains only display-safe usage fields. The upstream response
/// also includes account identifiers and email; serde ignores them so they
/// never cross the command boundary or enter cached state.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct CodexUsage {
    pub plan_type: Option<String>,
    pub rate_limit: Option<CodexRateLimit>,
    #[serde(default, deserialize_with = "null_to_default")]
    pub additional_rate_limits: Vec<CodexAdditionalRateLimit>,
    pub credits: Option<CodexCredits>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AntigravityLimit {
    pub id: String,
    /// `"5h"` or `"weekly"` as reported by the CLI.
    pub window: String,
    pub percent_used: f64,
    /// RFC 3339 reset time, or empty when the bucket is untouched.
    pub resets_at: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AntigravityGroup {
    pub name: String,
    pub models: String,
    pub limits: Vec<AntigravityLimit>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AntigravityUsage {
    pub groups: Vec<AntigravityGroup>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codex_usage_drops_identity_fields_and_accepts_null_additional_limits() {
        let usage: CodexUsage = serde_json::from_str(
            r#"{
                "email":"private@example.com",
                "user_id":"private-user",
                "plan_type":"plus",
                "rate_limit":null,
                "additional_rate_limits":null,
                "credits":null
            }"#,
        )
        .unwrap();
        let serialized = serde_json::to_string(&usage).unwrap();
        assert!(!serialized.contains("private@example.com"));
        assert!(!serialized.contains("private-user"));
        assert!(usage.additional_rate_limits.is_empty());
        assert_eq!(usage.plan_type.as_deref(), Some("plus"));
    }

    #[test]
    fn codex_usage_ignores_unknown_credit_and_window_fields() {
        let usage: CodexUsage = serde_json::from_str(
            r#"{
                "plan_type":"plus",
                "rate_limit":{
                    "allowed":true,
                    "limit_reached":false,
                    "primary_window":{
                        "used_percent":7,
                        "limit_window_seconds":18000,
                        "reset_after_seconds":900,
                        "reset_at":1783944000
                    },
                    "secondary_window":null
                },
                "additional_rate_limits":[],
                "credits":{
                    "has_credits":false,
                    "unlimited":false,
                    "overage_limit_reached":false,
                    "balance":"0",
                    "approx_local_messages":[],
                    "approx_cloud_messages":[]
                }
            }"#,
        )
        .unwrap();
        assert_eq!(
            usage
                .rate_limit
                .and_then(|limit| limit.primary_window)
                .map(|window| window.used_percent),
            Some(7)
        );
        assert_eq!(
            usage.credits.and_then(|credits| credits.balance),
            Some("0".to_owned())
        );
    }

    #[test]
    fn claude_scope_display_name_round_trips() {
        let limit: ClaudeLimit = serde_json::from_str(
            r#"{
                "kind":"weekly_scoped",
                "percent":42,
                "severity":"normal",
                "resets_at":"2026-08-08T17:00:00Z",
                "scope":{"model":{"display_name":"Fable"}}
            }"#,
        )
        .unwrap();
        assert_eq!(
            limit
                .scope
                .and_then(|scope| scope.model)
                .and_then(|model| model.display_name)
                .as_deref(),
            Some("Fable")
        );
    }
}

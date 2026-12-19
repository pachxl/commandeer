//! Codex OAuth usage command port.

use reqwest::header::HeaderValue;
use serde_json::Value;

use crate::{context::UsageContext, http::HttpRequest, secret::SecretString, types::CodexUsage};

/// `auth.json` is the current format; the legacy credentials path remains a
/// fallback for older builds. Order is significant.
pub fn credential_paths(
    env: &crate::env::UsageEnvironment,
) -> Result<[std::path::PathBuf; 2], String> {
    let home = env.home_dir()?;
    Ok([
        home.join(".codex").join("auth.json"),
        home.join(".Codex").join(".credentials.json"),
    ])
}

fn credentials_from_file(env: &crate::env::UsageEnvironment) -> Result<SecretString, String> {
    let paths = credential_paths(env)?;
    let mut errors = Vec::new();
    for path in paths {
        match std::fs::read_to_string(&path) {
            Ok(raw) => return Ok(SecretString::new(raw)),
            Err(error) => errors.push(format!("{}: {error}", path.display())),
        }
    }
    Err(format!(
        "Codex credentials not found — {}",
        errors.join("; ")
    ))
}

pub fn credential_field<'a>(credentials: &'a Value, name: &str) -> Option<&'a str> {
    credentials
        .get("tokens")
        .and_then(|tokens| tokens.get(name))
        .and_then(Value::as_str)
        .or_else(|| credentials.get(name).and_then(Value::as_str))
}

pub fn fetch_codex_usage(context: &UsageContext) -> Result<CodexUsage, String> {
    let raw = credentials_from_file(&context.env)?;
    let credentials: Value = serde_json::from_str(raw.expose())
        .map_err(|error| format!("parse Codex credentials: {error}"))?;
    let token = credential_field(&credentials, "access_token")
        .ok_or_else(|| "no Codex OAuth access token found".to_owned())?;
    let token = SecretString::new(token);
    let account_id = credential_field(&credentials, "account_id").map(SecretString::new);

    let mut request = HttpRequest::get(context.endpoints.codex_usage.clone()).bearer_auth(&token);
    if let Some(account_id) = account_id {
        HeaderValue::from_str(account_id.expose())
            .map_err(|error| format!("invalid Codex account id: {error}"))?;
        request = request.header("ChatGPT-Account-Id", account_id.expose());
    }

    let response = context
        .http
        .get(&request)
        .map_err(|error| format!("Codex usage request failed: {error}"))?;
    let status = response.status();
    if status == reqwest::StatusCode::UNAUTHORIZED || status == reqwest::StatusCode::FORBIDDEN {
        return Err("Codex login expired — run `codex login` and try again".to_owned());
    }
    if status == reqwest::StatusCode::TOO_MANY_REQUESTS {
        let retry_after = response
            .header("retry-after")
            .and_then(|value| value.parse::<u64>().ok())
            .unwrap_or(300);
        return Err(format!("rate limited; retry after {retry_after}s"));
    }
    if !status.is_success() {
        return Err(format!("Codex usage endpoint returned {status}"));
    }
    let body = response
        .into_body()
        .map_err(|error| format!("read Codex usage response: {error}"))?;
    serde_json::from_str::<CodexUsage>(&body)
        .map_err(|error| format!("parse Codex usage response: {error}"))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn reads_current_nested_credentials() {
        let credentials = json!({"tokens": {"access_token": "token", "account_id": "account"}});
        assert_eq!(
            credential_field(&credentials, "access_token"),
            Some("token")
        );
        assert_eq!(
            credential_field(&credentials, "account_id"),
            Some("account")
        );
    }

    #[test]
    fn reads_legacy_top_level_credentials() {
        let credentials = json!({"access_token": "token", "account_id": "account"});
        assert_eq!(
            credential_field(&credentials, "access_token"),
            Some("token")
        );
        assert_eq!(
            credential_field(&credentials, "account_id"),
            Some("account")
        );
    }
}

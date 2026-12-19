//! Raw Tauri own-origin export format and allowlisted parser.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::{BadExportReason, BridgeError};
use crate::model::{
    FrecencyBook, MAX_LAST_COMMAND_BYTES, NativeUiPreferences, is_known_confirmation_key,
    parse_frecency_entry,
};
use crate::{
    ALLOWLISTED_KEYS, EXPORT_FORMAT, KEY_ANTIGRAVITY_USAGE_VISIBLE, KEY_CLAUDE_USAGE_VISIBLE,
    KEY_CODEX_USAGE_VISIBLE, KEY_CONFIRM_SUPPRESSED, KEY_FRECENCY, KEY_GAME_MODE, KEY_LAST_COMMAND,
    KEY_SYSTEM_STATS_VISIBLE, KEY_WEB_SEARCH_VISIBLE, MAX_CONFIRMATION_ITEMS,
    MAX_ENTRY_VALUE_BYTES, MAX_EXPORT_BYTES, MAX_RAW_FRECENCY_ENTRIES, MAX_WARNINGS,
    SCHEMA_VERSION,
};

/// Producer-side representation of a raw allowlisted Tauri export.
///
/// The exporter WebView runtime helper is separate; it writes this JSON shape
/// from its own origin's `localStorage`. Constructing this document does not
/// read any storage. Parsing on the bridge side is stricter and ignores
/// non-allowlisted entries and extra envelope fields.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RawTauriExport {
    pub format: String,
    pub version: u32,
    pub origin: String,
    pub exported_at_ms: u64,
    pub entries: BTreeMap<String, String>,
}

impl RawTauriExport {
    pub fn new(
        origin: impl Into<String>,
        exported_at_ms: u64,
        entries: BTreeMap<String, String>,
    ) -> Self {
        Self {
            format: EXPORT_FORMAT.to_string(),
            version: SCHEMA_VERSION,
            origin: origin.into(),
            exported_at_ms,
            entries,
        }
    }

    /// Serialize this raw export. Callers remain responsible for writing it
    /// atomically at the explicit export path.
    pub fn to_json_bytes(&self) -> Result<Vec<u8>, BridgeError> {
        let mut bytes = serde_json::to_vec_pretty(self).map_err(|error| {
            BridgeError::InvalidConfiguration(format!(
                "failed to serialize raw export document: {error}"
            ))
        })?;
        bytes.push(b'\n');
        Ok(bytes)
    }
}

/// Non-fatal issues found while sanitizing an otherwise valid export.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImportWarning {
    /// An allowlisted key held a non-string raw value; it was treated as absent.
    NonStringEntry { key: String },
    /// An allowlisted key held a raw string larger than the per-entry bound.
    OversizedEntry { key: String },
    /// A JSON-valued allowlisted key could not be parsed; it was dropped.
    MalformedEntry { key: String },
    /// One frecency entry was invalid and was discarded.
    InvalidFrecencyEntry { id: String },
    /// A remembered confirmation key is not known to the reference; ignored.
    UnknownConfirmationKey { key: String },
    /// A confirmation suppression item was not a string; ignored.
    InvalidConfirmationItem,
}

/// Result of parsing and sanitizing a raw export envelope.
#[derive(Debug, Clone, PartialEq)]
pub struct VerifiedExport {
    pub origin: String,
    pub exported_at_ms: u64,
    pub fingerprint: String,
    pub preferences: NativeUiPreferences,
    /// Number of entries whose keys were not allowlisted and were ignored.
    pub ignored_entries: usize,
    pub warnings: Vec<ImportWarning>,
}

pub fn is_allowlisted_key(key: &str) -> bool {
    ALLOWLISTED_KEYS.contains(&key)
}

/// Stable, non-cryptographic content fingerprint used for idempotent import
/// and journal verification. FNV-1a over the exact export bytes.
pub fn export_fingerprint(bytes: &[u8]) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")
}

fn push_warning(warnings: &mut Vec<ImportWarning>, warning: ImportWarning) {
    if warnings.len() < MAX_WARNINGS {
        warnings.push(warning);
    }
}

fn parse_frecency(raw: &str, warnings: &mut Vec<ImportWarning>, key: &str) -> FrecencyBook {
    let value: Value = match serde_json::from_str(raw) {
        Ok(value) => value,
        Err(_) => {
            push_warning(
                warnings,
                ImportWarning::MalformedEntry {
                    key: key.to_string(),
                },
            );
            return FrecencyBook::new();
        }
    };
    let Value::Object(map) = value else {
        push_warning(
            warnings,
            ImportWarning::MalformedEntry {
                key: key.to_string(),
            },
        );
        return FrecencyBook::new();
    };
    if map.len() > MAX_RAW_FRECENCY_ENTRIES {
        push_warning(
            warnings,
            ImportWarning::OversizedEntry {
                key: key.to_string(),
            },
        );
        return FrecencyBook::new();
    }
    let mut book = FrecencyBook::new();
    for (id, value) in map {
        if id.is_empty() || id.len() > crate::MAX_COMMAND_ID_BYTES {
            push_warning(warnings, ImportWarning::InvalidFrecencyEntry { id });
            continue;
        }
        match parse_frecency_entry(&value) {
            Some(entry) => book.insert(id, entry),
            None => push_warning(warnings, ImportWarning::InvalidFrecencyEntry { id }),
        }
    }
    book
}

fn parse_confirmations(raw: &str, warnings: &mut Vec<ImportWarning>, key: &str) -> Vec<String> {
    let value: Value = match serde_json::from_str(raw) {
        Ok(value) => value,
        Err(_) => {
            push_warning(
                warnings,
                ImportWarning::MalformedEntry {
                    key: key.to_string(),
                },
            );
            return Vec::new();
        }
    };
    let Value::Array(items) = value else {
        push_warning(
            warnings,
            ImportWarning::MalformedEntry {
                key: key.to_string(),
            },
        );
        return Vec::new();
    };
    if items.len() > MAX_CONFIRMATION_ITEMS {
        push_warning(
            warnings,
            ImportWarning::OversizedEntry {
                key: key.to_string(),
            },
        );
        return Vec::new();
    }
    let mut out: Vec<String> = Vec::new();
    for item in items {
        let Some(item) = item.as_str() else {
            push_warning(warnings, ImportWarning::InvalidConfirmationItem);
            continue;
        };
        if !is_known_confirmation_key(item) {
            push_warning(
                warnings,
                ImportWarning::UnknownConfirmationKey {
                    key: item.to_string(),
                },
            );
            continue;
        }
        if !out.iter().any(|existing| existing == item) {
            out.push(item.to_string());
        }
    }
    out
}

/// Validate and sanitize raw Tauri export bytes. Non-allowlisted entries and
/// envelope fields are ignored; corrupt allowlisted values are dropped with
/// warnings and can never enable confirmation suppression.
pub fn verify_export_bytes(
    bytes: &[u8],
    expected_origin: &str,
    now_ms: u64,
) -> Result<VerifiedExport, BadExportReason> {
    if bytes.len() > MAX_EXPORT_BYTES {
        return Err(BadExportReason::TooLarge {
            max_bytes: MAX_EXPORT_BYTES,
            actual_bytes: bytes.len() as u64,
        });
    }

    let value: Value = serde_json::from_slice(bytes)
        .map_err(|error| BadExportReason::MalformedJson(error.to_string()))?;
    let Some(envelope) = value.as_object() else {
        return Err(BadExportReason::MalformedJson(
            "top-level JSON value must be an object".to_string(),
        ));
    };

    let format = envelope
        .get("format")
        .and_then(Value::as_str)
        .ok_or(BadExportReason::InvalidField("format"))?;
    if format != EXPORT_FORMAT {
        return Err(BadExportReason::WrongFormat);
    }

    let version = envelope
        .get("version")
        .and_then(Value::as_u64)
        .ok_or(BadExportReason::InvalidField("version"))?;
    if version != u64::from(SCHEMA_VERSION) {
        return Err(BadExportReason::UnsupportedVersion { found: version });
    }

    let origin = envelope
        .get("origin")
        .and_then(Value::as_str)
        .ok_or(BadExportReason::InvalidField("origin"))?;
    if origin.is_empty() || origin.len() > 512 {
        return Err(BadExportReason::InvalidField("origin"));
    }
    if origin != expected_origin {
        return Err(BadExportReason::ForeignOrigin {
            expected: expected_origin.to_string(),
            found: origin.to_string(),
        });
    }

    let exported_at_ms = envelope
        .get("exportedAtMs")
        .and_then(Value::as_u64)
        .ok_or(BadExportReason::InvalidField("exportedAtMs"))?;

    let entries = envelope
        .get("entries")
        .and_then(Value::as_object)
        .ok_or(BadExportReason::InvalidEntries)?;

    let mut preferences = NativeUiPreferences::default();
    let mut warnings = Vec::new();
    let mut ignored_entries = 0usize;

    // Iterate in source order (serde_json preserve_order) so frecency object
    // insertion order stays stable.
    for (key, value) in entries {
        if !is_allowlisted_key(key) {
            ignored_entries += 1;
            continue;
        }
        let Some(raw) = value.as_str() else {
            push_warning(
                &mut warnings,
                ImportWarning::NonStringEntry { key: key.clone() },
            );
            continue;
        };
        if raw.len() > MAX_ENTRY_VALUE_BYTES {
            push_warning(
                &mut warnings,
                ImportWarning::OversizedEntry { key: key.clone() },
            );
            continue;
        }

        match key.as_str() {
            KEY_GAME_MODE => preferences.game_mode = raw == "true",
            KEY_CLAUDE_USAGE_VISIBLE => {
                preferences.visibility.claude_usage = raw == "true";
            }
            KEY_CODEX_USAGE_VISIBLE => {
                preferences.visibility.codex_usage = raw == "true";
            }
            KEY_ANTIGRAVITY_USAGE_VISIBLE => {
                preferences.visibility.antigravity_usage = raw == "true";
            }
            KEY_WEB_SEARCH_VISIBLE => {
                preferences.visibility.web_search = raw != "false";
            }
            KEY_SYSTEM_STATS_VISIBLE => {
                preferences.visibility.system_stats = raw != "false";
            }
            KEY_FRECENCY => {
                preferences.frecency = parse_frecency(raw, &mut warnings, KEY_FRECENCY);
            }
            KEY_LAST_COMMAND => {
                if raw.is_empty() {
                    preferences.last_command = None;
                } else if raw.len() > MAX_LAST_COMMAND_BYTES {
                    push_warning(
                        &mut warnings,
                        ImportWarning::OversizedEntry { key: key.clone() },
                    );
                } else {
                    preferences.last_command = Some(raw.to_string());
                }
            }
            KEY_CONFIRM_SUPPRESSED => {
                preferences.suppressed_confirmations =
                    parse_confirmations(raw, &mut warnings, KEY_CONFIRM_SUPPRESSED);
            }
            _ => unreachable!("allowlist and match arms must stay in sync"),
        }
    }

    preferences.sanitize(now_ms as f64);

    Ok(VerifiedExport {
        origin: origin.to_string(),
        exported_at_ms,
        fingerprint: export_fingerprint(bytes),
        preferences,
        ignored_entries,
        warnings,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn export_json(entries: Value) -> Vec<u8> {
        serde_json::to_vec(&serde_json::json!({
            "format": EXPORT_FORMAT,
            "version": SCHEMA_VERSION,
            "origin": "http://tauri.localhost",
            "exportedAtMs": 1000,
            "entries": entries,
        }))
        .unwrap()
    }

    #[test]
    fn ignores_non_allowlisted_and_untrusted_entries() {
        let bytes = export_json(serde_json::json!({
            "commandeer:gamemode": "true",
            "commandeer:scripts": "[{\"path\":\"C:/secret\"}]",
            "commandeer:claude-usage": "{\"token\":\"secret\"}",
            "unrelated": {"nested": true},
            "commandeer:web-search-visible": 17
        }));
        let verified = verify_export_bytes(&bytes, "http://tauri.localhost", 2000).unwrap();
        assert!(verified.preferences.game_mode);
        // Non-string allowlisted value treated as absent -> default true.
        assert!(verified.preferences.visibility.web_search);
        assert_eq!(verified.ignored_entries, 3);
        assert_eq!(
            verified.warnings,
            vec![ImportWarning::NonStringEntry {
                key: "commandeer:web-search-visible".into()
            }]
        );
    }

    #[test]
    fn confirmation_suppression_only_accepts_known_string_keys() {
        let bytes = export_json(serde_json::json!({
            "commandeer:confirm-suppressed": "[\"delete-note\",\"delete-everything\",123,\"delete-note\"]"
        }));
        let verified = verify_export_bytes(&bytes, "http://tauri.localhost", 2000).unwrap();
        assert_eq!(
            verified.preferences.suppressed_confirmations,
            vec!["delete-note".to_string()]
        );
        assert!(
            !verified
                .preferences
                .is_confirmation_suppressed("delete-everything")
        );
    }
}

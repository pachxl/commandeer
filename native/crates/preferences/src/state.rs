//! Versioned native UI preference state format.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::{BridgeError, NativeStateError};
use crate::model::{ImportProvenance, NativeUiPreferences, NativeUiState};
use crate::{MAX_NATIVE_STATE_BYTES, NATIVE_STATE_FORMAT, SCHEMA_VERSION};

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct NativeStateDocument<'a> {
    format: &'static str,
    version: u32,
    updated_at_ms: u64,
    preferences: &'a NativeUiPreferences,
    #[serde(skip_serializing_if = "Option::is_none")]
    import: &'a Option<ImportProvenance>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct NativeStateDocumentOwned {
    updated_at_ms: u64,
    preferences: NativeUiPreferences,
    #[serde(default)]
    import: Option<ImportProvenance>,
}

fn validate_provenance(provenance: &ImportProvenance) -> Result<(), NativeStateError> {
    if provenance.export_fingerprint.is_empty() || provenance.export_fingerprint.len() > 128 {
        return Err(NativeStateError::Invalid(
            "import provenance has an invalid export fingerprint".to_string(),
        ));
    }
    if provenance.origin.is_empty() || provenance.origin.len() > 512 {
        return Err(NativeStateError::Invalid(
            "import provenance has an invalid origin".to_string(),
        ));
    }
    Ok(())
}

/// Parse and normalize native state bytes. Unknown fields are ignored for
/// forward-compatible additions, but a different format/version or malformed
/// preference shape is reported as an error rather than defaulted.
pub fn parse_native_state_bytes(
    bytes: &[u8],
    now_ms: u64,
) -> Result<NativeUiState, NativeStateError> {
    if bytes.len() > MAX_NATIVE_STATE_BYTES {
        return Err(NativeStateError::TooLarge {
            max_bytes: MAX_NATIVE_STATE_BYTES,
            actual_bytes: bytes.len() as u64,
        });
    }

    let value: Value = serde_json::from_slice(bytes)
        .map_err(|error| NativeStateError::MalformedJson(error.to_string()))?;
    let Some(envelope) = value.as_object() else {
        return Err(NativeStateError::MalformedJson(
            "top-level JSON value must be an object".to_string(),
        ));
    };
    match envelope.get("format").and_then(Value::as_str) {
        Some(format) if format == NATIVE_STATE_FORMAT => {}
        _ => return Err(NativeStateError::WrongFormat),
    }
    let version = envelope
        .get("version")
        .and_then(Value::as_u64)
        .ok_or(NativeStateError::WrongFormat)?;
    if version != u64::from(SCHEMA_VERSION) {
        return Err(NativeStateError::UnsupportedVersion { found: version });
    }

    let document: NativeStateDocumentOwned = serde_json::from_value(value)
        .map_err(|error| NativeStateError::Invalid(error.to_string()))?;
    if let Some(provenance) = &document.import {
        validate_provenance(provenance)?;
    }

    let mut preferences = document.preferences;
    preferences.sanitize(now_ms as f64);
    Ok(NativeUiState {
        updated_at_ms: document.updated_at_ms,
        preferences,
        import: document.import,
    })
}

/// Serialize native state to the versioned pretty-printed JSON file format.
/// The preferences are normalized (limits enforced) in the returned bytes;
/// callers that also want the normalized structure can use
/// [`NativeUiState::normalized`].
pub fn encode_native_state_bytes(
    state: &NativeUiState,
    now_ms: u64,
) -> Result<Vec<u8>, BridgeError> {
    let mut normalized = state.clone();
    normalized.preferences.sanitize(now_ms as f64);
    if let Some(provenance) = &normalized.import {
        validate_provenance(provenance).map_err(BridgeError::NativeState)?;
    }

    let document = NativeStateDocument {
        format: NATIVE_STATE_FORMAT,
        version: SCHEMA_VERSION,
        updated_at_ms: normalized.updated_at_ms,
        preferences: &normalized.preferences,
        import: &normalized.import,
    };
    let mut bytes = serde_json::to_vec_pretty(&document).map_err(|error| {
        BridgeError::InvalidConfiguration(format!("failed to serialize native state: {error}"))
    })?;
    bytes.push(b'\n');
    if bytes.len() > MAX_NATIVE_STATE_BYTES {
        return Err(BridgeError::StateTooLarge {
            max_bytes: MAX_NATIVE_STATE_BYTES,
            actual_bytes: bytes.len(),
        });
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::FrecencyBook;

    #[test]
    fn round_trip_retains_normalized_preferences() {
        let state = NativeUiState {
            updated_at_ms: 1234,
            preferences: NativeUiPreferences {
                game_mode: true,
                last_command: Some("builtin:calc".into()),
                frecency: FrecencyBook::from_entries([(
                    "builtin:calc".into(),
                    crate::FrecencyEntry {
                        visit_count: 2.0,
                        last_visited_at: 1000.0,
                    },
                )]),
                suppressed_confirmations: vec!["delete-note".into()],
                ..NativeUiPreferences::default()
            },
            import: None,
        };
        let bytes = encode_native_state_bytes(&state, 2000).unwrap();
        let parsed = parse_native_state_bytes(&bytes, 2000).unwrap();
        assert_eq!(parsed, state);
    }

    #[test]
    fn rejects_unsupported_version_and_corrupt_state() {
        let bytes = br#"{"format":"commandeer.native-preference-state","version":2,"updatedAtMs":1,"preferences":{}}"#;
        assert_eq!(
            parse_native_state_bytes(bytes, 0),
            Err(NativeStateError::UnsupportedVersion { found: 2 })
        );
        assert!(matches!(
            parse_native_state_bytes(b"{not json", 0),
            Err(NativeStateError::MalformedJson(_))
        ));
    }
}

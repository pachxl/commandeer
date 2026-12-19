//! Minisign verification using the exact Tauri encoding.
//!
//! Tauri's updater treats:
//! - `plugins.updater.pubkey` as standard base64 of the two-line minisign
//!   public key file;
//! - each manifest `signature` as standard base64 of the `.sig` file contents.
//!
//! Verification delegates entirely to the established `minisign-verify` crate
//! and matches `tauri-plugin-updater` (`PublicKey::decode`, `Signature::decode`,
//! `PublicKey::verify(..., allow_legacy = true)`). Pre-hashed signatures are
//! standard; legacy minisign signatures remain accepted for Tauri compatibility,
//! while key-id, payload, trusted-comment and global-signature checks are all
//! mandatory.

use std::fmt;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use minisign_verify::{PublicKey, Signature};

/// Exact `plugins.updater.pubkey` value from `src-tauri/tauri.conf.json`.
///
/// This is the public half of the existing update signing key. Do not rotate or
/// replace it without an explicit migration plan.
pub const PUBLIC_KEY: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWduIHB1YmxpYyBrZXk6IEVCMjZEQTREQUYxMTBFNTYKUldSV0RoR3ZUZG9tNjBCUWJmeExLclNNOWZleWN5ZmlqYlJaM1NWNytDYmY2SkdSUE41N1E0b0wK";

#[derive(Clone, Debug)]
pub struct SignatureVerifier {
    public_key: PublicKey,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VerifyError {
    InvalidKey(String),
    InvalidSignatureEncoding(String),
    SignatureRejected(String),
}

impl fmt::Display for VerifyError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidKey(message) => write!(formatter, "invalid update public key: {message}"),
            Self::InvalidSignatureEncoding(message) => {
                write!(formatter, "invalid update signature encoding: {message}")
            }
            Self::SignatureRejected(message) => {
                write!(formatter, "update signature verification failed: {message}")
            }
        }
    }
}

impl std::error::Error for VerifyError {}

impl SignatureVerifier {
    /// Decode a Tauri-encoded public key (standard base64 of the minisign
    /// public key file text).
    pub fn from_tauri_base64(pubkey_b64: &str) -> Result<Self, VerifyError> {
        let text = decode_base64_text(pubkey_b64)
            .map_err(|message| VerifyError::InvalidKey(format!("base64: {message}")))?;
        let public_key =
            PublicKey::decode(&text).map_err(|error| VerifyError::InvalidKey(error.to_string()))?;
        Ok(Self { public_key })
    }

    /// Verify raw artifact bytes against a Tauri manifest signature (standard
    /// base64 of the `.sig` file text).
    pub fn verify(&self, bytes: &[u8], signature_b64: &str) -> Result<(), VerifyError> {
        let text = decode_base64_text(signature_b64).map_err(|message| {
            VerifyError::InvalidSignatureEncoding(format!("base64: {message}"))
        })?;
        let signature = Signature::decode(&text)
            .map_err(|error| VerifyError::InvalidSignatureEncoding(error.to_string()))?;
        self.public_key
            .verify(bytes, &signature, true)
            .map_err(|error| VerifyError::SignatureRejected(error.to_string()))
    }
}

/// Convenience wrapper for a single verification.
pub fn verify_signature(
    bytes: &[u8],
    signature_b64: &str,
    pubkey_b64: &str,
) -> Result<(), VerifyError> {
    SignatureVerifier::from_tauri_base64(pubkey_b64)?.verify(bytes, signature_b64)
}

fn decode_base64_text(encoded: &str) -> Result<String, String> {
    let bytes = STANDARD
        .decode(encoded)
        .map_err(|error| error.to_string())?;
    String::from_utf8(bytes).map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{
        fixture_prehashed_signature, fixture_pubkey, fixture_signature, fixture_verifier,
    };

    #[test]
    fn verifies_legacy_and_prehashed_tauri_encoded_signatures() {
        let pubkey = fixture_pubkey();
        let verifier = fixture_verifier();

        verifier
            .verify(b"test", &fixture_signature())
            .expect("legacy minisign fixture should verify");
        verifier
            .verify(b"test", &fixture_prehashed_signature())
            .expect("prehashed minisign fixture should verify");
        verify_signature(b"test", &fixture_signature(), &pubkey)
            .expect("convenience verifier should verify");
    }

    #[test]
    fn rejects_tampered_payload() {
        let verifier = fixture_verifier();
        let error = verifier.verify(b"Test", &fixture_signature()).unwrap_err();
        assert!(matches!(error, VerifyError::SignatureRejected(_)));
    }

    #[test]
    fn rejects_tampered_trusted_comment_and_wrong_key() {
        let verifier = fixture_verifier();

        let mut tampered = fixture_signature();
        let text = String::from_utf8(STANDARD.decode(&tampered).unwrap()).unwrap();
        let tampered_text = text.replace("timestamp:1555779966", "timestamp:1555779967");
        tampered = STANDARD.encode(tampered_text);
        assert!(matches!(
            verifier.verify(b"test", &tampered).unwrap_err(),
            VerifyError::SignatureRejected(_)
        ));

        // Synthetic key-id mutation (no cryptanalysis or production key use).
        let mut key_bytes = STANDARD
            .decode("RWQf6LRCGA9i53mlYecO4IzT51TGPpvWucNSCh1CBM0QTaLn73Y7GFO3")
            .unwrap();
        key_bytes[2] ^= 0x01;
        let wrong_key_line = STANDARD.encode(key_bytes);
        let wrong_key_text =
            format!("untrusted comment: minisign public key E7620F1842B4E81F\n{wrong_key_line}\n");
        let wrong_key_b64 = STANDARD.encode(wrong_key_text);
        let wrong_verifier = SignatureVerifier::from_tauri_base64(&wrong_key_b64).unwrap();
        assert!(matches!(
            wrong_verifier
                .verify(b"test", &fixture_signature())
                .unwrap_err(),
            VerifyError::SignatureRejected(_)
        ));
    }

    #[test]
    fn rejects_malformed_encodings() {
        assert!(matches!(
            SignatureVerifier::from_tauri_base64("not base64!").unwrap_err(),
            VerifyError::InvalidKey(_)
        ));
        assert!(matches!(
            SignatureVerifier::from_tauri_base64(&STANDARD.encode([0xff, 0xfe])).unwrap_err(),
            VerifyError::InvalidKey(_)
        ));

        let verifier = fixture_verifier();
        for bad in [
            "not base64!".to_string(),
            STANDARD.encode([0xff, 0xfe]),
            STANDARD.encode("untrusted comment: only one line\n"),
            String::new(),
        ] {
            assert!(matches!(
                verifier.verify(b"test", &bad).unwrap_err(),
                VerifyError::InvalidSignatureEncoding(_)
            ));
        }
    }

    #[test]
    fn decodes_published_public_key_and_rejects_other_key_signatures() {
        let published = SignatureVerifier::from_tauri_base64(PUBLIC_KEY).unwrap();
        assert!(matches!(
            published.verify(b"test", &fixture_signature()).unwrap_err(),
            VerifyError::SignatureRejected(_)
        ));
    }
}

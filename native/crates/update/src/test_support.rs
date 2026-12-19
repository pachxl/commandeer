use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde_json::{Map, Value, json};

use crate::verify::SignatureVerifier;

pub const PAYLOAD: &[u8] = b"test";
pub const TEST_MANIFEST_ENDPOINT: &str = "https://example.test/latest.json";
pub const TEST_INSTALLER_URL: &str = "https://example.test/commandeer-1.2.3-windows-x64-setup.exe";

pub const TEST_PUBLIC_KEY_TEXT: &str = "untrusted comment: minisign public key E7620F1842B4E81F\nRWQf6LRCGA9i53mlYecO4IzT51TGPpvWucNSCh1CBM0QTaLn73Y7GFO3\n";

// Public minisign-verify test vector for the payload `test`. The untrusted
// comment line is not signed; it is written in Tauri's release `.sig` form.
pub const TEST_LEGACY_SIGNATURE_TEXT: &str = "untrusted comment: signature from tauri secret key\nRWQf6LRCGA9i59SLOFxz6NxvASXDJeRtuZykwQepbDEGt87ig1BNpWaVWuNrm73YiIiJbq71Wi+dP9eKL8OC351vwIasSSbXxwA=\ntrusted comment: timestamp:1555779966\tfile:test\nQtKMXWyYcwdpZAlPF7tE2ENJkRd1ujvKjlj1m9RtHTBnZPa5WKU5uWRs5GoP5M/VqE81QFuMKI5k/SfNQUaOAA==\n";

// Public minisign-verify pre-hashed test vector for the same payload/key.
pub const TEST_PREHASHED_SIGNATURE_TEXT: &str = "untrusted comment: signature from tauri secret key\nRUQf6LRCGA9i559r3g7V1qNyJDApGip8MfqcadIgT9CuhV3EMhHoN1mGTkUidF/z7SrlQgXdy8ofjb7bNJJylDOocrCo8KLzZwo=\ntrusted comment: timestamp:1556193335\tfile:test\ny/rUw2y8/hOUYjZU71eHp/Wo1KZ40fGy2VJEDl34XMJM+TX48Ss/17u3IvIfbVR1FkZZSNCisQbuQY+bHwhEBg==\n";

const RELEASE_PLATFORM_KEYS: [&str; 9] = [
    "darwin-aarch64",
    "darwin-aarch64-app",
    "darwin-x86_64",
    "darwin-x86_64-app",
    "linux-x86_64",
    "linux-x86_64-appimage",
    "linux-x86_64-deb",
    "windows-x86_64",
    "windows-x86_64-nsis",
];

pub fn fixture_pubkey() -> String {
    STANDARD.encode(TEST_PUBLIC_KEY_TEXT)
}

pub fn fixture_signature() -> String {
    STANDARD.encode(TEST_LEGACY_SIGNATURE_TEXT)
}

pub fn fixture_prehashed_signature() -> String {
    STANDARD.encode(TEST_PREHASHED_SIGNATURE_TEXT)
}

pub fn fixture_verifier() -> SignatureVerifier {
    SignatureVerifier::from_tauri_base64(&fixture_pubkey()).unwrap()
}

pub fn fixture_manifest_bytes(version: &str, platforms: Value) -> Vec<u8> {
    serde_json::to_vec(&json!({
        "version": version,
        "notes": "Synthetic test release",
        "pub_date": "2026-12-19T00:00:00Z",
        "platforms": platforms,
    }))
    .unwrap()
}

pub fn nine_key_manifest_bytes(
    version: &str,
    nsis_url: &str,
    generic_url: &str,
    signature: &str,
) -> Vec<u8> {
    let mut platforms = Map::new();
    for key in RELEASE_PLATFORM_KEYS {
        let url = match key {
            "windows-x86_64-nsis" => nsis_url,
            "windows-x86_64" => generic_url,
            _ => "https://example.test/unused",
        };
        platforms.insert(
            key.to_string(),
            json!({ "url": url, "signature": signature }),
        );
    }
    fixture_manifest_bytes(version, Value::Object(platforms))
}

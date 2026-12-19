//! Clipboard encryption at rest using Windows DPAPI.
//!
//! Direct port of the Windows branch of
//! `src-tauri/src/commands/clipboard/crypto.rs`. No key management or flags are
//! changed: `CryptProtectData` / `CryptUnprotectData` remain user-scoped with
//! `CRYPTPROTECT_UI_FORBIDDEN`.

use windows::Win32::Foundation::{HLOCAL, LocalFree};
use windows::Win32::Security::Cryptography::{
    CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
};
use windows::core::PCWSTR;

pub fn encrypt(plaintext: &[u8]) -> Result<Vec<u8>, String> {
    let blob_in = CRYPT_INTEGER_BLOB {
        cbData: plaintext.len() as u32,
        pbData: plaintext.as_ptr() as *mut u8,
    };
    let mut blob_out = CRYPT_INTEGER_BLOB::default();

    unsafe {
        CryptProtectData(
            &blob_in,
            PCWSTR::null(),
            None,
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut blob_out,
        )
        .map_err(|error| format!("CryptProtectData failed: {error}"))?;

        let len = blob_out.cbData as usize;
        let out = std::slice::from_raw_parts(blob_out.pbData, len).to_vec();
        let _ = LocalFree(Some(HLOCAL(blob_out.pbData as *mut _)));
        Ok(out)
    }
}

pub fn decrypt(ciphertext: &[u8]) -> Result<Vec<u8>, String> {
    let blob_in = CRYPT_INTEGER_BLOB {
        cbData: ciphertext.len() as u32,
        pbData: ciphertext.as_ptr() as *mut u8,
    };
    let mut blob_out = CRYPT_INTEGER_BLOB::default();

    unsafe {
        CryptUnprotectData(
            &blob_in,
            None,
            None,
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut blob_out,
        )
        .map_err(|error| format!("CryptUnprotectData failed: {error}"))?;

        let len = blob_out.cbData as usize;
        let out = std::slice::from_raw_parts(blob_out.pbData, len).to_vec();
        let _ = LocalFree(Some(HLOCAL(blob_out.pbData as *mut _)));
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn synthetic_plaintext_round_trips_through_dpapi() {
        let plaintext = "synthetic clipboard row \u{1F980} with unicode".as_bytes();
        let encrypted = super::encrypt(plaintext).expect("encrypt");
        assert_ne!(encrypted.as_slice(), plaintext);
        assert!(
            !encrypted
                .windows(plaintext.len())
                .any(|window| window == plaintext)
        );
        let decrypted = super::decrypt(&encrypted).expect("decrypt");
        assert_eq!(decrypted, plaintext);
    }
}

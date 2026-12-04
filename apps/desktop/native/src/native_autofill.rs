//! Protects the CEF Autofill vault with Windows DPAPI for the current user.

use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::Value;
use windows::{
    Win32::{
        Foundation::{HLOCAL, LocalFree},
        Security::Cryptography::{
            CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
        },
    },
    core::PCWSTR,
};

const CAPACITY: usize = 4 * 1024 * 1024;
const UNAVAILABLE: &str = "Windows Autofill protection failed";

pub(crate) fn crypt(operation: &Value, data: &Value) -> Result<String, &'static str> {
    let protect = match operation.as_str() {
        Some("protect") => true,
        Some("unprotect") => false,
        _ => return Err(UNAVAILABLE),
    };
    let value = data
        .as_str()
        .filter(|value| !value.is_empty() && value.len() <= CAPACITY)
        .ok_or(UNAVAILABLE)?;
    let mut bytes = STANDARD.decode(value).map_err(|_| UNAVAILABLE)?;
    let input = CRYPT_INTEGER_BLOB {
        cbData: bytes.len() as u32,
        pbData: bytes.as_mut_ptr(),
    };
    let mut namespace = *b"Hydra Desktop CEF Autofill v1";
    let entropy = CRYPT_INTEGER_BLOB {
        cbData: namespace.len() as u32,
        pbData: namespace.as_mut_ptr(),
    };
    let mut output = CRYPT_INTEGER_BLOB::default();

    // DPAPI allocates the returned data with LocalAlloc. The input blobs stay live across the call.
    let result = unsafe {
        if protect {
            CryptProtectData(
                &input,
                PCWSTR::null(),
                Some(&entropy),
                None,
                None,
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        } else {
            CryptUnprotectData(
                &input,
                None,
                Some(&entropy),
                None,
                None,
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        }
    };
    if protect {
        wipe(&mut bytes);
    }
    result.map_err(|_| UNAVAILABLE)?;
    if output.pbData.is_null() {
        return Err(UNAVAILABLE);
    }

    let result = unsafe {
        let bytes = std::slice::from_raw_parts_mut(output.pbData, output.cbData as usize);
        let encoded = STANDARD.encode(&*bytes);
        if !protect {
            wipe(bytes);
        }
        let _ = LocalFree(Some(HLOCAL(output.pbData.cast())));
        encoded
    };
    Ok(result)
}

fn wipe(bytes: &mut [u8]) {
    for byte in bytes {
        // Volatile writes keep this cleanup after the last use of the buffer.
        unsafe { std::ptr::write_volatile(byte, 0) };
    }
}

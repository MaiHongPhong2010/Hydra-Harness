//! Bounded reads of the app-owned Electron metadata; profiles and saved files stay untouched.
use serde_json::Value;
use std::{fs::OpenOptions, io::{self, Read}, os::windows::fs::{MetadataExt, OpenOptionsExt}, path::Path};
use windows_sys::Win32::Storage::FileSystem::{FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT};

fn document(directory: &Path) -> io::Result<Option<Value>> {
    const MAX_BYTES: u64 = 16 * 1024 * 1024;
    let file = match OpenOptions::new().read(true).custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(directory.join("browser-management.json")) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.len() > MAX_BYTES || metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(io::Error::other("Invalid Electron Browser metadata file"));
    }
    let mut bytes = Vec::new();
    file.take(MAX_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_BYTES { return Err(io::Error::other("Electron Browser metadata is too large")); }
    let document: Value = serde_json::from_slice(&bytes)?;
    if !document.is_object() { return Err(io::Error::other("Invalid Electron Browser metadata")); }
    Ok(Some(document))
}

pub(super) fn rows(directory: &Path, section: &str, limit: usize) -> io::Result<Option<Vec<Value>>> {
    let Some(document) = document(directory)? else { return Ok(None); };
    let rows = match document.get(section) {
        None => Vec::new(),
        Some(Value::Array(rows)) => rows.iter().take(limit).cloned().collect(),
        Some(_) => return Err(io::Error::other("Invalid Electron Browser metadata section")),
    };
    Ok(Some(rows))
}

/// Electron stores exact-origin Site settings as an object, independently of its array ledgers.
pub(super) fn entries(directory: &Path, section: &str, limit: usize) -> io::Result<Option<Vec<(String, Value)>>> {
    let Some(document) = document(directory)? else { return Ok(None); };
    let entries = match document.get(section) {
        None => Vec::new(),
        Some(Value::Object(entries)) => entries.iter().take(limit).map(|(key, value)| (key.clone(), value.clone())).collect(),
        Some(_) => return Err(io::Error::other("Invalid Electron Browser metadata section")),
    };
    Ok(Some(entries))
}

/// Electron writes UTC Date.toISOString timestamps with millisecond precision.
pub(super) fn valid_date(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.len() != 24 || bytes[4] != b'-' || bytes[7] != b'-' || bytes[10] != b'T'
        || bytes[13] != b':' || bytes[16] != b':' || bytes[19] != b'.' || bytes[23] != b'Z' {
        return false;
    }
    let number = |start: usize, length: usize| bytes[start..start + length].iter()
        .try_fold(0_u32, |total, digit| digit.is_ascii_digit().then(|| total * 10 + u32::from(digit - b'0')));
    let Some(year) = number(0, 4) else { return false; };
    let Some(month) = number(5, 2) else { return false; };
    let days = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if year % 4 == 0 && (year % 100 != 0 || year % 400 == 0) => 29,
        2 => 28,
        _ => return false,
    };
    number(8, 2).is_some_and(|day| (1..=days).contains(&day))
        && number(11, 2).is_some_and(|hour| hour < 24)
        && number(14, 2).is_some_and(|minute| minute < 60)
        && number(17, 2).is_some_and(|second| second < 60)
        && number(20, 3).is_some()
}

pub(super) fn valid_id(value: &str, max: usize) -> bool {
    !value.is_empty() && value.len() <= max && !value.chars().any(char::is_control)
}

pub(super) fn local_download_path(value: &str) -> bool {
    use std::path::{Component, Prefix};
    if value.is_empty() || value.len() > 32_768 || value.chars().any(char::is_control) { return false; }
    let mut parts = Path::new(value).components();
    if !matches!(parts.next(), Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)))
        || !matches!(parts.next(), Some(Component::RootDir)) { return false; }
    let mut count = 0;
    for part in parts {
        let Component::Normal(part) = part else { return false; };
        let Some(value) = part.to_str() else { return false; };
        let stem = value.split('.').next().unwrap_or_default().to_ascii_uppercase();
        if value.chars().any(|character| "<>:\"|?*".contains(character))
            || value.trim_end_matches([' ', '.']) != value
            || matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "COM1" | "COM2" | "COM3" | "COM4" | "COM5" | "COM6" | "COM7" | "COM8" | "COM9"
                | "LPT1" | "LPT2" | "LPT3" | "LPT4" | "LPT5" | "LPT6" | "LPT7" | "LPT8" | "LPT9") { return false; }
        count += 1;
    }
    count > 0
}

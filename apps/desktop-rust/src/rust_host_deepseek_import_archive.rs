//! Read bounded DeepSeek v3 export entries without extracting archive paths.

use serde::Deserialize;
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet},
    io::{Read, Seek},
};
use zip::{read::ZipReadOptions, CompressionMethod, ZipArchive};

const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;

/// A public import category with a diagnostic independent of archive contents.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Error {
    pub reason: &'static str,
    pub message: &'static str,
}

fn error(reason: &'static str, message: &'static str) -> Error {
    Error { reason, message }
}

fn unreadable() -> Error {
    error(
        "unreadable-archive",
        "The file is not a readable DeepSeek export archive.",
    )
}

fn too_large() -> Error {
    error(
        "too-large",
        "An archive entry exceeds the configured byte limit.",
    )
}

/// Export-index ordering metadata, with timestamps normalized once to epoch milliseconds.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct IndexItem {
    pub id: String,
    pub inserted_at: u64,
    pub updated_at: u64,
}

/// One open ZIP with validated metadata and ranked conversations.
pub(super) struct Archive<R: Read + Seek> {
    zip: ZipArchive<R>,
    names: HashMap<String, usize>,
    index: Vec<IndexItem>,
    max_entry_bytes: u64,
}

impl<R: Read + Seek> Archive<R> {
    /// Validate the entire directory and required v3 metadata before any import writes.
    pub fn open(reader: R, max_entry_bytes: u64) -> Result<Self, Error> {
        if max_entry_bytes == 0 {
            return Err(too_large());
        }
        let zip = ZipArchive::new(reader).map_err(|_| unreadable())?;
        if zip.has_duplicate_names() {
            return Err(unreadable());
        }
        let mut names = HashMap::with_capacity(zip.len());
        for position in 0..zip.len() {
            let entry = zip.by_index_data(position).map_err(|_| unreadable())?;
            let name = entry.name().map_err(|_| unreadable())?.into_owned();
            if names.insert(name, position).is_some()
                || (entry.compression() == CompressionMethod::Stored
                    && entry.size() != entry.compressed_size())
            {
                return Err(unreadable());
            }
        }
        let mut archive = Self {
            zip,
            names,
            index: Vec::new(),
            max_entry_bytes,
        };
        let manifest = archive
            .read_entry("manifest.json", max_entry_bytes)?
            .ok_or_else(|| error("missing-manifest", "The export has no manifest.json."))?;
        let manifest: Value = serde_json::from_slice(&manifest).map_err(|_| unreadable())?;
        match manifest
            .get("export_format_version")
            .and_then(Value::as_f64)
        {
            Some(3.0) => {}
            Some(_) => {
                return Err(error(
                    "unsupported-version",
                    "The export format version is unsupported.",
                ))
            }
            None => return Err(unreadable()),
        }
        let index = archive
            .read_entry("chat_session_index.json", max_entry_bytes)
            .map_err(|error| {
                if error.reason == "too-large" {
                    error
                } else {
                    invalid_index()
                }
            })?
            .ok_or_else(invalid_index)?;
        archive.index = parse_index(&index)?;
        Ok(archive)
    }

    /// Conversations ordered by latest update, insertion time, then ascending identifier.
    pub fn index(&self) -> &[IndexItem] {
        &self.index
    }

    /// Reorder a selected batch for one archive pass; missing entries follow existing entries.
    pub fn archive_order(&self, selected: &[IndexItem]) -> Vec<IndexItem> {
        let mut ordered = selected.to_vec();
        ordered.sort_by_key(|item| {
            self.names
                .get(&format!("chat_sessions/{}.json", item.id))
                .copied()
                .unwrap_or(usize::MAX)
        });
        ordered
    }

    /// Read the indexed conversation JSON; schema and message-tree validation belong to conversion.
    pub fn read_conversation(&mut self, id: &str) -> Result<Value, Error> {
        if !valid_component(id) {
            return Err(invalid_conversation());
        }
        let bytes = self
            .read_entry(&format!("chat_sessions/{id}.json"), self.max_entry_bytes)?
            .ok_or_else(invalid_conversation)?;
        serde_json::from_slice(&bytes).map_err(|_| invalid_conversation())
    }

    /// Read an image owned by this conversation, accepting its exact export path or leaf name.
    pub fn read_image(
        &mut self,
        root_id: &str,
        name: &str,
        max_bytes: u64,
    ) -> Result<Option<Vec<u8>>, Error> {
        if !valid_component(root_id) {
            return Err(invalid_conversation());
        }
        let prefix = format!("chat_sessions/{root_id}_files/");
        let leaf = name.strip_prefix(&prefix).unwrap_or(name);
        if !valid_component(leaf) {
            return Err(error(
                "unreadable-image",
                "The image is outside its exported conversation.",
            ));
        }
        self.read_entry(
            &format!("{prefix}{leaf}"),
            max_bytes.min(self.max_entry_bytes),
        )
    }

    fn read_entry(&mut self, name: &str, limit: u64) -> Result<Option<Vec<u8>>, Error> {
        let Some(position) = self.names.get(name).copied() else {
            return Ok(None);
        };
        let metadata = self.zip.by_index_data(position).map_err(|_| unreadable())?;
        let expected = metadata.size();
        if expected > limit || usize::try_from(expected).is_err() {
            return Err(too_large());
        }
        if metadata.encrypted()
            || metadata.is_dir()
            || metadata.is_symlink()
            || !matches!(
                metadata.compression(),
                CompressionMethod::Stored | CompressionMethod::Deflated
            )
        {
            return Err(unreadable());
        }
        let options = ZipReadOptions::new().enforce_header_consistency(true);
        let mut entry = self
            .zip
            .by_index_with_options(position, options)
            .map_err(|_| unreadable())?;
        let mut bytes = Vec::new();
        bytes
            .try_reserve_exact(expected as usize)
            .map_err(|_| too_large())?;
        entry
            .by_ref()
            .take(expected)
            .read_to_end(&mut bytes)
            .map_err(|_| unreadable())?;
        let mut overflow = [0];
        if bytes.len() as u64 != expected
            || entry.read(&mut overflow).map_err(|_| unreadable())? != 0
        {
            return Err(unreadable());
        }
        Ok(Some(bytes))
    }
}

#[derive(Deserialize)]
struct IndexRow {
    id: String,
    inserted_at: String,
    updated_at: String,
}

fn parse_index(bytes: &[u8]) -> Result<Vec<IndexItem>, Error> {
    let parsed: Vec<IndexRow> = serde_json::from_slice(bytes).map_err(|_| invalid_index())?;
    let mut seen = HashSet::new();
    let mut rows = Vec::with_capacity(parsed.len());
    for item in parsed {
        if !valid_component(&item.id) {
            return Err(invalid_index());
        }
        let inserted_at = parse_time(&item.inserted_at).ok_or_else(invalid_index)?;
        let updated_at = parse_time(&item.updated_at).ok_or_else(invalid_index)?;
        if seen.insert(item.id.clone()) {
            rows.push(IndexItem {
                id: item.id,
                inserted_at,
                updated_at,
            });
        }
    }
    if rows.is_empty() {
        return Err(error(
            "no-conversations",
            "The export contains no conversation.",
        ));
    }
    rows.sort_by(|left, right| {
        right
            .updated_at
            .cmp(&left.updated_at)
            .then_with(|| right.inserted_at.cmp(&left.inserted_at))
            .then_with(|| left.id.cmp(&right.id))
    });
    Ok(rows)
}

fn invalid_index() -> Error {
    error(
        "missing-index",
        "The export has no readable chat_session_index.json.",
    )
}

fn invalid_conversation() -> Error {
    error(
        "unreadable-conversation",
        "The export has no readable file for this conversation.",
    )
}

fn valid_component(value: &str) -> bool {
    !value.is_empty()
        && value != "."
        && value != ".."
        && !value
            .chars()
            .any(|value| value == '/' || value == '\\' || value.is_control())
}

/// Parse exporter UTC timestamps with zero, three, six, or nine fractional digits.
pub(super) fn parse_time(value: &str) -> Option<u64> {
    let bytes = value.as_bytes();
    if !matches!(bytes.len(), 20 | 24 | 27 | 30)
        || bytes.get(4) != Some(&b'-')
        || bytes.get(7) != Some(&b'-')
        || bytes.get(10) != Some(&b'T')
        || bytes.get(13) != Some(&b':')
        || bytes.get(16) != Some(&b':')
        || bytes.last() != Some(&b'Z')
    {
        return None;
    }
    if bytes.iter().enumerate().any(|(index, byte)| {
        !matches!(index, 4 | 7 | 10 | 13 | 16)
            && index != bytes.len() - 1
            && !(index == 19 && bytes.len() > 20)
            && !byte.is_ascii_digit()
    }) || (bytes.len() > 20 && bytes[19] != b'.')
        || &bytes[17..19] == b"60"
    {
        return None;
    }
    let milliseconds = chrono::DateTime::parse_from_rfc3339(value)
        .ok()?
        .timestamp_millis();
    let milliseconds = u64::try_from(milliseconds).ok()?;
    (milliseconds <= MAX_SAFE_INTEGER).then_some(milliseconds)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Cursor, Write};
    use zip::{write::SimpleFileOptions, ZipWriter};

    const DATE: &str = "2026-12-11T01:02:03.000Z";

    fn index(ids: &[&str]) -> Vec<u8> {
        serde_json::to_vec(
            &ids.iter()
                .map(|id| serde_json::json!({"id":id,"inserted_at":DATE,"updated_at":DATE}))
                .collect::<Vec<_>>(),
        )
        .unwrap()
    }

    fn zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        for (name, bytes) in entries {
            zip.start_file(*name, options).unwrap();
            zip.write_all(bytes).unwrap();
        }
        zip.finish().unwrap().into_inner()
    }

    fn fixture(extra: &[(&str, &[u8])]) -> Vec<u8> {
        let index = index(&["first", "second"]);
        let mut entries = vec![
            ("manifest.json", b"{\"export_format_version\":3}".as_slice()),
            ("chat_session_index.json", index.as_slice()),
        ];
        entries.extend_from_slice(extra);
        zip(&entries)
    }

    fn headers(bytes: &[u8], name: &str) -> (usize, usize) {
        let local = bytes
            .windows(4)
            .enumerate()
            .find_map(|(position, signature)| {
                (signature == b"PK\x03\x04"
                    && bytes.get(position + 30..position + 30 + name.len())
                        == Some(name.as_bytes()))
                .then_some(position)
            })
            .unwrap();
        let central = bytes
            .windows(4)
            .enumerate()
            .find_map(|(position, signature)| {
                (signature == b"PK\x01\x02"
                    && bytes.get(position + 46..position + 46 + name.len())
                        == Some(name.as_bytes()))
                .then_some(position)
            })
            .unwrap();
        (local, central)
    }

    #[test]
    fn utc_times_preserve_millisecond_precision_and_reject_non_export_formats() {
        assert_eq!(parse_time("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(parse_time("1970-01-01T00:00:00.123456789Z"), Some(123));
        for invalid in [
            "1969-12-31T23:59:59Z",
            "2026-02-30T00:00:00Z",
            "2026-12-11T01:02:60Z",
            "2026-12-11T01:02:03.1Z",
            "2026-12-11T01:02:03+00:00",
            "2026-12-11t01:02:03Z",
            "2026-12-11T01:02:03.1234Z",
        ] {
            assert_eq!(parse_time(invalid), None, "{invalid}");
        }
    }

    #[test]
    fn conversations_are_ranked_and_selected_batch_reads_in_archive_order() {
        let rows = serde_json::json!([
            {"id":"second","inserted_at":DATE,"updated_at":DATE},
            {"id":"first","inserted_at":DATE,"updated_at":DATE},
            {"id":"newest","inserted_at":DATE,"updated_at":"2026-12-12T01:02:03Z"},
            {"id":"first","inserted_at":DATE,"updated_at":"2026-12-31T01:02:03Z"}
        ]);
        let bytes = zip(&[
            ("manifest.json", b"{\"export_format_version\":3}"),
            (
                "chat_session_index.json",
                &serde_json::to_vec(&rows).unwrap(),
            ),
            ("chat_sessions/second.json", b"{\"id\":\"second\"}"),
            ("chat_sessions/first.json", b"{\"id\":\"first\"}"),
        ]);
        let mut archive = Archive::open(Cursor::new(bytes), 4096).unwrap();
        assert_eq!(
            archive
                .index()
                .iter()
                .map(|row| row.id.as_str())
                .collect::<Vec<_>>(),
            ["newest", "first", "second"]
        );
        assert_eq!(
            archive
                .archive_order(archive.index())
                .iter()
                .map(|row| row.id.as_str())
                .collect::<Vec<_>>(),
            ["second", "first", "newest"]
        );
        assert_eq!(archive.read_conversation("first").unwrap()["id"], "first");
        assert_eq!(
            archive.read_conversation("newest").unwrap_err().reason,
            "unreadable-conversation"
        );
    }

    #[test]
    fn missing_and_invalid_metadata_fail_before_conversation_reads() {
        let empty = zip(&[]);
        assert_eq!(
            Archive::open(Cursor::new(empty), 1024)
                .err()
                .unwrap()
                .reason,
            "missing-manifest"
        );
        for (manifest, reason) in [
            (b"{}".as_slice(), "unreadable-archive"),
            (b"{\"export_format_version\":4}", "unsupported-version"),
            (b"{\"export_format_version\":3}", "missing-index"),
        ] {
            assert_eq!(
                Archive::open(Cursor::new(zip(&[("manifest.json", manifest)])), 1024)
                    .err()
                    .unwrap()
                    .reason,
                reason
            );
        }
        let empty = zip(&[
            ("manifest.json", b"{\"export_format_version\":3}"),
            ("chat_session_index.json", b"[]"),
        ]);
        assert_eq!(
            Archive::open(Cursor::new(empty), 1024)
                .err()
                .unwrap()
                .reason,
            "no-conversations"
        );
        let invalid = zip(&[
            ("manifest.json", b"{\"export_format_version\":3}"),
            ("chat_session_index.json", &index(&["../escape"])),
        ]);
        assert_eq!(
            Archive::open(Cursor::new(invalid), 1024)
                .err()
                .unwrap()
                .reason,
            "missing-index"
        );
    }

    #[test]
    fn duplicate_central_names_are_rejected_instead_of_replacing_metadata() {
        let mut bytes = zip(&[
            ("manifest.json", b"{\"export_format_version\":3}"),
            ("manifest.jsox", b"{\"export_format_version\":4}"),
        ]);
        let needle = b"manifest.jsox";
        for position in 0..=bytes.len() - needle.len() {
            if &bytes[position..position + needle.len()] == needle {
                bytes[position + needle.len() - 1] = b'n';
            }
        }
        assert_eq!(
            Archive::open(Cursor::new(bytes), 4096)
                .err()
                .unwrap()
                .reason,
            "unreadable-archive"
        );
    }

    #[test]
    fn oversized_entries_are_refused_and_images_cannot_cross_conversations() {
        let bytes = fixture(&[
            ("chat_sessions/first.json", &[b' '; 2048]),
            ("chat_sessions/first_files/picture.png", b"image"),
            ("user.json", b"invalid ignored account record"),
        ]);
        let mut archive = Archive::open(Cursor::new(bytes), 1024).unwrap();
        assert_eq!(
            archive.read_conversation("first").unwrap_err().reason,
            "too-large"
        );
        assert_eq!(
            archive.read_image("first", "picture.png", 16).unwrap(),
            Some(b"image".to_vec())
        );
        assert_eq!(
            archive
                .read_image("first", "chat_sessions/first_files/picture.png", 16)
                .unwrap(),
            Some(b"image".to_vec())
        );
        assert_eq!(
            archive
                .read_image("first", "picture.png", 4)
                .unwrap_err()
                .reason,
            "too-large"
        );
        assert_eq!(
            archive
                .read_image("second", "chat_sessions/first_files/picture.png", 16)
                .unwrap_err()
                .reason,
            "unreadable-image"
        );
        assert_eq!(
            archive
                .read_image("first", "../picture.png", 16)
                .unwrap_err()
                .reason,
            "unreadable-image"
        );
        assert_eq!(
            archive.read_image("first", "missing.png", 16).unwrap(),
            None
        );
    }

    #[test]
    fn metadata_size_limits_apply_before_decoding_json() {
        let bytes = fixture(&[]);
        assert_eq!(
            Archive::open(Cursor::new(bytes), 8).err().unwrap().reason,
            "too-large"
        );
        let large_index = index(&["first", "second"]);
        let bytes = zip(&[
            ("manifest.json", b"{\"export_format_version\":3}"),
            ("chat_session_index.json", &large_index),
        ]);
        assert_eq!(
            Archive::open(Cursor::new(bytes), 40).err().unwrap().reason,
            "too-large"
        );
    }

    #[test]
    fn encrypted_and_unsupported_selected_entries_are_never_delivered() {
        for encrypted in [false, true] {
            let mut bytes = fixture(&[("chat_sessions/first.json", b"{\"id\":\"first\"}")]);
            let (local, central) = headers(&bytes, "chat_sessions/first.json");
            if encrypted {
                bytes[local + 6] |= 1;
                bytes[central + 8] |= 1;
            } else {
                bytes[local + 8..local + 10].copy_from_slice(&99_u16.to_le_bytes());
                bytes[central + 10..central + 12].copy_from_slice(&99_u16.to_le_bytes());
            }
            let mut archive = Archive::open(Cursor::new(bytes), 4096).unwrap();
            assert_eq!(
                archive.read_conversation("first").unwrap_err().reason,
                "unreadable-archive"
            );
        }
    }

    #[test]
    fn a_damaged_entry_or_disagreeing_header_cannot_return_partial_json() {
        for corrupt_header in [false, true] {
            let mut bytes = fixture(&[("chat_sessions/first.json", b"{\"id\":\"first\"}")]);
            let (local, central) = headers(&bytes, "chat_sessions/first.json");
            if corrupt_header {
                bytes[local + 14] ^= 1;
            } else {
                bytes[local + 14] ^= 1;
                bytes[central + 16] ^= 1;
            }
            let mut archive = Archive::open(Cursor::new(bytes), 4096).unwrap();
            assert_eq!(
                archive.read_conversation("first").unwrap_err().reason,
                "unreadable-archive"
            );
        }
    }

    #[test]
    fn stored_size_mismatch_anywhere_rejects_the_directory_before_import() {
        let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        for (name, bytes) in [
            ("manifest.json", b"{\"export_format_version\":3}".as_slice()),
            ("chat_session_index.json", index(&["first"]).as_slice()),
            ("user.json", b"ignored"),
        ] {
            zip.start_file(name, options).unwrap();
            zip.write_all(bytes).unwrap();
        }
        let mut bytes = zip.finish().unwrap().into_inner();
        let (_, central) = headers(&bytes, "user.json");
        bytes[central + 24..central + 28].copy_from_slice(&8_u32.to_le_bytes());
        assert_eq!(
            Archive::open(Cursor::new(bytes), 4096)
                .err()
                .unwrap()
                .reason,
            "unreadable-archive"
        );
    }
}

//! Map normalized image objects into the local filesystem used by Agent tools.

use serde_json::{json, Value};
use std::path::{Path, PathBuf};

use super::attachments::{self, Reference};

pub(super) const LOCAL: &str = "local-v1";

pub(super) fn path(profile: &Path, attachment: &Value) -> Option<PathBuf> {
    let reference = Reference::from_value(attachment).ok()?;
    attachments::normalized_image_path(profile, &reference).ok()
}

pub(super) fn normalized_text(profile: &Path, attachment: &Value) -> Option<String> {
    let path = path(profile, attachment)?;
    let path = json!(path.to_str()?);
    let media_type = attachment["mediaType"].as_str()?;
    let width = attachment["width"].as_u64()?;
    let height = attachment["height"].as_u64()?;
    let extension = match media_type {
        "image/png" => ".png",
        "image/jpeg" => ".jpg",
        "image/webp" => ".webp",
        "image/gif" => ".gif",
        _ => return None,
    };
    Some(format!(" Normalized copy (read-only; may be resized or re-encoded): {path} ({width}x{height}px, {media_type}). Source dimensions, format, and byte size may differ. Copy to a writable path ending in {extension} before editing."))
}

pub(super) fn identity(attachment: &Value, id: &str) -> String {
    attachment["name"]
        .as_str()
        .map_or_else(|| id.to_owned(), |name| format!("{} ({id})", json!(name)))
}

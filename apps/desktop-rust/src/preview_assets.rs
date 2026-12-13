//! File confinement and document-specific script approvals shared by Host and Desktop.
use crate::files::WorkspaceFiles;
use base64::{engine::general_purpose::STANDARD, Engine};
use reqwest::Url;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::{Path, PathBuf},
    sync::Arc,
};

pub const MAX_BYTES: usize = 32 * 1024 * 1024;
pub const MAX_SCRIPTS: usize = 32;
const MAX_RECEIPT: usize = 48 * 1024 * 1024;

/// Eligible for public DNS inspection only. No origin is trusted for execution.
pub fn script_candidate(url: &Url) -> bool {
    let Some(host) = url.domain() else {
        return false;
    };
    url.scheme() == "https"
        && url.port().is_none()
        && url.username().is_empty()
        && url.password().is_none()
        && url.fragment().is_none()
        && url.query().is_none()
        && url.as_str().len() <= 4096
        && host.len() <= 253
        && host.contains('.')
        && host.split('.').all(|part| {
            !part.is_empty()
                && part.len() <= 63
                && !part.starts_with('-')
                && !part.ends_with('-')
                && part.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
        })
        && !matches!(
            host.rsplit('.').next(),
            Some(
                "local"
                    | "localhost"
                    | "internal"
                    | "test"
                    | "invalid"
                    | "example"
                    | "onion"
                    | "arpa"
                    | "lan"
                    | "home"
            )
        )
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut text = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        write!(&mut text, "{byte:02x}").expect("write to string");
    }
    text
}

pub fn digest(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

pub fn document_key(path: &Path, html: &[u8]) -> String {
    let mut hash = Sha256::new();
    hash.update(path.as_os_str().as_encoded_bytes());
    hash.update([0]);
    hash.update(html);
    hex(&hash.finalize())
}

#[derive(Serialize, Deserialize)]
struct Receipt {
    document: String,
    scripts: Vec<Script>,
}

#[derive(Serialize, Deserialize)]
struct Script {
    url: String,
    sha256: String,
    body: String,
}

#[derive(Default, Clone)]
pub struct ReviewedScripts(Arc<BTreeMap<String, Vec<u8>>>);

fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "Invalid Hydra Preview script review. Inspect the scripts again.",
    )
}

// One receipt per path. Editing the page invalidates the stored approval.
fn receipt_path(profile: &Path, path: &Path) -> PathBuf {
    profile.join(".preview-scripts").join(format!(
        "{}.json",
        digest(path.as_os_str().as_encoded_bytes())
    ))
}

impl ReviewedScripts {
    /// Replace all approvals together. An empty decision set revokes the document's scripts.
    pub fn save(
        profile: &Path,
        path: &Path,
        key: String,
        scripts: BTreeMap<String, Vec<u8>>,
    ) -> io::Result<()> {
        let files = WorkspaceFiles::open(profile.to_owned())?;
        let receipt = receipt_path(profile, path);
        let previous = files.snapshot(&receipt, MAX_RECEIPT)?;
        if scripts.is_empty() {
            if let Some(previous) = previous {
                let old: Receipt =
                    serde_json::from_slice(&previous.bytes).map_err(|_| invalid())?;
                if old.document == key {
                    files.restore(&receipt, Some(&previous.version), None)?;
                }
            }
            return Ok(());
        }
        let mut record = Receipt {
            document: key,
            scripts: Vec::new(),
        };
        let mut remaining = MAX_BYTES;
        for (url, bytes) in scripts {
            validate(&url, &bytes, record.scripts.len(), &mut remaining)?;
            record.scripts.push(Script {
                url,
                sha256: digest(&bytes),
                body: STANDARD.encode(bytes),
            });
        }
        let bytes = serde_json::to_vec(&record)?;
        files.open_private_directory(&profile.join(".preview-scripts"), true)?;
        files.restore(
            &receipt,
            previous.as_ref().map(|p| p.version.as_str()),
            Some(&bytes),
        )
    }

    pub fn load(profile: &Path, path: &Path, html: &[u8]) -> io::Result<Self> {
        let files = WorkspaceFiles::open(profile.to_owned())?;
        let Some(file) = files.snapshot(&receipt_path(profile, path), MAX_RECEIPT)? else {
            return Ok(Self::default());
        };
        let receipt: Receipt = serde_json::from_slice(&file.bytes).map_err(|_| invalid())?;
        if receipt.document != document_key(path, html) {
            return Ok(Self::default());
        }
        let mut scripts = BTreeMap::new();
        let mut remaining = MAX_BYTES;
        for script in receipt.scripts {
            let bytes = STANDARD.decode(script.body).map_err(|_| invalid())?;
            validate(&script.url, &bytes, scripts.len(), &mut remaining)?;
            if digest(&bytes) != script.sha256 || scripts.insert(script.url, bytes).is_some() {
                return Err(invalid());
            }
        }
        Ok(Self(Arc::new(scripts)))
    }

    pub fn script(&self, url: &Url) -> Option<&[u8]> {
        self.0.get(url.as_str()).map(Vec::as_slice)
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn csp(&self) -> String {
        let origins: BTreeSet<_> = self
            .0
            .keys()
            .map(|key| {
                Url::parse(key)
                    .expect("validated script URL")
                    .origin()
                    .ascii_serialization()
            })
            .collect();
        let mut scripts = String::from("script-src 'self' 'unsafe-inline'");
        for origin in origins {
            scripts.push(' ');
            scripts.push_str(&origin);
        }
        format!("default-src 'self'; {scripts}; worker-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; font-src 'self' data:; object-src 'none'; frame-src 'none'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'")
    }
}

fn validate(url: &str, bytes: &[u8], count: usize, remaining: &mut usize) -> io::Result<()> {
    if count >= MAX_SCRIPTS
        || bytes.is_empty()
        || bytes.len() > *remaining
        || !Url::parse(url).is_ok_and(|parsed| parsed.as_str() == url && script_candidate(&parsed))
    {
        return Err(invalid());
    }
    *remaining -= bytes.len();
    Ok(())
}

pub fn csp() -> String {
    ReviewedScripts::default().csp()
}

pub fn html(path: &Path) -> bool {
    content_type(path) == Some("text/html; charset=utf-8")
}

pub fn content_type(path: &Path) -> Option<&'static str> {
    Some(
        match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
            "html" | "htm" => "text/html; charset=utf-8",
            "pdf" => "application/pdf",
            "svg" => "image/svg+xml",
            "png" => "image/png",
            "jpg" | "jpeg" => "image/jpeg",
            "gif" => "image/gif",
            "webp" => "image/webp",
            "avif" => "image/avif",
            "ico" => "image/x-icon",
            "css" => "text/css; charset=utf-8",
            "js" | "mjs" => "text/javascript; charset=utf-8",
            "json" => "application/json",
            "woff" => "font/woff",
            "woff2" => "font/woff2",
            _ => return None,
        },
    )
}

pub fn valid_segment(segment: &str) -> bool {
    !segment.is_empty()
        && !segment.starts_with('.')
        && !segment.ends_with(['.', ' '])
        && !segment.contains(['/', '\\', ':'])
        && !segment.chars().any(char::is_control)
}

// Decode path segments independently so an encoded separator can never change the path layout.
pub fn relative_path(path: &str) -> Option<PathBuf> {
    let mut pathbuf = PathBuf::new();
    for encoded in path.strip_prefix('/')?.split('/') {
        let escaped = encoded.replace('+', "%2B").replace('&', "%26");
        let mut decoder = Url::parse("https://localhost/").ok()?;
        decoder.set_query(Some(&format!("file={escaped}")));
        let mut pairs = decoder.query_pairs();
        let (_, decoded) = pairs.next()?;
        if decoded.contains('\u{fffd}') || !valid_segment(&decoded) {
            return None;
        }
        pathbuf.push(decoded.as_ref());
    }
    Some(pathbuf)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_eligibility_never_grants_origin_trust() {
        let policy = csp();
        assert!(!policy.contains("https:"));
        assert!(policy.contains("worker-src 'self'"));
        assert!(!policy.contains("unsafe-eval"));
        for address in [
            "https://cdn.jsdelivr.net/file.js",
            "https://new.vendor.org/v2/file.js",
        ] {
            let url = Url::parse(address).unwrap();
            assert!(script_candidate(&url));
            assert!(ReviewedScripts::default().script(&url).is_none());
        }
        for address in [
            "https://cdn.jsdelivr.net:51330/a.js",
            "https://user@cdn.jsdelivr.net/a.js",
            "https://cdn.jsdelivr.net@127.0.0.1/a.js",
            "https://[::1]/a.js",
            "http://cdn.jsdelivr.net/a.js",
            "https://127.1/a.js",
            "https://host/a.js",
            "https://app.localhost/a.js",
            "https://private.internal/a.js",
            "https://example.invalid/x",
            "https://a.org/a.js?token=x",
            "https://a.org/a.js#fragment",
            "file:///C:/a.js",
            "blob:https://cdn.jsdelivr.net/x",
        ] {
            assert!(
                !script_candidate(&Url::parse(address).unwrap()),
                "{address}"
            );
        }
    }

    #[test]
    fn preview_binds_approved_bytes_to_one_page_and_url() {
        let root = tempfile::tempdir().unwrap();
        let profile = root.path();
        let path = profile.join("test.html");
        let html = b"<script></script>";
        let key = document_key(&path, html);
        let url = Url::parse("https://new.vendor.org/v2/lib.js").unwrap();
        let body = b"const example=1";
        let save = || {
            ReviewedScripts::save(
                profile,
                &path,
                key.clone(),
                BTreeMap::from([(url.to_string(), body.to_vec())]),
            )
            .unwrap()
        };
        let load = || ReviewedScripts::load(profile, &path, html);
        assert!(load().unwrap().is_empty());
        save();
        let opened = load().unwrap();
        assert_eq!(opened.script(&url), Some(body.as_slice()));
        assert!(opened.csp().contains(" https://new.vendor.org;"));
        assert!(opened.script(&url.join("different.js").unwrap()).is_none());
        assert!(ReviewedScripts::load(profile, &path, b"changed")
            .unwrap()
            .is_empty());
        assert!(
            ReviewedScripts::load(profile, &profile.join("other.html"), html)
                .unwrap()
                .is_empty()
        );
        ReviewedScripts::save(profile, &path, key.clone(), BTreeMap::new()).unwrap();
        assert!(load().unwrap().is_empty());
        assert_eq!(opened.script(&url), Some(body.as_slice()));
        save();
        let file = receipt_path(profile, &path);
        let record = std::fs::read_to_string(&file)
            .unwrap()
            .replace(&digest(body), "invalid");
        std::fs::write(file, record).unwrap();
        assert!(load().is_err());
    }
}

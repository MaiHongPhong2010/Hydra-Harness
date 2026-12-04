//! Exact-origin Browser overrides shared by native tab guards.
use super::store;
use serde::{Deserialize, Serialize};
use std::{io, path::Path};
use tauri::Url;

const FILE: &str = "site-permissions.json";
const MAX_BYTES: u64 = 512 * 1024;
const MAX_SITES: usize = 500;

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(super) enum Access { Allow, Block }

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Site {
    pub(super) origin: String,
    pub(super) access: Access,
    pub(super) media: Access,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Records {
    sites: Vec<Site>,
}

fn canonical(input: &str) -> io::Result<String> {
    let url = Url::parse(input).map_err(|_| io::Error::other("Enter an absolute HTTP or HTTPS site"))?;
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none()
        || !url.username().is_empty() || url.password().is_some() || input.len() > 2_048 {
        return Err(io::Error::other("Enter an absolute HTTP or HTTPS site without credentials"));
    }
    Ok(url.origin().ascii_serialization())
}

fn records(directory: &Path) -> io::Result<Records> {
    let rows: Records = store::read(directory, FILE, MAX_BYTES)?;
    if rows.sites.len() > MAX_SITES || rows.sites.iter().any(|site| {
        canonical(&site.origin).ok().as_deref() != Some(&site.origin) || site.media != Access::Block
    }) {
        return Err(io::Error::other("The Browser site settings file is invalid"));
    }
    Ok(rows)
}

pub(super) fn list(directory: &Path) -> io::Result<Vec<Site>> {
    Ok(records(directory)?.sites)
}

pub(super) fn set(directory: &Path, mut site: Site) -> io::Result<()> {
    site.origin = canonical(&site.origin)?;
    if site.media != Access::Block {
        return Err(io::Error::other("Media access is unavailable in this Browser"));
    }
    records(directory)?;
    let mut full = false;
    store::update::<Records>(directory, FILE, MAX_BYTES, |rows| {
        if let Some(existing) = rows.sites.iter_mut().find(|row| row.origin == site.origin) {
            *existing = site;
        } else if rows.sites.len() < MAX_SITES {
            rows.sites.push(site);
        } else {
            full = true;
        }
    })?;
    if full { return Err(io::Error::other("The Browser supports up to 500 site overrides")); }
    Ok(())
}

pub(super) fn remove(directory: &Path, origin: &str) -> io::Result<()> {
    let origin = canonical(origin)?;
    records(directory)?;
    store::update::<Records>(directory, FILE, MAX_BYTES, |rows| rows.sites.retain(|site| site.origin != origin))
}

pub(super) fn allowed(directory: &Path, url: &Url) -> io::Result<bool> {
    let origin = url.origin().ascii_serialization();
    Ok(!records(directory)?.sites.iter().any(|site| site.origin == origin && site.access == Access::Block))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn records_are_canonical_persistent_and_exact_origin() {
        let directory = tempfile::tempdir().unwrap();
        set(directory.path(), Site { origin:"https://EXAMPLE.test:443/path?q=x#f".into(), access:Access::Block, media:Access::Block }).unwrap();
        assert_eq!(list(directory.path()).unwrap()[0].origin, "https://example.test");
        assert!(!allowed(directory.path(), &Url::parse("https://example.test/other").unwrap()).unwrap());
        assert!(allowed(directory.path(), &Url::parse("http://example.test").unwrap()).unwrap());
        assert!(allowed(directory.path(), &Url::parse("https://child.example.test").unwrap()).unwrap());
        set(directory.path(), Site { origin:"https://example.test".into(), access:Access::Allow, media:Access::Block }).unwrap();
        assert!(allowed(directory.path(), &Url::parse("https://example.test").unwrap()).unwrap());
        remove(directory.path(), "https://example.test/again").unwrap();
        assert!(list(directory.path()).unwrap().is_empty());
    }
    #[test]
    fn rejects_unsupported_values_and_corrupt_records() {
        let directory = tempfile::tempdir().unwrap();
        for origin in ["file:///tmp/private", "https://user:secret@example.test", "data:text/html,secret"] {
            assert!(set(directory.path(), Site { origin:origin.into(), access:Access::Block, media:Access::Block }).is_err());
        }
        assert!(set(directory.path(), Site { origin:"https://example.test".into(), access:Access::Allow, media:Access::Allow }).is_err());
        std::fs::write(directory.path().join(FILE), b"{bad").unwrap();
        assert!(allowed(directory.path(), &Url::parse("https://example.test").unwrap()).is_err());
        assert!(remove(directory.path(), "https://example.test").is_err());
    }
}

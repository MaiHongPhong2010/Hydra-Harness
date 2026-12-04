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

fn blocked() -> Access { Access::Block }

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Site {
    pub(super) origin: String,
    pub(super) access: Access,
    pub(super) media: Access,
    #[serde(default = "blocked")]
    pub(super) location: Access,
    #[serde(default = "blocked")]
    pub(super) notifications: Access,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Records {
    sites: Vec<Site>,
    #[serde(default)]
    electron_imported: bool,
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
    validate(&rows)?;
    Ok(rows)
}

fn validate(rows: &Records) -> io::Result<()> {
    if rows.sites.len() > MAX_SITES
        || rows
            .sites
            .iter()
            .any(|site| canonical(&site.origin).ok().as_deref() != Some(&site.origin))
    {
        return Err(io::Error::other(
            "The Browser site settings file is invalid",
        ));
    }
    Ok(())
}

/// Startup imports compatible exact-origin choices before pages can navigate.
pub(super) fn migrate(directory: &Path, electron: Option<&Path>) -> io::Result<()> {
    let Some(electron) = electron else {
        return Ok(());
    };
    if records(directory)?.electron_imported {
        return Ok(());
    }
    let imported = match imported(electron) {
        Ok(Some(imported)) => imported,
        Ok(None) => return Ok(()),
        Err(error) => {
            eprintln!(
                "hydra desktop: Electron Site settings import pending ({:?})",
                error.kind()
            );
            return Ok(());
        }
    };
    merge(directory, imported)
}

fn imported(electron: &Path) -> io::Result<Option<Vec<Site>>> {
    let Some(entries) = super::legacy::entries(electron, "sites", MAX_SITES)? else {
        return Ok(None);
    };
    #[derive(Deserialize)]
    struct LegacySite {
        access: Access,
        media: Access,
    }
    let mut imported = entries
        .into_iter()
        .filter_map(|(origin, row)| {
            if canonical(&origin).ok().as_deref() != Some(origin.as_str()) {
                return None;
            }
            let rule: LegacySite = serde_json::from_value(row).ok()?;
            Some(Site {
                origin,
                access: rule.access,
                media: rule.media,
                location: Access::Block,
                notifications: Access::Block,
            })
        })
        .collect::<Vec<_>>();
    imported.sort_by_key(|site| site.access != Access::Block);
    Ok(Some(imported))
}

fn merge(directory: &Path, imported: Vec<Site>) -> io::Result<()> {
    store::try_update::<Records>(directory, FILE, MAX_BYTES, |rows| {
        validate(rows)?;
        if rows.electron_imported {
            return Ok(());
        }
        rows.electron_imported = true;
        let mut bytes = serde_json::to_vec(rows)?.len();
        for site in imported {
            if rows.sites.len() >= MAX_SITES { break; }
            if rows.sites.iter().any(|row| row.origin == site.origin) { continue; }
            let extra = serde_json::to_vec(&site)?.len() + usize::from(!rows.sites.is_empty());
            if bytes + extra >= MAX_BYTES as usize { continue; }
            bytes += extra;
            rows.sites.push(site);
        }
        Ok(())
    })
}

pub(super) fn list(directory: &Path) -> io::Result<Vec<Site>> {
    Ok(records(directory)?.sites)
}

pub(super) fn set(directory: &Path, mut site: Site) -> io::Result<()> {
    site.origin = canonical(&site.origin)?;
    store::try_update::<Records>(directory, FILE, MAX_BYTES, |rows| {
        validate(rows)?;
        if let Some(existing) = rows.sites.iter_mut().find(|row| row.origin == site.origin) {
            *existing = site;
        } else if rows.sites.len() < MAX_SITES {
            rows.sites.push(site);
        } else {
            return Err(io::Error::other(
                "The Browser supports up to 500 site overrides",
            ));
        }
        Ok(())
    })
}

pub(super) fn remove(directory: &Path, origin: &str) -> io::Result<()> {
    let origin = canonical(origin)?;
    store::try_update::<Records>(directory, FILE, MAX_BYTES, |rows| {
        validate(rows)?;
        rows.sites.retain(|site| site.origin != origin);
        rows.electron_imported = true;
        Ok(())
    })
}

pub(super) fn allowed(directory: &Path, url: &Url) -> io::Result<bool> {
    let origin = url.origin().ascii_serialization();
    Ok(!records(directory)?.sites.iter().any(|site| site.origin == origin && site.access == Access::Block))
}

#[derive(Clone, Copy, Debug)]
pub(super) enum Permission { Camera, Microphone, Location, Notifications }

impl Permission {
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Camera => "camera", Self::Microphone => "microphone",
            Self::Location => "location", Self::Notifications => "notifications",
        }
    }
}

/// An Allow override permits a separate one-use user confirmation, never an automatic grant.
pub(super) fn can_request(directory: &Path, url: &Url, permission: Permission) -> io::Result<bool> {
    let secure = url.scheme() == "https" || (url.scheme() == "http"
        && matches!(url.host_str(), Some("127.0.0.1" | "[::1]" | "localhost")));
    if !secure || canonical(url.as_str()).is_err() { return Ok(false); }
    let origin = url.origin().ascii_serialization();
    Ok(records(directory)?.sites.iter().any(|site| site.origin == origin && site.access == Access::Allow
        && match permission {
            Permission::Camera | Permission::Microphone => site.media == Access::Allow,
            Permission::Location => site.location == Access::Allow,
            Permission::Notifications => site.notifications == Access::Allow,
        }))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn records_are_canonical_persistent_and_exact_origin() {
        let directory = tempfile::tempdir().unwrap();
        set(directory.path(), Site { origin:"https://EXAMPLE.test:443/path?q=x#f".into(), access:Access::Block, media:Access::Block, location:Access::Block, notifications:Access::Block }).unwrap();
        assert_eq!(list(directory.path()).unwrap()[0].origin, "https://example.test");
        assert!(!allowed(directory.path(), &Url::parse("https://example.test/other").unwrap()).unwrap());
        assert!(allowed(directory.path(), &Url::parse("http://example.test").unwrap()).unwrap());
        assert!(allowed(directory.path(), &Url::parse("https://child.example.test").unwrap()).unwrap());
        set(directory.path(), Site { origin:"https://example.test".into(), access:Access::Allow, media:Access::Block, location:Access::Block, notifications:Access::Block }).unwrap();
        assert!(allowed(directory.path(), &Url::parse("https://example.test").unwrap()).unwrap());
        remove(directory.path(), "https://example.test/again").unwrap();
        assert!(list(directory.path()).unwrap().is_empty());
    }
    #[test]
    fn rejects_unsupported_values_and_corrupt_records() {
        let directory = tempfile::tempdir().unwrap();
        for origin in ["file:///tmp/private", "https://user:secret@example.test", "data:text/html,secret"] {
            assert!(set(directory.path(), Site { origin:origin.into(), access:Access::Block, media:Access::Block, location:Access::Block, notifications:Access::Block }).is_err());
        }
        assert!(set(directory.path(), Site { origin:"https://example.test".into(), access:Access::Allow, media:Access::Allow, location:Access::Block, notifications:Access::Block }).is_ok());
        std::fs::write(directory.path().join(FILE), b"{bad").unwrap();
        assert!(allowed(directory.path(), &Url::parse("https://example.test").unwrap()).is_err());
        assert!(remove(directory.path(), "https://example.test").is_err());
    }
    #[test]
    fn permission_eligibility_is_secure_exact_and_never_implied_by_navigation() {
        let directory = tempfile::tempdir().unwrap();
        let url = Url::parse("https://example.test/page").unwrap();
        for permission in [Permission::Camera, Permission::Microphone, Permission::Location, Permission::Notifications] {
            assert!(!can_request(directory.path(), &url, permission).unwrap());
        }
        let mut site = Site { origin:url.origin().ascii_serialization(), access:Access::Allow,
            media:Access::Allow, location:Access::Block, notifications:Access::Allow };
        set(directory.path(), site.clone()).unwrap();
        assert!(can_request(directory.path(), &url, Permission::Camera).unwrap());
        assert!(can_request(directory.path(), &url, Permission::Microphone).unwrap());
        assert!(!can_request(directory.path(), &url, Permission::Location).unwrap());
        assert!(can_request(directory.path(), &url, Permission::Notifications).unwrap());
        for address in ["http://example.test", "https://child.example.test", "https://example.test:8443"] {
            assert!(!can_request(directory.path(), &Url::parse(address).unwrap(), Permission::Camera).unwrap());
        }
        site.access = Access::Block;
        set(directory.path(), site).unwrap();
        assert!(!can_request(directory.path(), &url, Permission::Camera).unwrap());
        for address in ["http://remote.test", "http://127.0.0.1:8765"] {
            let url = Url::parse(address).unwrap();
            set(directory.path(), Site { origin:address.into(), access:Access::Allow,
                media:Access::Allow, location:Access::Allow, notifications:Access::Allow }).unwrap();
            assert_eq!(can_request(directory.path(), &url, Permission::Camera).unwrap(), address.contains("127.0.0.1"));
        }
    }
    #[test]
    fn older_records_keep_location_and_notifications_blocked() {
        let directory = tempfile::tempdir().unwrap();
        std::fs::write(directory.path().join(FILE), r#"{"sites":[{"origin":"https://example.test","access":"allow","media":"block"}]}"#).unwrap();
        let row = list(directory.path()).unwrap().remove(0);
        assert_eq!(row.location, Access::Block);
        assert_eq!(row.notifications, Access::Block);
        for permission in [Permission::Camera, Permission::Microphone, Permission::Location, Permission::Notifications] {
            assert!(!can_request(directory.path(), &Url::parse(&row.origin).unwrap(), permission).unwrap());
        }
    }
}

#[cfg(test)]
#[path = "browser_platform_site_migration_tests.rs"]
mod migration_tests;

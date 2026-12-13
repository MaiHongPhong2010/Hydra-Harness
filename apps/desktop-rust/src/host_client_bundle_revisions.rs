//! Confined, stable snapshots of explicitly watched native Web client bundles.

use hydra_desktop_rust::files::WorkspaceFiles;
use hyper::{body::Bytes, StatusCode};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    io,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio::{
    sync::{oneshot, watch},
    task::JoinHandle,
};

// Bound accepted source bytes, including the retained previous version, independently of file metadata.
const MAX_BUNDLE_BYTES: usize = 16 * 1024 * 1024;
const MAX_CATALOG_BYTES: usize = 128 * 1024 * 1024;

#[derive(Clone)]
struct Version {
    revision: String,
    bytes: Bytes,
}

#[derive(Clone)]
struct Bundle {
    current: Version,
    previous: Option<Version>,
}

impl Bundle {
    fn bytes(&self) -> usize {
        self.current.bytes.len()
            + self
                .previous
                .as_ref()
                .map_or(0, |version| version.bytes.len())
    }
}

/// One immutable revision roster and its matching source bytes.
#[derive(Clone, Default)]
pub(super) struct Catalog {
    entries: BTreeMap<String, Bundle>,
    bytes: usize,
}

impl Catalog {
    /// Return the source revision accepted for this declared client entry.
    pub fn revision(&self, id: &str) -> Option<&str> {
        self.entries
            .get(id)
            .map(|bundle| bundle.current.revision.as_str())
    }
}

/// Shared source bytes and notifications for one Host's declared Web bundles.
pub(super) struct Revisions {
    paths: BTreeMap<String, String>,
    updates: watch::Sender<Arc<Catalog>>,
}

impl Revisions {
    /// Subscribe before reading a baseline to retain concurrent accepted rebuilds.
    pub fn subscribe(&self) -> watch::Receiver<Arc<Catalog>> {
        self.updates.subscribe()
    }

    /// Return the same accepted revisions used by explicit revision asset requests.
    pub fn current(&self) -> Arc<Catalog> {
        Arc::clone(&self.updates.borrow())
    }

    /// Serve current or retained previous bytes for a tracked client bundle.
    pub fn asset(&self, path: &str, query: Option<&str>) -> Option<Result<Bytes, StatusCode>> {
        let id = self.paths.get(path)?;
        let catalog = self.updates.borrow();
        let bundle = catalog
            .entries
            .get(id)
            .expect("tracked bundle has accepted source");
        let Some(query) = query else {
            return Some(Ok(bundle.current.bytes.clone()));
        };
        let Some(revision) = query
            .strip_prefix("rev=")
            .filter(|value| valid_revision(value))
        else {
            return Some(Err(StatusCode::BAD_REQUEST));
        };
        let version = std::iter::once(&bundle.current)
            .chain(bundle.previous.as_ref())
            .find(|version| version.revision == revision);
        Some(
            version
                .map(|version| version.bytes.clone())
                .ok_or(StatusCode::NOT_FOUND),
        )
    }
}

/// Own the polling task until all confined reads and pending publication have finished.
pub(super) struct Monitor {
    stop: oneshot::Sender<()>,
    task: JoinHandle<()>,
}

impl Monitor {
    /// Stop subsequent polls and await any blocking read already in progress.
    pub async fn shutdown(self) {
        let _ = self.stop.send(());
        let _ = self.task.await;
    }
}

struct Watched {
    path: PathBuf,
    accepted: String,
    candidate: Option<String>,
}

struct Observer {
    files: WorkspaceFiles,
    entries: BTreeMap<String, Watched>,
    catalog: Catalog,
}

impl Observer {
    fn poll(&mut self) -> bool {
        let mut changed = false;
        for (id, entry) in &mut self.entries {
            let metadata = match self.files.stat_confined(&entry.path) {
                Ok(metadata) if metadata.bytes > 0 && metadata.bytes <= MAX_BUNDLE_BYTES as u64 => {
                    metadata
                }
                // An incomplete, missing, oversized or unsafe replacement retains the accepted bytes.
                _ => {
                    entry.candidate = None;
                    continue;
                }
            };
            if metadata.version == entry.accepted {
                entry.candidate = None;
                continue;
            }
            if entry.candidate.as_ref() != Some(&metadata.version) {
                entry.candidate = Some(metadata.version);
                continue;
            }
            let snapshot = match self.files.snapshot(&entry.path, MAX_BUNDLE_BYTES) {
                Ok(Some(snapshot))
                    if snapshot.version == metadata.version && valid_source(&snapshot.bytes) =>
                {
                    snapshot
                }
                // The read must correspond to both stable metadata observations.
                _ => {
                    entry.candidate = None;
                    continue;
                }
            };
            let revision = super::native_surfaces::revision(&snapshot.bytes);
            let prior = self
                .catalog
                .entries
                .get(id)
                .expect("observed entry has a baseline");
            if prior.current.revision == revision {
                entry.accepted = snapshot.version;
                entry.candidate = None;
                continue;
            }
            let replacement_bytes = prior.current.bytes.len() + snapshot.bytes.len();
            let catalog_bytes = self.catalog.bytes - prior.bytes() + replacement_bytes;
            if catalog_bytes > MAX_CATALOG_BYTES {
                entry.candidate = None;
                continue;
            }
            let bundle = Bundle {
                previous: Some(prior.current.clone()),
                current: Version {
                    revision,
                    bytes: Bytes::from(snapshot.bytes),
                },
            };
            self.catalog.entries.insert(id.clone(), bundle);
            self.catalog.bytes = catalog_bytes;
            entry.accepted = snapshot.version;
            entry.candidate = None;
            changed = true;
        }
        changed
    }
}

/// Start explicitly enabled bundle observation and seed actual cold-start source revisions.
pub(super) fn start(
    root: &Path,
    graph: &Value,
    poll_ms: u64,
) -> io::Result<(Arc<Revisions>, Option<Monitor>)> {
    if poll_ms == 0 {
        return Ok((
            Arc::new(Revisions {
                paths: BTreeMap::new(),
                updates: watch::channel(Arc::new(Catalog::default())).0,
            }),
            None,
        ));
    }
    if !(50..=60_000).contains(&poll_ms) {
        return Err(invalid(
            "client bundle poll interval must be zero or between 50 and 60000",
        ));
    }
    let files = WorkspaceFiles::open(root.to_path_buf())?;
    let rows = graph["entries"]
        .as_array()
        .ok_or_else(|| invalid("expected declared client entries"))?;
    let mut paths = BTreeMap::new();
    let mut entries = BTreeMap::new();
    let mut catalog = Catalog::default();
    for row in rows {
        let id = row["id"]
            .as_str()
            .filter(|id| valid_id(id))
            .ok_or_else(|| invalid("invalid declared client id"))?;
        let revision = row["rev"]
            .as_str()
            .filter(|revision| valid_revision(revision))
            .ok_or_else(|| invalid("invalid declared client revision"))?;
        let public_path = format!("/plugins/{id}/client.js");
        if row["url"] != format!("{public_path}?rev={revision}") || entries.contains_key(id) {
            return Err(invalid("invalid or duplicate declared client bundle"));
        }
        let path = files.root.join(&public_path[1..]);
        let snapshot = files
            .snapshot(&path, MAX_BUNDLE_BYTES)?
            .filter(|snapshot| valid_source(&snapshot.bytes))
            .ok_or_else(|| invalid("declared client bundle must contain UTF-8 source"))?;
        catalog.bytes += snapshot.bytes.len();
        if catalog.bytes > MAX_CATALOG_BYTES {
            return Err(invalid(
                "declared client sources exceed the revision cache limit",
            ));
        }
        catalog.entries.insert(
            id.to_owned(),
            Bundle {
                current: Version {
                    revision: super::native_surfaces::revision(&snapshot.bytes),
                    bytes: Bytes::from(snapshot.bytes),
                },
                previous: None,
            },
        );
        entries.insert(
            id.to_owned(),
            Watched {
                path,
                accepted: snapshot.version,
                candidate: None,
            },
        );
        paths.insert(public_path, id.to_owned());
    }
    let revisions = Arc::new(Revisions {
        paths,
        updates: watch::channel(Arc::new(catalog.clone())).0,
    });
    let mut observer = Observer {
        files,
        entries,
        catalog,
    };
    let (stop, mut stopped) = oneshot::channel();
    let updates = revisions.updates.clone();
    let task = tokio::spawn(async move {
        loop {
            tokio::select! {
                biased;
                _ = &mut stopped => break,
                _ = tokio::time::sleep(Duration::from_millis(poll_ms)) => {},
            }
            match tokio::task::spawn_blocking(move || {
                let changed = observer.poll();
                (observer, changed)
            })
            .await
            {
                Ok((next, changed)) => {
                    observer = next;
                    match stopped.try_recv() {
                        Err(oneshot::error::TryRecvError::Empty) => {}
                        _ => break,
                    }
                    if changed {
                        updates.send_replace(Arc::new(observer.catalog.clone()));
                    }
                }
                Err(_) => {
                    eprintln!("hydra: client bundle observation stopped");
                    break;
                }
            }
        }
    });
    Ok((revisions, Some(Monitor { stop, task })))
}

fn valid_source(bytes: &[u8]) -> bool {
    std::str::from_utf8(bytes)
        .is_ok_and(|source| !source.trim().is_empty() && !source.contains('\0'))
}

fn valid_revision(value: &str) -> bool {
    value.len() == 12
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

pub(super) fn valid_id(value: &str) -> bool {
    let Some((scope, package)) = value.strip_prefix('@').and_then(|id| id.split_once('/')) else {
        return false;
    };
    [scope, package].iter().all(|part| {
        !part.is_empty()
            && !part.starts_with('.')
            && !part.ends_with('.')
            && part
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
    })
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const ID: &str = "@fixture/rebuilt";
    const PATH: &str = "/plugins/@fixture/rebuilt/client.js";

    fn graph() -> Value {
        json!({"entries":[{"id":ID,"rev":"000000000000","url":format!("{PATH}?rev=000000000000")}]})
    }

    #[tokio::test]
    async fn stable_rebuild_retains_exact_previous_source_and_cold_start_seeds_current_bytes() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join(&PATH[1..]);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let first = b"globalThis.rebuild = 'first';";
        let second = b"globalThis.rebuild = 'second version';";
        let third = b"globalThis.rebuild = 'third and final version';";
        std::fs::write(&path, first).unwrap();
        let (revisions, monitor) = start(root.path(), &graph(), 50).unwrap();
        let first_revision = super::super::native_surfaces::revision(first);
        assert_eq!(
            revisions.current().revision(ID),
            Some(first_revision.as_str())
        );
        let mut updates = revisions.subscribe();
        std::fs::write(&path, second).unwrap();
        tokio::time::timeout(Duration::from_secs(5), updates.changed())
            .await
            .unwrap()
            .unwrap();
        let second_revision = super::super::native_surfaces::revision(second);
        assert_eq!(
            revisions.current().revision(ID),
            Some(second_revision.as_str())
        );
        assert_eq!(
            revisions
                .asset(PATH, Some(&format!("rev={first_revision}")))
                .unwrap()
                .unwrap()
                .as_ref(),
            first
        );
        assert_eq!(
            revisions.asset(PATH, None).unwrap().unwrap().as_ref(),
            second
        );
        assert_eq!(
            revisions.asset(PATH, Some("rev=000000000000")),
            Some(Err(StatusCode::NOT_FOUND))
        );
        assert_eq!(
            revisions.asset(PATH, Some("rev=invalid")),
            Some(Err(StatusCode::BAD_REQUEST))
        );
        assert!(revisions
            .asset("/plugins/@fixture/untracked/client.js", None)
            .is_none());
        std::fs::write(&path, b" \n\t").unwrap();
        assert!(
            tokio::time::timeout(Duration::from_millis(180), updates.changed())
                .await
                .is_err()
        );
        assert_eq!(
            revisions.asset(PATH, None).unwrap().unwrap().as_ref(),
            second
        );
        std::fs::write(&path, third).unwrap();
        tokio::time::timeout(Duration::from_secs(5), updates.changed())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            revisions.asset(PATH, Some(&format!("rev={first_revision}"))),
            Some(Err(StatusCode::NOT_FOUND))
        );
        assert_eq!(
            revisions
                .asset(PATH, Some(&format!("rev={second_revision}")))
                .unwrap()
                .unwrap()
                .as_ref(),
            second
        );
        monitor.unwrap().shutdown().await;
        let (reopened, monitor) = start(root.path(), &graph(), 50).unwrap();
        assert_eq!(reopened.asset(PATH, None).unwrap().unwrap().as_ref(), third);
        monitor.unwrap().shutdown().await;
    }

    #[test]
    fn disabled_observation_avoids_disk_and_declared_paths_are_canonical() {
        let (disabled, monitor) = start(Path::new("missing"), &Value::Null, 0).unwrap();
        assert!(monitor.is_none());
        assert!(disabled.current().revision(ID).is_none());
        assert!(disabled.asset(PATH, None).is_none());
        for value in [
            "@scope/../outside",
            "@scope/package/client.js",
            "../package",
            "@scope/.hidden",
            "@scope\\package",
            "@/package",
        ] {
            assert!(!valid_id(value), "{value}");
        }
        for value in [b"".as_slice(), b" \t\n", b"source\0", &[0xff]] {
            assert!(!valid_source(value));
        }
        let root = tempfile::tempdir().unwrap();
        let mut invalid_graph = graph();
        invalid_graph["entries"][0]["url"] =
            "/plugins/@fixture/rebuilt/client.js?rev=000000000000&other=1".into();
        assert!(start(root.path(), &invalid_graph, 50).is_err());
    }
}

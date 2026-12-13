//! Publish verified Creator client bundles selected in the native profile.

use super::{
    creation_bundle_stage,
    creation_client_entry::{self, ClientEntry},
    plugin_bundles,
};
use hydra_desktop_rust::files::WorkspaceFiles;
use hyper::{body::Bytes, StatusCode};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::Path,
    sync::Arc,
    time::Duration,
};
use tokio::{
    sync::{oneshot, watch},
    task::JoinHandle,
    time::{self, Instant, MissedTickBehavior},
};

pub(super) const PREFIX: &str = "/plugins/@dsh-local/";
const POLL: Duration = Duration::from_millis(500);
const MAX_BYTES: usize = 128 * 1024 * 1024;

#[derive(Clone)]
struct Bundle {
    revision: String,
    entry: Arc<ClientEntry>,
}

/// An immutable group of accepted Creator client sources and their tree revisions.
#[derive(Default)]
pub(super) struct Catalog {
    entries: BTreeMap<String, Bundle>,
}

impl Catalog {
    /// Add one row per selected Creator whose dependencies exist in the packaged graph.
    pub(super) fn append(&self, rows: &mut Vec<Value>) {
        let current: BTreeSet<_> = rows.iter().filter_map(|row| row["id"].as_str()).collect();
        let additions: Vec<_> = self
            .entries
            .iter()
            .filter(|(id, bundle)| {
                !current.contains(id.as_str()) && graph_dependencies(&current, &bundle.entry)
            })
            .map(|(id, bundle)| {
                json!({
                    "id":id,"rev":bundle.revision,
                    "url":format!("/plugins/{id}/client.js?rev={}",bundle.revision),
                    "inject":bundle.entry.inject,"external":bundle.entry.external
                })
            })
            .collect();
        rows.extend(additions);
    }

    /// Serve a current graph row's accepted bytes under its exact revision URL.
    pub(super) fn asset(
        &self,
        path: &str,
        query: Option<&str>,
        graph: &Value,
    ) -> Result<Bytes, StatusCode> {
        let name = path
            .strip_prefix("/plugins/")
            .and_then(|path| path.strip_suffix("/client.js"))
            .ok_or(StatusCode::NOT_FOUND)?;
        let bundle = self.entries.get(name).ok_or(StatusCode::NOT_FOUND)?;
        let revision = query
            .and_then(|query| query.strip_prefix("rev="))
            .filter(|revision| plugin_bundles::valid_digest(revision))
            .ok_or(StatusCode::BAD_REQUEST)?;
        let url = format!("{path}?rev={revision}");
        let active = graph["entries"].as_array().is_some_and(|rows| {
            rows.iter()
                .any(|row| row["id"] == name && row["url"] == url)
        });
        if bundle.revision != revision || !active {
            return Err(StatusCode::NOT_FOUND);
        }
        Ok(bundle.entry.bytes.clone())
    }
}

fn graph_dependencies(current: &BTreeSet<&str>, entry: &ClientEntry) -> bool {
    let has_package = |id: &str| current.contains(id.strip_suffix("/client").unwrap_or(id));
    entry.inject.iter().all(|id| has_package(id))
        && entry
            .external
            .iter()
            .all(|id| has_package(id) || creation_client_entry::is_seed_module(id))
}

pub(super) struct Revisions {
    updates: watch::Sender<Arc<Catalog>>,
}

impl Revisions {
    pub(super) fn current(&self) -> Arc<Catalog> {
        Arc::clone(&self.updates.borrow())
    }

    pub(super) fn subscribe(&self) -> watch::Receiver<Arc<Catalog>> {
        self.updates.subscribe()
    }
}

pub(super) struct Monitor {
    stop: oneshot::Sender<()>,
    task: JoinHandle<()>,
}

impl Monitor {
    /// Stop polling and drain any confined read before the Host releases its profile.
    pub(super) async fn shutdown(self) {
        let _ = self.stop.send(());
        let _ = self.task.await;
    }
}

struct Observer {
    files: WorkspaceFiles,
    registry_version: Option<String>,
    catalog: Arc<Catalog>,
}

impl Observer {
    fn refresh(&mut self) -> Option<Arc<Catalog>> {
        let entries = match self.read_changed() {
            Ok(Some(entries)) => entries,
            Ok(None) => return None,
            Err(_) => {
                self.registry_version = None;
                BTreeMap::new()
            }
        };
        if entries.len() == self.catalog.entries.len()
            && entries.iter().all(|(id, bundle)| {
                self.catalog
                    .entries
                    .get(id)
                    .is_some_and(|old| bundle.revision == old.revision)
            })
        {
            return None;
        }
        self.catalog = Arc::new(Catalog { entries });
        Some(Arc::clone(&self.catalog))
    }

    fn read_changed(&mut self) -> io::Result<Option<BTreeMap<String, Bundle>>> {
        let stamp = match self
            .files
            .stat_confined(&self.files.root.join(plugin_bundles::FILE))
        {
            Ok(metadata) => metadata.version,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                self.registry_version = None;
                return Ok(Some(BTreeMap::new()));
            }
            Err(error) => return Err(error),
        };
        if self.registry_version.as_ref() == Some(&stamp) {
            return Ok(None);
        }
        let selections = plugin_bundles::selected_creations(&self.files.root)?;
        let mut entries = BTreeMap::new();
        let mut bytes = 0;
        for (name, revision) in selections {
            let cached = self
                .catalog
                .entries
                .get(&name)
                .filter(|bundle| bundle.revision == revision)
                .cloned();
            let bundle = match cached {
                Some(bundle) => bundle,
                None => match creation_bundle_stage::read_candidate(&self.files, &name, &revision)
                    .and_then(|artifact| creation_client_entry::from_artifact(&artifact))
                {
                    Ok(Some(entry)) => Bundle {
                        revision,
                        entry: Arc::new(entry),
                    },
                    Ok(None) => continue,
                    Err(_) => {
                        eprintln!("hydra: Creator client {name} failed retained bundle validation");
                        continue;
                    }
                },
            };
            if bytes + bundle.entry.bytes.len() > MAX_BYTES {
                eprintln!("hydra: Creator client {name} exceeds the client source budget");
                continue;
            }
            bytes += bundle.entry.bytes.len();
            entries.insert(name, bundle);
        }
        self.registry_version = Some(stamp);
        Ok(Some(entries))
    }
}

/// Seed the cold-start graph before accepting browsers, then follow profile publications.
pub(super) async fn start(profile: &Path) -> io::Result<(Arc<Revisions>, Monitor)> {
    let path = profile.to_owned();
    let mut observer = tokio::task::spawn_blocking(move || {
        let mut observer = Observer {
            files: WorkspaceFiles::open(path)?,
            registry_version: None,
            catalog: Arc::new(Catalog::default()),
        };
        observer.refresh();
        Ok::<_, io::Error>(observer)
    })
    .await
    .map_err(io::Error::other)??;
    let (updates, _) = watch::channel(Arc::clone(&observer.catalog));
    let revisions = Arc::new(Revisions {
        updates: updates.clone(),
    });
    let (stop, mut stopped) = oneshot::channel();
    let task = tokio::spawn(async move {
        let mut interval = time::interval_at(Instant::now() + POLL, POLL);
        interval.set_missed_tick_behavior(MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                biased;
                _ = &mut stopped => break,
                _ = interval.tick() => {}
            }
            let next = tokio::task::spawn_blocking(move || {
                let revised = observer.refresh();
                (observer, revised)
            })
            .await;
            let Ok((next_observer, revised)) = next else {
                updates.send_replace(Arc::new(Catalog::default()));
                break;
            };
            observer = next_observer;
            if let Some(catalog) = revised {
                updates.send_replace(catalog);
            }
        }
    });
    Ok((revisions, Monitor { stop, task }))
}

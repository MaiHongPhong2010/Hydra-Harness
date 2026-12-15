//! Match packaged client plugins to native Host capabilities.

use super::{client_bundle_revisions, creation_client, native_plugins::WebPluginStates};
use hydra_desktop::files::WorkspaceFiles;
use hyper::{body::Bytes, StatusCode};
use serde::Deserialize;
use serde_json::Value;
use sha1::{Digest, Sha1};
use std::{collections::BTreeSet, io, ops::Range, path::Path, sync::Arc};

const FILE: &str = "native-surfaces.json";
const MARKER: &str = "<script>globalThis[\"__HYDRA_BOOT__\"] = ";
const EARLY_SCRIPT: &str = "<script src=\"";
const NATIVE: &str = "@hydraharness/harness-client-ui-directory-picker-native";
const BROWSE: &str = "@hydraharness/harness-client-ui-directory-picker-browse";
const HMR: &str = "@hydraharness/harness-client-hmr";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Manifest {
    format_version: u32,
    directory_picker: Pickers,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Pickers {
    native: Entry,
    browse: Entry,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    id: String,
    rev: String,
    url: String,
}

impl Entry {
    fn validate(&self, dist: &WorkspaceFiles, expected: &str, fixed: bool) -> io::Result<()> {
        if self.id != expected
            || self.rev.len() != 12
            || !self
                .rev
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            || self.url != format!("/plugins/{expected}/client.js?rev={}", self.rev)
        {
            return Err(invalid());
        }
        let bytes = dist
            .snapshot(
                &dist.root.join(format!("plugins/{expected}/client.js")),
                16 * 1024 * 1024,
            )?
            .ok_or_else(invalid)?
            .bytes;
        if bytes.is_empty() {
            return Err(invalid());
        }
        if fixed && revision(&bytes) != self.rev {
            return Err(invalid());
        }
        Ok(())
    }

    fn matches(&self, entry: &Value) -> bool {
        entry["id"] == self.id && entry["rev"] == self.rev && entry["url"] == self.url
    }
}

/// The packaged renderer and the public boot graph selected for its native Host.
pub(super) struct Document {
    html: String,
    boot: Option<BootGraph>,
    pub bundles: Arc<client_bundle_revisions::Revisions>,
    pub creators: Option<Arc<creation_client::Revisions>>,
}

struct BootGraph {
    range: Range<usize>,
    template: Value,
    has_hmr: bool,
    early_scripts: Vec<(Range<usize>, String)>,
}

impl Document {
    pub fn supports_watch(&self) -> bool {
        self.boot.as_ref().is_some_and(|boot| boot.has_hmr)
    }

    /// Project the same active contributions for an initial page and for connected browsers.
    pub fn graph(&self, states: Option<WebPluginStates>, watching: bool) -> Option<Value> {
        let creators = self
            .creators
            .as_ref()
            .filter(|_| watching)
            .map(|revisions| revisions.current());
        self.graph_with_creators(states, watching, creators.as_deref())
    }

    /// Use the same accepted selection for the asset bytes and its currently exposed URL.
    pub fn creator_asset(
        &self,
        path: &str,
        query: Option<&str>,
        states: WebPluginStates,
    ) -> Result<Bytes, StatusCode> {
        let creators = self
            .creators
            .as_ref()
            .ok_or(StatusCode::NOT_FOUND)?
            .current();
        let graph = self
            .graph_with_creators(Some(states), true, Some(&creators))
            .ok_or(StatusCode::NOT_FOUND)?;
        creators.asset(path, query, &graph)
    }

    fn graph_with_creators(
        &self,
        states: Option<WebPluginStates>,
        watching: bool,
        creators: Option<&creation_client::Catalog>,
    ) -> Option<Value> {
        let mut graph = self.boot.as_ref()?.template.clone();
        let entries = graph["entries"]
            .as_array_mut()
            .expect("validated packaged graph");
        let mut hidden: BTreeSet<_> = entries
            .iter()
            .filter_map(|entry| {
                let id = entry["id"].as_str()?;
                ((!watching && id == HMR) || states.is_some_and(|states| !states.available(id)))
                    .then(|| id.to_owned())
            })
            .collect();
        if !hidden.is_empty() {
            loop {
                let count = hidden.len();
                for entry in entries.iter() {
                    let Some(id) = entry["id"].as_str() else {
                        continue;
                    };
                    let depends_on_hidden = entry["inject"].as_array().is_some_and(|requires| {
                        requires.iter().filter_map(Value::as_str).any(|dependency| {
                            hidden
                                .contains(dependency.strip_suffix("/client").unwrap_or(dependency))
                        })
                    });
                    if depends_on_hidden {
                        hidden.insert(id.to_owned());
                    }
                }
                if hidden.len() == count {
                    break;
                }
            }
            entries.retain(|entry| !entry["id"].as_str().is_some_and(|id| hidden.contains(id)));
        }
        let revisions = self.bundles.current();
        for entry in entries.iter_mut() {
            let Some(id) = entry["id"].as_str() else {
                continue;
            };
            if let Some(rev) = revisions.revision(id).filter(|rev| entry["rev"] != *rev) {
                entry["url"] = format!("/plugins/{id}/client.js?rev={rev}").into();
                entry["rev"] = rev.into();
            }
        }
        if let Some(creators) = creators {
            creators.append(entries);
        }
        let encoded = serde_json::to_string(entries).expect("packaged client entries serialize");
        graph["rev"] = revision(encoded.as_bytes()).into();
        if watching && self.supports_watch() {
            graph["pluginEventsTransport"] = "websocket".into();
        }
        Some(graph)
    }

    pub fn render(
        &self,
        states: Option<WebPluginStates>,
        watching: bool,
        dark: Option<bool>,
    ) -> Vec<u8> {
        let (Some(boot), Some(graph)) = (&self.boot, self.graph(states, watching)) else {
            return self.html.as_bytes().to_vec();
        };
        let encoded = graph
            .to_string()
            .replace('&', "\\u0026")
            .replace('<', "\\u003c")
            .replace('>', "\\u003e")
            .replace('\u{2028}', "\\u2028")
            .replace('\u{2029}', "\\u2029");
        let entries = graph["entries"].as_array().expect("validated graph");
        let mut html = String::with_capacity(self.html.len());
        let mut start = 0;
        for (range, id) in &boot.early_scripts {
            html.push_str(&self.html[start..range.start]);
            let url = entries
                .iter()
                .find(|entry| entry["id"].as_str() == Some(id.as_str()))
                .and_then(|entry| entry["url"].as_str())
                .unwrap_or(&self.html[range.clone()]);
            html.push_str(url);
            start = range.end;
        }
        html.push_str(&self.html[start..boot.range.start]);
        html.push_str(&encoded);
        let tail = &self.html[boot.range.end..];
        if let (Some(dark), Some((head, body))) = (dark, tail.split_once("<body>")) {
            html.push_str(head);
            html.push_str(if dark {
                r#"<body data-hydra-appearance="dark">"#
            } else {
                r#"<body data-hydra-appearance="light">"#
            });
            html.push_str(body);
        } else {
            html.push_str(tail);
        }
        html.into_bytes()
    }
}

pub(super) fn select(
    root: &Path,
    index: &[u8],
    kind: &str,
    bundle_poll_ms: u64,
) -> io::Result<(Document, Option<client_bundle_revisions::Monitor>)> {
    let dist = WorkspaceFiles::open(root.to_path_buf())?;
    let metadata = dist
        .snapshot(&dist.root.join(FILE), 16 * 1024)?
        .map(|file| serde_json::from_slice::<Manifest>(&file.bytes).map_err(|_| invalid()))
        .transpose()?;
    let html = std::str::from_utf8(index).map_err(|_| invalid())?;
    let Some(start) = html.find(MARKER).map(|start| start + MARKER.len()) else {
        return if metadata.is_none() && bundle_poll_ms == 0 {
            let (bundles, monitor) = client_bundle_revisions::start(root, &Value::Null, 0)?;
            Ok((
                Document {
                    html: html.to_owned(),
                    boot: None,
                    bundles,
                    creators: None,
                },
                monitor,
            ))
        } else {
            Err(invalid())
        };
    };
    if html[start..].contains(MARKER) {
        return Err(invalid());
    }
    let end = html[start..]
        .find("</script>")
        .map(|end| start + end)
        .ok_or_else(invalid)?;
    let mut graph: Value = serde_json::from_str(&html[start..end]).map_err(|_| invalid())?;
    let entries = graph
        .as_object_mut()
        .and_then(|graph| graph.get_mut("entries"))
        .and_then(Value::as_array_mut)
        .ok_or_else(invalid)?;
    let mut hmr = entries.iter().filter(|entry| entry["id"] == HMR);
    let has_hmr = if let Some(row) = hmr.next() {
        if hmr.next().is_some() {
            return Err(invalid());
        }
        let checked = Entry {
            id: HMR.into(),
            rev: row["rev"].as_str().ok_or_else(invalid)?.into(),
            url: row["url"].as_str().ok_or_else(invalid)?.into(),
        };
        checked.validate(&dist, HMR, bundle_poll_ms == 0)?;
        true
    } else {
        false
    };
    let pickers: Vec<_> = entries
        .iter()
        .enumerate()
        .filter_map(|(i, entry)| matches!(entry["id"].as_str(), Some(NATIVE | BROWSE)).then_some(i))
        .collect();
    if !pickers.is_empty() || metadata.is_some() {
        let (Some(metadata), [position]) = (metadata, pickers.as_slice()) else {
            return Err(invalid());
        };
        if metadata.format_version != 1 {
            return Err(invalid());
        }
        metadata
            .directory_picker
            .native
            .validate(&dist, NATIVE, bundle_poll_ms == 0)?;
        metadata
            .directory_picker
            .browse
            .validate(&dist, BROWSE, bundle_poll_ms == 0)?;
        let current = &mut entries[*position];
        if !metadata.directory_picker.native.matches(current)
            && !metadata.directory_picker.browse.matches(current)
        {
            return Err(invalid());
        }
        let selected = match kind {
            "native" => &metadata.directory_picker.native,
            "browse" => &metadata.directory_picker.browse,
            _ => return Err(invalid()),
        };
        current["id"] = selected.id.clone().into();
        current["rev"] = selected.rev.clone().into();
        current["url"] = selected.url.clone().into();
    }
    if !has_hmr && bundle_poll_ms != 0 {
        return Err(invalid());
    }
    let early_scripts = if bundle_poll_ms == 0 {
        Vec::new()
    } else {
        early_bundle_scripts(&html[..start], entries)
    };
    let (bundles, monitor) = client_bundle_revisions::start(root, &graph, bundle_poll_ms)?;
    Ok((
        Document {
            html: html.to_owned(),
            boot: Some(BootGraph {
                range: start..end,
                template: graph,
                has_hmr,
                early_scripts,
            }),
            bundles,
            creators: None,
        },
        monitor,
    ))
}

// The staged loader and runtime scripts read literal attributes before reading the boot graph.
fn early_bundle_scripts(html: &str, entries: &[Value]) -> Vec<(Range<usize>, String)> {
    html.match_indices(EARLY_SCRIPT)
        .filter_map(|(tag, _)| {
            let start = tag + EARLY_SCRIPT.len();
            let end = start + html[start..].find('"')?;
            let entry = entries
                .iter()
                .find(|entry| entry["url"].as_str() == Some(&html[start..end]))?;
            Some((start..end, entry["id"].as_str()?.to_owned()))
        })
        .collect()
}

fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "invalid packaged client surfaces",
    )
}

pub(super) fn revision(bytes: &[u8]) -> String {
    Sha1::digest(bytes)
        .iter()
        .take(6)
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use cap_std::{ambient_authority, fs::Dir};
    use serde_json::json;

    fn select(root: &Path, index: &[u8], kind: &str) -> io::Result<Document> {
        super::select(root, index, kind, 0).map(|(document, _)| document)
    }

    #[test]
    fn generic_frontend_needs_no_directory_manifest() {
        let temp = tempfile::tempdir().unwrap();
        assert_eq!(
            select(temp.path(), b"<main>Hydra</main>", "browse")
                .unwrap()
                .render(None, false, None),
            b"<main>Hydra</main>"
        );
    }

    #[test]
    fn local_clients_mount_the_verified_graph_listener() {
        let temp = tempfile::tempdir().unwrap();
        let dir = Dir::open_ambient_dir(temp.path(), ambient_authority()).unwrap();
        let asset = b"// fixture hmr";
        let rev = revision(asset);
        dir.create_dir_all(format!("plugins/{HMR}")).unwrap();
        dir.write(format!("plugins/{HMR}/client.js"), asset)
            .unwrap();
        let row = json!({"id":HMR,"rev":rev,"url":format!("/plugins/{HMR}/client.js?rev={rev}")});
        let graph = json!({"entries":[{"id":"before"},row,{"id":"after"}],"other":17});
        let html = format!("{MARKER}{graph}</script><body></body>");
        let document = select(temp.path(), html.as_bytes(), "browse").unwrap();
        assert!(document.supports_watch());
        for (dark, expected) in [
            (None, "<body>"),
            (Some(true), r#"<body data-hydra-appearance="dark">"#),
            (Some(false), r#"<body data-hydra-appearance="light">"#),
        ] {
            let page = String::from_utf8(document.render(None, false, dark)).unwrap();
            assert!(page.contains(expected));
        }
        let local = document.graph(None, true).unwrap();
        let remote = document.graph(None, false).unwrap();
        assert_eq!(local["entries"], graph["entries"]);
        assert_eq!(remote["entries"], json!([{"id":"before"},{"id":"after"}]));
        assert_eq!(local["other"], remote["other"]);
        assert_ne!(local["rev"], remote["rev"]);
        dir.write(format!("plugins/{HMR}/client.js"), b"changed")
            .unwrap();
        assert!(select(temp.path(), html.as_bytes(), "browse").is_err());
    }

    #[test]
    fn selection_preserves_other_plugins_and_rejects_changed_alternative() {
        let temp = tempfile::tempdir().unwrap();
        let dist = Dir::open_ambient_dir(temp.path(), ambient_authority()).unwrap();
        let mut manifest = json!({"formatVersion":1,"directoryPicker":{}});
        for (kind, id) in [("native", NATIVE), ("browse", BROWSE)] {
            let content = format!("export const name = {kind:?}");
            let digest: String = Sha1::digest(content.as_bytes())
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect();
            let rev = &digest[..12];
            dist.create_dir_all(format!("plugins/{id}")).unwrap();
            dist.write(format!("plugins/{id}/client.js"), content.as_bytes())
                .unwrap();
            manifest["directoryPicker"][kind] =
                json!({"id":id,"rev":rev,"url":format!("/plugins/{id}/client.js?rev={rev}")});
        }
        dist.write(FILE, serde_json::to_vec(&manifest).unwrap())
            .unwrap();
        let native = manifest["directoryPicker"]["native"].clone();
        let graph =
            json!({"entries":[{"id":"other","config":{"text":"<script>"}},native],"title":"Hydra"});
        let html = format!("<head>{MARKER}{graph}</script></head>");
        let selected = String::from_utf8(
            select(temp.path(), html.as_bytes(), "browse")
                .unwrap()
                .render(None, false, None),
        )
        .unwrap();
        let encoded = selected
            .split_once(MARKER)
            .unwrap()
            .1
            .split_once("</script>")
            .unwrap()
            .0;
        let parsed: Value = serde_json::from_str(encoded).unwrap();
        assert_eq!(parsed["entries"][0], graph["entries"][0]);
        assert_eq!(parsed["entries"][1], manifest["directoryPicker"]["browse"]);
        assert_eq!(parsed["title"], "Hydra");
        assert!(!encoded.contains('<'));
        dist.write(format!("plugins/{BROWSE}/client.js"), b"changed")
            .unwrap();
        assert!(select(temp.path(), html.as_bytes(), "native").is_err());
    }

    #[test]
    fn a_picker_without_its_manifest_fails_before_serving() {
        let temp = tempfile::tempdir().unwrap();
        let graph = json!({"entries":[{"id":NATIVE,"rev":"012345678901","url":"wrong"}]});
        assert!(select(
            temp.path(),
            format!("{MARKER}{graph}</script>").as_bytes(),
            "native"
        )
        .is_err());
    }

    #[test]
    fn malformed_graph_and_nonregular_metadata_are_rejected() {
        let temp = tempfile::tempdir().unwrap();
        for graph in [
            "[]",
            "true",
            "1",
            "\"text\"",
            "null",
            "{}",
            "{\"entries\":false}",
        ] {
            assert!(select(
                temp.path(),
                format!("{MARKER}{graph}</script>").as_bytes(),
                "native"
            )
            .is_err());
        }
        std::fs::create_dir(temp.path().join(FILE)).unwrap();
        assert!(select(temp.path(), b"<main>Hydra</main>", "native").is_err());
    }
}

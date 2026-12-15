//! Local Settings management for Claude and Codex catalogs and their imported bundles.

use cap_std::{ambient_authority, fs::Dir};
use futures_util::{stream, StreamExt};
use hydra_desktop::files::WorkspaceFiles;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    io,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use super::{documents, imported, marketplace_git as git, profile};

const NAMESPACE: &str = "plugin-marketplaces";
const CATALOGS: &[&str] = &[
    ".agents/plugins/marketplace.json",
    ".agents/plugins/api_marketplace.json",
    ".claude-plugin/marketplace.json",
    "marketplace.json",
];

#[derive(Clone, Copy)]
pub(super) enum Operation {
    List,
    Add,
    SetEnabled,
    Remove,
    ImportPlugin,
    RemovePlugin,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct Source {
    source: String,
    #[serde(default)]
    git_ref: String,
    #[serde(default)]
    sparse_paths: Vec<String>,
    #[serde(default = "enabled")]
    enabled: bool,
}

fn enabled() -> bool {
    true
}

fn invalid() -> io::Error {
    documents::invalid("invalid plugin marketplace source or catalog")
}

fn field<'a>(value: &'a Value, key: &str) -> io::Result<&'a str> {
    value[key]
        .as_str()
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .ok_or_else(invalid)
}

fn optional<'a>(value: &'a Value, key: &str) -> io::Result<Option<&'a str>> {
    value.get(key).map(|_| field(value, key)).transpose()
}

impl Source {
    fn normalize(mut self) -> io::Result<Self> {
        let location = self.source.trim();
        self.git_ref = self.git_ref.trim().into();
        self.source = match git::remote(location)? {
            Some(url) => {
                if !self.git_ref.is_empty() {
                    git::validate_ref(&self.git_ref)?;
                }
                if self.sparse_paths.len() > 20 {
                    return Err(invalid());
                }
                for path in &mut self.sparse_paths {
                    *path = git::relative(&path.trim().replace('\\', "/"))?;
                    if path.is_empty() || path.starts_with('-') {
                        return Err(invalid());
                    }
                }
                self.sparse_paths.sort();
                self.sparse_paths.dedup();
                url
            }
            None => {
                if !self.git_ref.is_empty() || !self.sparse_paths.is_empty() {
                    return Err(invalid());
                }
                let path = std::fs::canonicalize(location)?;
                #[cfg(windows)]
                let path = windows_path(path);
                path.to_str().ok_or_else(invalid)?.into()
            }
        };
        if self.source.len() > 2048 {
            return Err(invalid());
        }
        Ok(self)
    }

    async fn open(&self) -> io::Result<Repository> {
        let source = self.clone().normalize()?;
        let checkout = if source.source.starts_with("https://") {
            let mut paths = vec![".agents/plugins".to_string(), ".claude-plugin".to_string()];
            paths.extend(source.sparse_paths);
            let reference = (!source.git_ref.is_empty()).then_some(source.git_ref.as_str());
            Some(git::checkout(&source.source, reference, &paths).await?)
        } else {
            None
        };
        let root = checkout.as_ref().map_or_else(
            || PathBuf::from(source.source),
            |repo| repo.root().to_owned(),
        );
        Ok(Repository { root, checkout })
    }

    async fn names(&self) -> io::Result<Vec<String>> {
        let repository = self.open().await?;
        let entries = repository.catalog().await?.ok_or_else(missing)?;
        Ok(entries
            .into_iter()
            .filter_map(|(name, row)| location(&row).ok().map(|_| name))
            .collect())
    }
}

#[cfg(windows)]
fn windows_path(path: PathBuf) -> PathBuf {
    // Match the drive-letter paths that Node persists with fs.realpath.
    match path.to_str().and_then(|value| value.strip_prefix(r"\\?\")) {
        Some(disk) if disk.as_bytes().get(1) == Some(&b':') => PathBuf::from(disk),
        _ => path,
    }
}

fn missing() -> io::Error {
    io::Error::new(
        io::ErrorKind::NotFound,
        "ENOENT: marketplace.json was not found",
    )
}

struct Repository {
    root: PathBuf,
    checkout: Option<git::Checkout>,
}

impl Repository {
    async fn catalog(&self) -> io::Result<Option<BTreeMap<String, Value>>> {
        let root = self.root.clone();
        blocking(move || read_catalog(&root)).await
    }
}

fn read_catalog(root: &Path) -> io::Result<Option<BTreeMap<String, Value>>> {
    let files = WorkspaceFiles::open(root.to_owned())?;
    let mut entries = BTreeMap::new();
    let mut found = false;
    for path in CATALOGS {
        let Some(file) = files.snapshot(&root.join(path), 1024 * 1024)? else {
            continue;
        };
        found = true;
        let catalog: Value = serde_json::from_slice(&file.bytes).map_err(|_| invalid())?;
        let plugins = catalog["plugins"]
            .as_array()
            .filter(|rows| rows.len() <= 500)
            .ok_or_else(invalid)?;
        for plugin in plugins {
            let name = field(plugin, "name").or_else(|_| field(plugin, "id"))?;
            if name.len() > 100
                || !name.as_bytes()[0].is_ascii_alphanumeric()
                || !name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
            {
                return Err(invalid());
            }
            entries
                .entry(name.to_owned())
                .or_insert_with(|| plugin.clone());
        }
        if entries.len() > 500 {
            return Err(invalid());
        }
    }
    Ok(found.then_some(entries))
}

enum Location {
    Local(String),
    Git {
        url: String,
        path: Option<String>,
        reference: Option<String>,
    },
}

fn location(row: &Value) -> io::Result<Location> {
    let source = &row["source"];
    let kind = source["source"].as_str();
    let local = row["path"]
        .as_str()
        .or_else(|| source.as_str())
        .or_else(|| row["directory"].as_str())
        .or_else(|| match kind {
            Some("local" | "path") => source["path"].as_str(),
            _ => None,
        });
    if let Some(path) = local {
        if path.is_empty() || path.starts_with('/') {
            return Err(invalid());
        }
        return Ok(Location::Local(git::relative(path)?));
    }
    let url = match kind {
        Some("github") => field(source, "repo")?,
        Some("git" | "git-subdir" | "url") | None => field(source, "url")?,
        Some(remote) if remote.starts_with("https://") || remote.contains('/') => remote,
        _ => return Err(invalid()),
    };
    let url = git::remote(url)?.ok_or_else(invalid)?;
    let path = optional(source, "path")?;
    if let Some(path) = path {
        git::relative(path)?;
    } else if kind == Some("git-subdir") {
        return Err(invalid());
    }
    let reference = match optional(source, "sha")? {
        Some(sha) if sha.len() == 40 && sha.bytes().all(|b| b.is_ascii_hexdigit()) => Some(sha),
        Some(_) => return Err(invalid()),
        None => optional(source, "ref")?,
    };
    if let Some(reference) = reference {
        git::validate_ref(reference)?;
    }
    Ok(Location::Git {
        url,
        path: path.map(str::to_string),
        reference: reference.map(str::to_string),
    })
}

async fn import(
    runtime: Arc<imported::Runtime>,
    input: &Value,
    saved: &[Source],
) -> io::Result<()> {
    let source = if let Some(text) = input.as_str() {
        text
    } else {
        field(input, "source")?
    };
    let selector = optional(input, "plugin")?;
    let path = optional(input, "path")?;
    if selector.is_some() && path.is_some() {
        return Err(invalid());
    }
    if let Some(path) = path {
        git::relative(path)?;
    }
    let mut request = Source {
        source: source.into(),
        git_ref: optional(input, "ref")?.unwrap_or_default().into(),
        sparse_paths: Vec::new(),
        enabled: true,
    }
    .normalize()?;
    if let Some(configured) = saved.iter().find(|row| row.source == request.source) {
        if !configured.enabled
            || (!request.git_ref.is_empty() && request.git_ref != configured.git_ref)
        {
            return Err(documents::invalid(
                "the marketplace is disabled or its Git ref changed",
            ));
        }
        request = configured.clone();
    }
    let repo = request.open().await?;
    let catalog = if path.is_none() {
        repo.catalog().await?
    } else {
        None
    };
    let mut expected = None;
    let mut nested = None;
    let mut selected_path = path.map(str::to_owned);
    let mut reference = (!request.git_ref.is_empty()).then_some(request.git_ref.clone());
    let mut origin = None;
    if let Some(entries) = catalog.as_ref() {
        let (key, entry) = match selector {
            Some(name) => entries
                .get_key_value(name)
                .or_else(|| entries.iter().find(|(_, row)| row["id"] == name)),
            None if entries.len() == 1 => entries.first_key_value(),
            None => None,
        }
        .ok_or_else(|| documents::invalid("select a marketplace plugin by name"))?;
        expected = entry["name"].as_str().map(str::to_owned);
        match location(entry)? {
            Location::Local(relative) => selected_path = Some(relative),
            Location::Git {
                url,
                path,
                reference: git_ref,
            } => {
                let relative = path.as_deref().unwrap_or(".");
                nested =
                    Some(git::checkout(&url, git_ref.as_deref(), &[relative.to_owned()]).await?);
                origin = Some((url, entry["id"].as_str().unwrap_or(key)));
                selected_path = path;
                reference = git_ref;
            }
        }
    } else if selector.is_some() {
        return Err(missing());
    }
    let kind = match (repo.checkout.is_some(), catalog.is_some()) {
        (true, true) => "marketplace-git",
        (false, true) => "marketplace-local",
        (true, false) => "git",
        (false, false) => "local",
    };
    let relative = git::relative(selected_path.as_deref().unwrap_or("."))?;
    let root = if let Some(nested) = &nested {
        nested.root().join(relative)
    } else {
        if let Some(checkout) = &repo.checkout {
            checkout.include(&relative).await?;
        }
        repo.root.join(relative)
    };
    let marketplace_ref = (!request.git_ref.is_empty()).then_some(request.git_ref.as_str());
    let descriptor_path = if origin.is_some() {
        selected_path.as_deref()
    } else {
        path
    };
    // The shared registry hashes sorted JSON keys, including absent selector fields as null.
    let identity = if let Some((url, name)) = origin {
        json!({"kind":kind,"marketplace":request.source,"marketplaceRef":marketplace_ref,
            "plugin":name,"source":url,"path":descriptor_path,"ref":reference})
    } else {
        let mut value = json!({"kind":kind,"source":request.source,"plugin":selector,"path":path});
        if repo.checkout.is_some() {
            value["ref"] = json!(marketplace_ref);
        }
        value
    };
    let ordered: BTreeMap<_, _> = identity.as_object().unwrap().iter().collect();
    let digest = imported::hex(&Sha256::digest(serde_json::to_vec(&ordered)?));
    let mut descriptor = json!({"kind":kind,"source":request.source,"sourceId":&digest[..16]});
    if catalog.is_some() {
        descriptor["marketplace"] = json!(request.source);
    }
    if let Some(path) = descriptor_path {
        descriptor["path"] = json!(path);
    }
    if let Some(reference) = reference {
        descriptor["ref"] = json!(reference);
    }
    blocking(move || {
        let _keep_checkouts = (repo, nested);
        runtime
            .install(&root, descriptor, expected.as_deref())
            .map(|_| ())
    })
    .await
}

fn section(text: &str) -> io::Result<Map<String, Value>> {
    let root = profile::parse_yaml(text)?;
    match root.get(NAMESPACE) {
        None if root.is_null() || root.is_object() => Ok(Map::new()),
        Some(Value::Object(section)) => Ok(section.clone()),
        _ => Err(invalid()),
    }
}

fn sources(section: &Map<String, Value>) -> io::Result<Vec<Source>> {
    let Some(value) = section.get("sources") else {
        return Ok(Vec::new());
    };
    let rows: Vec<Source> = serde_json::from_value(value.clone()).map_err(|_| invalid())?;
    if rows.len() > 20
        || rows
            .iter()
            .any(|row| row.source.is_empty() || row.source.len() > 2048)
    {
        return Err(invalid());
    }
    Ok(rows)
}

enum Change {
    Add(Source),
    Cascade(String, Option<bool>),
}

fn settings(
    profile: &Path,
    runtime: &imported::Runtime,
    change: Option<Change>,
) -> io::Result<Vec<Source>> {
    let dir = Dir::open_ambient_dir(profile, ambient_authority())?;
    let _lock = change
        .as_ref()
        .map(|_| documents::lock(&dir, profile::FILE, Duration::from_secs(2)))
        .transpose()?;
    let text = documents::read(&dir, profile::FILE, false)?;
    let prior = section(&text)?;
    let mut rows = sources(&prior)?;
    let cascade = match change {
        None => return Ok(rows),
        Some(Change::Add(mut source)) => {
            if let Some(saved) = rows.iter_mut().find(|row| row.source == source.source) {
                source.enabled = saved.enabled;
                *saved = source;
            } else {
                if rows.len() >= 20 {
                    return Err(documents::invalid(
                        "at most 20 marketplaces can be configured",
                    ));
                }
                source.enabled = true;
                rows.push(source);
            }
            None
        }
        Some(Change::Cascade(source, enabled)) => {
            let index = rows
                .iter()
                .position(|row| row.source == source)
                .ok_or_else(invalid)?;
            if let Some(enabled) = enabled {
                rows[index].enabled = enabled;
            } else {
                rows.remove(index);
            }
            Some((source, enabled))
        }
    };
    let mut next = prior.clone();
    next.insert("sources".into(), json!(rows));
    let rendered = profile::render(&text, NAMESPACE, &prior, &next)?;
    if section(&rendered)? != next {
        return Err(documents::invalid(
            "marketplace settings failed round-trip validation",
        ));
    }
    if let Some((source, enabled)) = cascade {
        runtime.cascade(&source, enabled)?;
    }
    documents::publish(&dir, profile::FILE, rendered.as_bytes())?;
    Ok(rows)
}

async fn blocking<T: Send + 'static>(
    run: impl FnOnce() -> io::Result<T> + Send + 'static,
) -> io::Result<T> {
    tokio::task::spawn_blocking(run)
        .await
        .map_err(io::Error::other)?
}

async fn snapshot(rows: Vec<Source>, loaded: Option<(String, Vec<String>)>) -> Value {
    let marketplaces = stream::iter(rows).map(|row| {
        let cached = loaded.as_ref().filter(|(name, _)| *name == row.source).map(|(_, names)| names.clone());
        async move {
            let mut view = json!({"source":row.source,"sparsePaths":row.sparse_paths,"enabled":row.enabled});
            if !row.git_ref.is_empty() {
                view["gitRef"] = json!(row.git_ref);
            }
            let names = match cached {
                Some(names) => Ok(names),
                None => row.names().await,
            };
            match names {
                Ok(names) => {
                    view["status"] = json!("ready");
                    view["pluginNames"] = json!(names);
                }
                Err(_) => view["status"] = json!("unavailable"),
            }
            view
        }
    }).buffered(3).collect::<Vec<_>>().await;
    json!({"marketplaces":marketplaces})
}

/// Network reads finish outside the document lock. Import and removal return the refreshed plugin inventory through Chat.
pub(super) async fn execute(
    profile: PathBuf,
    runtime: Arc<imported::Runtime>,
    operation: Operation,
    args: Value,
) -> io::Result<Value> {
    let mut loaded = None;
    let change = match operation {
        Operation::List => None,
        Operation::Add => {
            let source = serde_json::from_value::<Source>(args["request"].clone())
                .map_err(|_| invalid())?
                .normalize()?;
            loaded = Some((source.source.clone(), source.names().await?));
            Some(Change::Add(source))
        }
        Operation::SetEnabled => {
            let request = &args["request"];
            Some(Change::Cascade(
                field(request, "source")?.into(),
                Some(request["enabled"].as_bool().ok_or_else(invalid)?),
            ))
        }
        Operation::Remove => Some(Change::Cascade(field(&args, "source")?.into(), None)),
        Operation::ImportPlugin => {
            let reader = runtime.clone();
            let saved = blocking(move || settings(&profile, &reader, None)).await?;
            import(runtime, &args["source"], &saved).await?;
            return Ok(Value::Null);
        }
        Operation::RemovePlugin => {
            blocking(move || runtime.remove(field(&args, "identityOrName")?)).await?;
            return Ok(Value::Null);
        }
    };
    let rows = blocking(move || settings(&profile, &runtime, change)).await?;
    Ok(snapshot(rows, loaded).await)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marketplace_git_entry_uses_exact_sha_and_rejects_unsafe_sources() {
        let sha = "1".repeat(40);
        let Location::Git {
            url,
            path,
            reference,
        } = location(&json!({"source":{
            "source":"github","repo":"owner/name","sha":sha,"ref":"main","path":"plugins/one"
        }}))
        .unwrap()
        else {
            panic!("expected Git")
        };
        assert_eq!(url, "https://github.com/owner/name.git");
        assert_eq!(path.as_deref(), Some("plugins/one"));
        assert_eq!(reference, Some(sha));
        for source in [
            json!({"source":"command","command":"example"}),
            json!({"source":"url","url":"file:///tmp/not-remote"}),
            json!({"source":"git-subdir","url":"https://example.test/a.git","path":"../outside"}),
            json!({"source":"github","repo":"owner/name","sha":"main"}),
            json!({"source":"path","path":"/"}),
            json!("C:\\outside"),
        ] {
            assert!(location(&json!({"source":source})).is_err());
        }
    }

    #[test]
    fn marketplace_catalog_rejects_malformed_oversized_and_linked_documents() {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("marketplace.json");
        for data in [
            json!({}),
            json!({"plugins":[{}]}),
            json!({"plugins":vec![json!({"name":"a"});501]}),
        ] {
            std::fs::write(&file, data.to_string()).unwrap();
            assert!(read_catalog(root.path()).is_err());
        }
        std::fs::write(&file, vec![b' '; 1024 * 1024 + 1]).unwrap();
        assert!(read_catalog(root.path()).is_err());
        std::fs::write(&file, r#"{"plugins":[]}"#).unwrap();
        std::fs::hard_link(&file, root.path().join("link")).unwrap();
        assert!(read_catalog(root.path()).is_err());
    }
}

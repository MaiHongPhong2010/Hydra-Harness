//! Fixed-root, bounded authored preset discovery and atomic whole-directory copies.

use super::super::documents;
use super::{metadata, parsed, valid_id, Catalog, Entry, Error, Metadata, Resolved};
use cap_std::fs::Dir;
use hydra_desktop::files::WorkspaceFiles;
use serde_json::json;
use std::{
    io,
    path::{Path, PathBuf},
    time::Duration,
};
use yaml_rust2::Yaml;

const COMPOSITION: &str = "agent.cordis.yml";
const METADATA: &str = "preset.yml";
const MAX_DOCUMENT: usize = 1024 * 1024;
const MAX_FILE: usize = 8 * 1024 * 1024;
const MAX_TREE: usize = 64 * 1024 * 1024;
const MAX_ENTRIES: usize = 4096;

pub(super) fn unavailable(id: &str) -> Error {
    Error::new(
        "internal",
        id,
        "The Agent preset document or directory is unavailable or unsafe.",
    )
}
fn readonly(id: &str) -> Error {
    Error::new(
        "agent-preset-read-only",
        id,
        "This preset is not owned by the selected writable preset root.",
    )
}
fn occupied(id: &str) -> Error {
    Error::new(
        "agent-preset-invalid",
        id,
        "The Agent preset id is already occupied; copying never overwrites an existing preset.",
    )
}
fn root_path(base: &Path, project: bool) -> PathBuf {
    if project {
        base.join(".hydra/agent-presets")
    } else {
        base.join(".agent-presets")
    }
}

fn root(base: &Path, project: bool, create: bool) -> io::Result<(WorkspaceFiles, PathBuf, Dir)> {
    let files = WorkspaceFiles::open(base.to_path_buf())?;
    if project {
        files.open_private_directory(&base.join(".hydra"), create)?;
    }
    let path = root_path(base, project);
    let directory = files.open_private_directory(&path, create)?;
    Ok((files, path, directory))
}

pub(super) fn scan(base: &Path, project: bool) -> Result<Vec<Entry>, Error> {
    let (files, path, directory) = match root(base, project, false) {
        Ok(root) => root,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(_) => return Err(unavailable("")),
    };
    let mut found = Vec::new();
    let mut document_bytes = 0usize;
    for child in directory.entries().map_err(|_| unavailable(""))? {
        let child = child.map_err(|_| unavailable(""))?;
        let Some(id) = child.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if !valid_id(&id) || !child.file_type().map_err(|_| unavailable(&id))?.is_dir() {
            continue;
        }
        if found.len() >= MAX_ENTRIES {
            return Err(unavailable(""));
        }
        let directory = path.join(&id);
        let document = files.snapshot(&directory.join(COMPOSITION), MAX_DOCUMENT);
        let (content,mode,broken)=match document {
            Ok(Some(document))=>{
                document_bytes += document.bytes.len();
                if document_bytes > MAX_TREE { return Err(unavailable("")); }
                let content=String::from_utf8_lossy(&document.bytes).into_owned();
                match parsed(&content) {
                    Some(Yaml::Array(_))=>(Some(content),None,None),
                    _=>(Some(content),None,Some("The native composition must be a YAML list of plugin rows.".into())),
                }
            },
            Ok(None)=>(None,None,Some("The composition file agent.cordis.yml is missing; restore it or delete this preset directory.".into())),
            Err(_)=>(None,None,Some("The composition file agent.cordis.yml cannot be safely read.".into())),
        };
        let metadata = files
            .snapshot(&directory.join(METADATA), MAX_DOCUMENT)
            .ok()
            .flatten()
            .map(|document| metadata(&String::from_utf8_lossy(&document.bytes)))
            .unwrap_or_default();
        found.push(Entry {
            id,
            directory: Some(directory),
            metadata,
            content,
            mode,
            broken,
        });
    }
    found.sort_by(|a, b| {
        a.metadata
            .order
            .unwrap_or(f64::INFINITY)
            .total_cmp(&b.metadata.order.unwrap_or(f64::INFINITY))
            .then_with(|| a.id.cmp(&b.id))
    });
    Ok(found)
}

struct StoredFile {
    path: PathBuf,
    bytes: Vec<u8>,
    executable: bool,
}
#[derive(Default)]
struct Tree {
    directories: Vec<PathBuf>,
    files: Vec<StoredFile>,
    bytes: usize,
    entries: usize,
}
impl Tree {
    fn read(source: &Path) -> io::Result<Self> {
        let files = WorkspaceFiles::open(source.to_owned())?;
        let mut tree = Self::default();
        tree.walk(&files, Path::new(""), 0)?;
        Ok(tree)
    }
    fn walk(&mut self, files: &WorkspaceFiles, relative: &Path, depth: usize) -> io::Result<()> {
        if depth > 64 {
            return Err(io::Error::other("preset tree is too deep"));
        }
        let directory = files.open_private_directory(&files.root.join(relative), false)?;
        let mut children = Vec::new();
        for child in directory.entries()? {
            if children.len() + self.entries >= MAX_ENTRIES {
                return Err(io::Error::other("preset tree has too many entries"));
            }
            children.push(child?);
        }
        children.sort_by_key(|entry| entry.file_name());
        for child in children {
            self.entries += 1;
            if self.entries > MAX_ENTRIES {
                return Err(io::Error::other("preset tree has too many entries"));
            }
            let path = relative.join(child.file_name());
            let kind = child.file_type()?;
            if kind.is_dir() {
                self.directories.push(path.clone());
                self.walk(files, &path, depth + 1)?;
            } else if kind.is_file() {
                let snapshot = files
                    .snapshot(&files.root.join(&path), MAX_FILE)?
                    .ok_or_else(|| io::Error::other("preset file disappeared"))?;
                self.bytes = self
                    .bytes
                    .checked_add(snapshot.bytes.len())
                    .ok_or_else(|| io::Error::other("preset tree exceeds byte limit"))?;
                if self.bytes > MAX_TREE {
                    return Err(io::Error::other("preset tree exceeds byte limit"));
                }
                self.files.push(StoredFile {
                    path,
                    bytes: snapshot.bytes,
                    executable: snapshot.executable,
                });
            } else {
                return Err(io::Error::other(
                    "preset trees cannot contain links or special files",
                ));
            }
        }
        Ok(())
    }
    fn metadata(&mut self, name: Option<&str>, metadata: &Metadata) -> io::Result<()> {
        let mut rendered = serde_json::Map::new();
        if let Some(name) = name.map(str::trim).filter(|name| !name.is_empty()) {
            rendered.insert("name".into(), json!(name));
        }
        if let Some(description) = &metadata.description {
            rendered.insert("description".into(), json!(description));
        }
        self.files.retain(|file| file.path != Path::new(METADATA));
        if !rendered.is_empty() {
            let bytes = serde_json::to_vec_pretty(&rendered)?;
            if bytes.len() > MAX_DOCUMENT {
                return Err(io::Error::other("preset metadata is too large"));
            }
            self.files.push(StoredFile {
                path: METADATA.into(),
                bytes,
                executable: false,
            });
        }
        Ok(())
    }
    fn write(&self, files: &WorkspaceFiles, path: &Path) -> io::Result<()> {
        for directory in &self.directories {
            files.open_private_directory(&path.join(directory), true)?;
        }
        for file in &self.files {
            let target = path.join(&file.path);
            files.restore(&target, None, Some(&file.bytes))?;
            #[cfg(unix)]
            {
                use cap_std::fs::PermissionsExt;
                let directory = files
                    .open_private_directory(target.parent().expect("preset file parent"), false)?;
                directory.set_permissions(
                    target.file_name().expect("preset file name"),
                    cap_std::fs::Permissions::from_mode(if file.executable {
                        0o700
                    } else {
                        0o600
                    }),
                )?;
            }
            #[cfg(not(unix))]
            let _ = file.executable;
        }
        Ok(())
    }
}

pub(super) fn copy(
    catalog: &Catalog,
    from: &str,
    id: &str,
    name: Option<&str>,
    composition: Option<&str>,
) -> Result<(), Error> {
    if !valid_id(id) {
        return Err(Error::new(
            "agent-preset-invalid",
            id,
            "Agent preset ids must match ^[a-z0-9][a-z0-9-]*$ and fit within 128 bytes.",
        ));
    }
    let (base, project) = catalog.owner().map_err(|_| readonly(id))?;
    let (files, path, directory) = root(base, project, true).map_err(|_| unavailable(id))?;
    let _lock = documents::lock(&directory, "authoring", Duration::from_secs(30))
        .map_err(|_| unavailable(id))?;
    let latest = catalog.refresh()?;
    if latest.entries.iter().any(|entry| entry.id == id) {
        return Err(occupied(id));
    }
    match directory.symlink_metadata(id) {
        Ok(_) => return Err(occupied(id)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(_) => return Err(unavailable(id)),
    }
    let source = latest.entry(from)?;
    if let Some(content) = composition {
        if content.len() > MAX_DOCUMENT {
            return Err(Error::new(
                "agent-preset-invalid",
                id,
                "The edited composition exceeds the 1 MiB document limit.",
            ));
        }
        let environment = latest.environment.as_deref().ok_or_else(|| {
            Error::new(
                "agent-preset-invalid",
                id,
                "agent-composition-environment-required",
            )
        })?;
        Resolved::compile(id, content.into(), false, environment)?;
    }
    let mut tree = if let Some(source) = &source.directory {
        Tree::read(source).map_err(|_| unavailable(from))?
    } else {
        Tree {
            files: vec![StoredFile {
                path: COMPOSITION.into(),
                bytes: source
                    .content
                    .as_ref()
                    .ok_or_else(|| unavailable(from))?
                    .as_bytes()
                    .to_vec(),
                executable: false,
            }],
            ..Tree::default()
        }
    };
    if let Some(content) = composition {
        let previous = tree
            .files
            .iter()
            .find(|file| file.path == Path::new(COMPOSITION))
            .map_or(0, |file| file.bytes.len());
        let updated = tree
            .bytes
            .saturating_sub(previous)
            .saturating_add(content.len());
        if updated > MAX_TREE {
            return Err(unavailable(id));
        }
        tree.files
            .retain(|file| file.path != Path::new(COMPOSITION));
        tree.files.push(StoredFile {
            path: COMPOSITION.into(),
            bytes: content.as_bytes().to_vec(),
            executable: false,
        });
        tree.bytes = updated;
    }
    tree.metadata(name, &source.metadata)
        .map_err(|_| unavailable(id))?;
    let staging = path.join(format!(".copy-{}", uuid::Uuid::new_v4()));
    let stage_name = staging.file_name().expect("private staging name");
    #[cfg(unix)]
    let options = {
        use cap_std::fs::DirBuilderExt;
        let mut options = cap_std::fs::DirBuilder::new();
        options.mode(0o700);
        options
    };
    #[cfg(not(unix))]
    let options = cap_std::fs::DirBuilder::new();
    directory
        .create_dir_with(stage_name, &options)
        .map_err(|_| unavailable(id))?;
    let result = tree
        .write(&files, &staging)
        .and_then(|()| files.rename(&staging, id).map(|_| ()));
    if result.is_err() {
        if files.delete(&staging).is_err() {
            return Err(Error::new(
                "internal",
                id,
                "The preset copy failed and its private staging directory could not be removed.",
            ));
        }
        return Err(unavailable(id));
    }
    Ok(())
}

pub(super) fn authoring_directory(catalog: &Catalog, id: &str) -> Result<PathBuf, Error> {
    let (base, project) = catalog.owner().map_err(|_| readonly(id))?;
    let latest = catalog.refresh()?;
    let entry = latest.entry(id)?;
    let expected = root_path(base, project).join(id);
    if entry.directory.as_ref() != Some(&expected) {
        return Err(readonly(id));
    }
    let (files, _, _) = root(base, project, false).map_err(|_| unavailable(id))?;
    files
        .open_private_directory(&expected, false)
        .map_err(|_| readonly(id))?;
    // A missing composition is still an owned broken preset, but a linked one grants no editor path.
    match files.read_confined_prefix(&expected.join(COMPOSITION), 0) {
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(_) => return Err(readonly(id)),
    }
    Ok(expected)
}

pub(super) fn remove(catalog: &Catalog, id: &str) -> Result<(), Error> {
    let (base, project) = catalog.owner().map_err(|_| readonly(id))?;
    authoring_directory(catalog, id)?;
    let (files, _, directory) = root(base, project, false).map_err(|_| unavailable(id))?;
    let _lock = documents::lock(&directory, "authoring", Duration::from_secs(30))
        .map_err(|_| unavailable(id))?;
    let path = authoring_directory(catalog, id)?;
    files.delete(&path).map_err(|_| unavailable(id))
}

#[cfg(test)]
mod tests {
    use super::super::super::{composition_runtime::Environment, native_plugins, profile};
    use super::*;
    use std::sync::Arc;

    fn environment(home: &Path) -> Arc<Environment> {
        let settings =
            profile::Settings::open(home, profile::Selection::new("fixture", "model")).unwrap();
        let native = native_plugins::Registry::open(&settings).unwrap();
        Arc::new(Environment::builtin(&settings.snapshot(), &native, true).unwrap())
    }

    fn catalog(home: &Path) -> Catalog {
        Catalog::open(home, None, true)
            .unwrap()
            .with_environment(environment(home))
    }

    #[test]
    fn copies_keep_all_assets_and_description_but_replace_name_and_order() {
        let home = tempfile::tempdir().unwrap();
        let catalog = catalog(home.path());
        catalog.copy("code", "first", Some("First copy")).unwrap();
        let source = home.path().join(".agent-presets/first");
        std::fs::create_dir(source.join("skills")).unwrap();
        std::fs::write(source.join("skills/guide.md"), b"asset bytes\r\n").unwrap();
        std::fs::write(
            source.join(METADATA),
            "name: Source name\ndescription: Keep description\norder: -10\n",
        )
        .unwrap();
        catalog.copy("first", "second", None).unwrap();
        let copied = home.path().join(".agent-presets/second");
        assert_eq!(
            std::fs::read(copied.join("skills/guide.md")).unwrap(),
            b"asset bytes\r\n"
        );
        let read = Catalog::open(home.path(), None, true)
            .unwrap()
            .read("second")
            .unwrap();
        assert!(read.get("name").is_none());
        assert_eq!(read["description"], "Keep description");
        assert_eq!(
            read["content"],
            environment(home.path()).builtin_document(super::super::Mode::Code)
        );
        assert!(catalog.copy("code", "second", None).is_err());
    }

    #[test]
    fn edited_copies_validate_before_publish_and_preserve_source_assets() {
        let home = tempfile::tempdir().unwrap();
        let catalog = catalog(home.path());
        catalog.copy("code", "source", Some("Source")).unwrap();
        let source = home.path().join(".agent-presets/source");
        let original = std::fs::read(source.join(COMPOSITION)).unwrap();
        std::fs::write(source.join("guide.md"), b"Keep the guide.").unwrap();
        let content =
            "- name: '@hydraharness/harness-agent-tool-presentation'\n  config: {mode: native}\n";
        catalog
            .copy_edited("source", "edited", Some("Edited"), content)
            .unwrap();
        let copied = home.path().join(".agent-presets/edited");
        assert_eq!(
            std::fs::read_to_string(copied.join(COMPOSITION)).unwrap(),
            content
        );
        assert_eq!(
            std::fs::read(copied.join("guide.md")).unwrap(),
            b"Keep the guide."
        );
        assert_eq!(std::fs::read(source.join(COMPOSITION)).unwrap(), original);
        let selected = catalog.refresh().unwrap().resolve("edited").unwrap();
        assert!(!selected.builtin);
        assert!(selected.plan.tools.is_empty());
        assert_eq!(
            catalog.refresh().unwrap().read("edited").unwrap()["name"],
            "Edited"
        );
        assert!(catalog
            .copy_edited("source", "edited", None, content)
            .is_err());

        let oversized = " ".repeat(MAX_DOCUMENT + 1);
        for invalid in ["", "[", "- name: arbitrary-plugin\n", oversized.as_str()] {
            let error = catalog
                .copy_edited("source", "invalid", None, invalid)
                .unwrap_err();
            assert_eq!(error.code, "agent-preset-invalid", "{error}");
            assert!(!home.path().join(".agent-presets/invalid").exists());
        }
        assert!(std::fs::read_dir(home.path().join(".agent-presets"))
            .unwrap()
            .all(|entry| !entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with('.')));
    }

    #[test]
    fn edited_copies_require_authoring_trust_and_the_bound_compiler() {
        let home = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        let content =
            "- name: '@hydraharness/harness-agent-tool-presentation'\n  config: {mode: native}\n";
        let unbound = Catalog::open(home.path(), None, true).unwrap();
        assert!(unbound
            .copy_edited("code", "unbound", None, content)
            .is_err());
        let untrusted = Catalog::open(home.path(), Some(workspace.path()), false)
            .unwrap()
            .with_environment(environment(home.path()));
        assert_eq!(untrusted.read("standard").unwrap()["canEditCopy"], false);
        assert_eq!(
            untrusted
                .copy_edited("standard", "untrusted", None, content)
                .unwrap_err()
                .code,
            "agent-preset-read-only"
        );
        assert!(!workspace.path().join(".hydra/agent-presets").exists());
        let trusted = Catalog::open(home.path(), Some(workspace.path()), true)
            .unwrap()
            .with_environment(environment(home.path()));
        assert_eq!(trusted.read("standard").unwrap()["canEditCopy"], true);
        trusted
            .copy_edited("standard", "trusted", None, content)
            .unwrap();
        assert!(workspace
            .path()
            .join(".hydra/agent-presets/trusted/agent.cordis.yml")
            .is_file());
        assert!(!home.path().join(".agent-presets/trusted").exists());
    }

    #[test]
    fn copied_generation_survives_delete_and_broken_compositions_remain_visible() {
        let home = tempfile::tempdir().unwrap();
        let catalog = catalog(home.path());
        catalog.copy("code", "chosen", None).unwrap();
        let catalog = catalog.refresh().unwrap();
        let selected = catalog.resolve("chosen").unwrap();
        std::fs::write(
            home.path().join(".agent-presets/chosen/agent.cordis.yml"),
            "- name: arbitrary-plugin\n",
        )
        .unwrap();
        let catalog = catalog.refresh().unwrap();
        assert!(catalog.resolve("chosen").is_err());
        assert_eq!(
            catalog.read("chosen").unwrap()["content"],
            "- name: arbitrary-plugin\n"
        );
        assert!(catalog.list("standard", false)["presets"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["id"] == "chosen" && entry.get("broken").is_some()));
        catalog.remove("chosen").unwrap();
        assert_eq!(selected.id, "chosen");
        assert!(selected.plan.presentation == super::super::Mode::Code);
        let refreshed = selected.refresh(&environment(home.path())).unwrap();
        assert_eq!(&*refreshed.content, &*selected.content);
        assert_eq!(refreshed.revision, selected.revision);
        assert_eq!(refreshed.plan.tools.len(), selected.plan.tools.len());
        assert!(!home.path().join(".agent-presets/chosen").exists());
        assert!(catalog.remove("standard").is_err());
    }

    #[test]
    fn authored_copy_refuses_linked_assets_without_leaking_or_leaving_a_partial_target() {
        let home = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let catalog = catalog(home.path());
        catalog.copy("standard", "source", None).unwrap();
        let secret = outside.path().join("hidden");
        std::fs::write(&secret, b"PRIVATE_PRESET_ASSET").unwrap();
        std::fs::hard_link(&secret, home.path().join(".agent-presets/source/asset")).unwrap();
        let error = catalog.copy("source", "destination", None).unwrap_err();
        assert!(!error.to_string().contains("PRIVATE_PRESET_ASSET"));
        assert!(!home.path().join(".agent-presets/destination").exists());
        assert_eq!(std::fs::read(&secret).unwrap(), b"PRIVATE_PRESET_ASSET");
    }

    #[test]
    fn independent_writers_never_overwrite_the_same_preset_slot() {
        let home = tempfile::tempdir().unwrap();
        let roots = [home.path().to_owned(), home.path().to_owned()];
        let writers =
            roots.map(|home| std::thread::spawn(move || catalog(&home).copy("code", "race", None)));
        let results = writers.map(|writer| writer.join().unwrap());
        assert_eq!(results.iter().filter(|result| result.is_ok()).count(), 1);
        assert_eq!(
            results
                .iter()
                .filter(|result| result
                    .as_ref()
                    .is_err_and(|error| error.code == "agent-preset-invalid"))
                .count(),
            1
        );
        let catalog = catalog(home.path());
        assert!(catalog.resolve("race").unwrap().plan.presentation == super::super::Mode::Code);
        assert!(std::fs::read_dir(home.path().join(".agent-presets"))
            .unwrap()
            .all(|entry| !entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with('.')));
    }

    #[test]
    fn authored_presentation_does_not_inherit_builtin_tools_or_resolve_without_environment() {
        let home = tempfile::tempdir().unwrap();
        let source = home.path().join(".agent-presets/minimal");
        std::fs::create_dir_all(&source).unwrap();
        let document =
            "- name: '@hydraharness/harness-agent-tool-presentation'\n  config: {mode: native}\n";
        std::fs::write(source.join(COMPOSITION), document).unwrap();
        let unbound = Catalog::open(home.path(), None, true).unwrap();
        assert_eq!(unbound.read("minimal").unwrap()["content"], document);
        assert!(unbound.resolve("minimal").is_err());
        let bound = unbound.with_environment(environment(home.path()));
        let selected = bound.resolve("minimal").unwrap();
        assert!(selected.plan.tools.is_empty());
        assert!(!selected.builtin);
        bound.copy("minimal", "copy", None).unwrap();
        assert_eq!(
            std::fs::read_to_string(source.join(COMPOSITION)).unwrap(),
            document
        );
        assert_eq!(
            std::fs::read_to_string(home.path().join(".agent-presets/copy/agent.cordis.yml"))
                .unwrap(),
            document
        );
        bound.remove("minimal").unwrap();
        let builtin = bound.refresh().unwrap().resolve("minimal").unwrap();
        assert!(builtin.builtin);
        assert!(builtin.plan.persistent_shell.is_some());
    }
}

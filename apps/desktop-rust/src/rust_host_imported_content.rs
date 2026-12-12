//! Discover imported skill and command documents without executing bundle code.

use hydra_desktop_rust::files::WorkspaceFiles;
use serde_json::{json, Map, Value};
use std::{
    collections::BTreeSet,
    fs, io,
    path::{Path, PathBuf},
};

use super::{
    attachments,
    imported::{inside, paths},
    profile::parse_yaml,
    skills,
};

const MAX_FILE: usize = 8 * 1024 * 1024;
const MAX_METADATA: usize = 256 * 1024;

pub(super) struct Content {
    pub skills: Vec<skills::Imported>,
    pub commands: Vec<Command>,
    pub agent_metadata: Option<Value>,
}

#[derive(Clone)]
pub(super) struct Command {
    pub name: String,
    description: String,
    root: PathBuf,
    file: PathBuf,
    hint: Option<String>,
}

impl Command {
    pub fn descriptor(&self) -> Value {
        json!({"name":self.name,"description":self.description,"input":{"hint":self.hint.as_deref().unwrap_or("[arguments]")}})
    }

    pub fn render(&self, raw: &str) -> io::Result<String> {
        let files = WorkspaceFiles::open(self.root.clone())?;
        let (_, prompt, _) = command_document(&files, &self.file)?;
        let raw = raw.trim();
        let replaced = replace(&replace(&prompt, "{{args}}", raw)?, "$ARGUMENTS", raw)?;
        let positional: Vec<_> = raw.split_whitespace().collect();
        let mut output = String::new();
        let mut rest = replaced.as_str();
        while let Some(offset) = rest.find('$') {
            append(&mut output, &rest[..offset])?;
            rest = &rest[offset..];
            let end = 1 + rest.as_bytes()[1..]
                .iter()
                .take_while(|byte| byte.is_ascii_digit())
                .count();
            let boundary = rest
                .as_bytes()
                .get(end)
                .is_none_or(|byte| !byte.is_ascii_alphanumeric() && *byte != b'_');
            if end > 1 && boundary {
                let value = rest[1..end]
                    .parse::<usize>()
                    .ok()
                    .and_then(|index| index.checked_sub(1))
                    .and_then(|index| positional.get(index))
                    .copied()
                    .unwrap_or("");
                append(&mut output, value)?;
                rest = &rest[end..];
            } else {
                append(&mut output, "$")?;
                rest = &rest[1..];
            }
        }
        append(&mut output, rest)?;
        if output.trim().is_empty() {
            return Err(invalid());
        }
        Ok(output)
    }
}

fn replace(text: &str, token: &str, value: &str) -> io::Result<String> {
    let count = text.matches(token).count();
    let length = text
        .len()
        .checked_sub(count * token.len())
        .and_then(|length| {
            count
                .checked_mul(value.len())
                .and_then(|extra| length.checked_add(extra))
        })
        .ok_or_else(invalid)?;
    if length > attachments::MAX_TEXT_BODY {
        return Err(invalid());
    }
    Ok(text.replace(token, value))
}

fn append(output: &mut String, value: &str) -> io::Result<()> {
    if output.len().saturating_add(value.len()) > attachments::MAX_TEXT_BODY {
        return Err(invalid());
    }
    output.push_str(value);
    Ok(())
}

pub(super) fn discover(
    files: &WorkspaceFiles,
    root: &Path,
    manifest: &Value,
    portable: bool,
    claude: bool,
) -> io::Result<Content> {
    let agent_metadata = metadata(files, root)?;
    let implicit = agent_metadata
        .as_ref()
        .is_none_or(|value| value["allowImplicitInvocation"] != false);
    let mut locations = manifest
        .get("skills")
        .map(paths)
        .transpose()?
        .unwrap_or_default();
    if locations.is_empty() {
        if root.join("skills").exists() {
            locations.push("skills".into())
        } else if claude && root.join("SKILL.md").exists() {
            locations.push("SKILL.md".into())
        }
    }
    let mut found = Vec::new();
    let mut names = BTreeSet::new();
    for relative in locations {
        let path = inside(root, &relative)?;
        let info = match fs::symlink_metadata(&path) {
            Ok(info) => info,
            Err(error)
                if portable
                    && relative == "./skills"
                    && error.kind() == io::ErrorKind::NotFound =>
            {
                continue
            }
            Err(error) => return Err(error),
        };
        let candidates = if info.is_dir() {
            files
                .list(&path)?
                .into_iter()
                .filter(|entry| entry.directory)
                .map(|entry| entry.path.join("SKILL.md"))
                .collect()
        } else {
            vec![path]
        };
        for path in candidates {
            if path.file_name().is_none_or(|name| name != "SKILL.md") {
                continue;
            }
            let Some(bytes) = read(files, &path, MAX_FILE)? else {
                continue;
            };
            let own = metadata(files, path.parent().ok_or_else(invalid)?)?;
            let allowed = implicit
                && own
                    .as_ref()
                    .is_none_or(|value| value["allowImplicitInvocation"] != false);
            let skill = skills::Imported::read(root, path, &bytes, allowed)?;
            if !names.insert(skill.name().to_owned()) {
                return Err(invalid());
            }
            found.push(skill);
        }
    }
    found.sort_by(|left, right| left.name().cmp(right.name()));
    Ok(Content {
        skills: found,
        commands: commands(files, root)?,
        agent_metadata,
    })
}

fn commands(files: &WorkspaceFiles, root: &Path) -> io::Result<Vec<Command>> {
    let directory = root.join("commands");
    if !directory.exists() {
        return Ok(Vec::new());
    }
    let mut entries = files.list(&directory)?;
    entries.sort_by(|left, right| left.path.cmp(&right.path));
    let toml: BTreeSet<_> = entries
        .iter()
        .filter(|entry| {
            !entry.directory
                && entry
                    .path
                    .extension()
                    .is_some_and(|extension| extension == "toml")
        })
        .filter_map(|entry| entry.path.file_stem().map(|name| name.to_owned()))
        .collect();
    let mut result = Vec::new();
    for entry in entries.into_iter().filter(|entry| !entry.directory) {
        let extension = entry
            .path
            .extension()
            .and_then(|extension| extension.to_str())
            .unwrap_or("");
        if !matches!(extension, "toml" | "md")
            || (extension == "md"
                && entry
                    .path
                    .file_stem()
                    .is_some_and(|name| toml.contains(name)))
        {
            continue;
        }
        let name = entry
            .path
            .file_stem()
            .and_then(|name| name.to_str())
            .filter(|name| skills::valid_name(name) && name.as_bytes()[0].is_ascii_lowercase())
            .ok_or_else(invalid)?;
        let (description, _, hint) = command_document(files, &entry.path)?;
        result.push(Command {
            name: name.into(),
            description,
            root: root.into(),
            file: entry.path,
            hint,
        });
    }
    Ok(result)
}

fn command_document(
    files: &WorkspaceFiles,
    path: &Path,
) -> io::Result<(String, String, Option<String>)> {
    let extension = path
        .extension()
        .and_then(|value| value.to_str())
        .ok_or_else(invalid)?;
    let bytes = read(files, path, MAX_FILE)?.ok_or_else(invalid)?;
    let text = std::str::from_utf8(&bytes).map_err(|_| invalid())?;
    let (description, prompt, hint) = if extension == "toml" {
        let data: toml::Value = toml::from_str(text).map_err(|_| invalid())?;
        (
            nonempty(data.get("description").and_then(toml::Value::as_str))?.into(),
            nonempty(data.get("prompt").and_then(toml::Value::as_str))?.into(),
            None,
        )
    } else {
        let (metadata, body) = match skills::frontmatter(&bytes) {
            Some((head, body)) => (
                parse_yaml(head)?,
                std::str::from_utf8(body).map_err(|_| invalid())?,
            ),
            None => (json!({}), text),
        };
        if !metadata.is_object() {
            return Err(invalid());
        }
        let prompt = nonempty(Some(body.trim()))?;
        let description = match metadata.get("description") {
            Some(value) => nonempty(value.as_str())?.trim().to_owned(),
            None => prompt
                .lines()
                .next()
                .unwrap_or("")
                .trim_start_matches('#')
                .trim()
                .to_owned(),
        };
        if description.is_empty() {
            return Err(invalid());
        }
        let hint = metadata
            .get("argument-hint")
            .map(|value| nonempty(value.as_str()).map(|value| value.trim().to_owned()))
            .transpose()?;
        (description, prompt.to_owned(), hint)
    };
    if prompt.contains('\0') || description.contains('\0') {
        return Err(invalid());
    }
    Ok((description, prompt, hint))
}

fn metadata(files: &WorkspaceFiles, root: &Path) -> io::Result<Option<Value>> {
    let Some(bytes) = read(files, &root.join("agents/openai.yaml"), MAX_METADATA)? else {
        return Ok(None);
    };
    let value = parse_yaml(std::str::from_utf8(&bytes).map_err(|_| invalid())?)?;
    if !value.is_object()
        || ["interface", "policy", "dependencies"]
            .into_iter()
            .any(|field| value.get(field).is_some_and(|value| !value.is_object()))
    {
        return Err(invalid());
    }
    let mut result = Map::new();
    for (from, to) in [
        ("display_name", "displayName"),
        ("short_description", "shortDescription"),
        ("icon_small", "iconSmall"),
        ("icon_large", "iconLarge"),
        ("brand_color", "brandColor"),
        ("default_prompt", "defaultPrompt"),
    ] {
        if let Some(value) = value["interface"].get(from) {
            let text = nonempty(value.as_str())?;
            if from.starts_with("icon_") {
                if Path::new(text).is_absolute() || text.split(['/', '\\']).any(|part| part == "..")
                {
                    return Err(invalid());
                }
                inside(root, text)?;
            }
            result.insert(to.into(), json!(text));
        }
    }
    if let Some(value) = value["policy"].get("allow_implicit_invocation") {
        if !value.is_boolean() {
            return Err(invalid());
        }
        result.insert("allowImplicitInvocation".into(), value.clone());
    }
    Ok((!result.is_empty()).then_some(Value::Object(result)))
}

fn nonempty(value: Option<&str>) -> io::Result<&str> {
    value
        .filter(|text| !text.trim().is_empty())
        .ok_or_else(invalid)
}

fn read(files: &WorkspaceFiles, path: &Path, limit: usize) -> io::Result<Option<Vec<u8>>> {
    match files.snapshot(path, limit) {
        Ok(file) => Ok(file.map(|file| file.bytes)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "invalid imported plugin content",
    )
}

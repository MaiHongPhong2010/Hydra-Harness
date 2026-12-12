//! Read-only workspace navigation through an explicitly configured language server.

use hydra_desktop_rust::files::WorkspaceFiles;
use reqwest::Url;
use serde::Deserialize;
use serde_json::{json, Value};
use std::{io, path::PathBuf, time::Duration};
use tokio::sync::watch;

pub(super) const NAME: &str = "lsp";
pub(super) const NAMESPACE: &str = "tool-lsp";
pub(super) const GUIDANCE: &str = "Use search/read for ordinary navigation. Use lsp when textual matches are ambiguous or before a change requires precise definitions, implementations, or references. Positions are one-based line and character (UTF-16) at the cursor; an off-symbol position may return no results. findReferences always includes the declaration.";

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Config {
    max_locations: usize,
    max_result_chars: usize,
    timeout_ms: u64,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            max_locations: 100,
            max_result_chars: 16_000,
            timeout_ms: 60_000,
        }
    }
}

impl Config {
    pub fn defaults() -> Value {
        json!({"maxLocations":100,"maxResultChars":16_000,"timeoutMs":60_000})
    }
    pub fn schema() -> Value {
        json!({"maxLocations":{"type":"number","min":1,"max":super::session_log::MAX_SAFE_INTEGER,"step":1},
            "maxResultChars":{"type":"number","min":1,"max":super::session_log::MAX_SAFE_INTEGER,"step":1},
            "timeoutMs":{"type":"number","min":1,"max":i32::MAX,"step":1}})
    }
    pub fn parse(value: &Value) -> io::Result<Self> {
        let fields = value
            .as_object()
            .ok_or_else(|| invalid("invalid LSP tool settings"))?;
        let defaults = Self::defaults();
        if fields.keys().any(|key| defaults.get(key).is_none()) {
            return Err(invalid("unknown LSP tool setting"));
        }
        let number = |key: &str| {
            super::usage::number(Some(fields.get(key).unwrap_or(&defaults[key])))?
                .ok_or_else(|| invalid("LSP limits require numeric values"))
        };
        let config = Self {
            max_locations: usize::try_from(number("maxLocations")?)
                .map_err(|_| invalid("LSP location limit exceeds this platform"))?,
            max_result_chars: usize::try_from(number("maxResultChars")?)
                .map_err(|_| invalid("LSP text limit exceeds this platform"))?,
            timeout_ms: number("timeoutMs")?,
        };
        if config.max_locations == 0
            || config.max_result_chars == 0
            || config.max_locations as u64 > super::session_log::MAX_SAFE_INTEGER
            || config.max_result_chars as u64 > super::session_log::MAX_SAFE_INTEGER
            || !(1..=i32::MAX as u64).contains(&config.timeout_ms)
        {
            return Err(invalid(
                "LSP result limits and timeout must be positive integers",
            ));
        }
        Ok(config)
    }
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

/// Only an absolute executable named by the inherited Host environment can launch a server.
fn command() -> Result<PathBuf, String> {
    let path = std::env::var_os("HYDRA_LSP_COMMAND")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .ok_or_else(|| {
            "LSP_UNAVAILABLE: configure HYDRA_LSP_COMMAND in the Host environment".to_owned()
        })?;
    if !path.is_absolute() {
        return Err(
            "LSP_CONFIG_INVALID: HYDRA_LSP_COMMAND must name an absolute executable path".into(),
        );
    }
    Ok(path)
}

pub fn configured() -> bool {
    command().is_ok()
}

pub fn schema() -> Value {
    json!({"name":NAME,"description":"Query a language server for definitions, references, implementations, or hover. line and character are one-based UTF-16 cursor coordinates. findReferences includes the declaration.",
        "parameters":{"type":"object","additionalProperties":false,"required":["operation","file_path","line","character"],"properties":{
        "operation":{"type":"string","enum":["goToDefinition","findReferences","goToImplementation","hover"]},
        "file_path":{"type":"string","minLength":1},"line":{"type":"integer","minimum":1},"character":{"type":"integer","minimum":1}}}})
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Arguments {
    operation: String,
    file_path: String,
    line: u32,
    character: u32,
}

impl Arguments {
    fn parse(value: &str) -> Result<Self, String> {
        let raw: Value =
            serde_json::from_str(value).map_err(|_| "LSP_ARGUMENTS_INVALID: malformed JSON")?;
        let fields = raw
            .as_object()
            .ok_or("LSP_ARGUMENTS_INVALID: expected an object")?;
        if fields
            .keys()
            .any(|key| !["operation", "file_path", "line", "character"].contains(&key.as_str()))
        {
            return Err("LSP_ARGUMENTS_INVALID: unknown argument".into());
        }
        let coordinate = |key: &str| {
            super::usage::number(raw.get(key))
                .ok()
                .flatten()
                .filter(|value| (1..=i32::MAX as u64).contains(value))
                .map(|value| value as u32)
                .ok_or_else(|| {
                    "LSP_ARGUMENTS_INVALID: line and character require positive LSP integers"
                        .to_owned()
                })
        };
        let args = Self {
            operation: raw["operation"]
                .as_str()
                .ok_or("LSP_ARGUMENTS_INVALID: operation must be a string")?
                .into(),
            file_path: raw["file_path"]
                .as_str()
                .ok_or("LSP_ARGUMENTS_INVALID: file_path must be a string")?
                .into(),
            line: coordinate("line")?,
            character: coordinate("character")?,
        };
        if args.method().is_none()
            || args.file_path.trim().is_empty()
            || args.line == 0
            || args.character == 0
        {
            return Err("LSP_ARGUMENTS_INVALID: unknown operation or invalid cursor".into());
        }
        Ok(args)
    }
    fn method(&self) -> Option<&'static str> {
        match self.operation.as_str() {
            "goToDefinition" => Some("textDocument/definition"),
            "findReferences" => Some("textDocument/references"),
            "goToImplementation" => Some("textDocument/implementation"),
            "hover" => Some("textDocument/hover"),
            _ => None,
        }
    }
}

pub(super) struct Output {
    pub canonical: Value,
    pub rendered: String,
}

struct Source {
    cwd: PathBuf,
    uri: String,
    workspace_uri: String,
    language: &'static str,
    text: String,
}

fn source(root: PathBuf, cwd: PathBuf, path: &str) -> Result<Source, String> {
    let workspace = WorkspaceFiles::open(root)
        .map_err(|_| "LSP_WORKSPACE_UNAVAILABLE: workspace cannot be opened")?;
    let target = super::fs_tools::target_in(&workspace, &cwd, path)
        .map_err(|_| "LSP_SOURCE_UNAVAILABLE: source must be inside the session workspace")?;
    let language = match target.extension().and_then(|s| s.to_str()) {
        Some("ts") => "typescript",
        Some("tsx") => "typescriptreact",
        Some("js") => "javascript",
        Some("jsx") => "javascriptreact",
        _ => {
            return Err("LSP_LANGUAGE_UNAVAILABLE: no configured server for this extension".into())
        }
    };
    let text=workspace.read_confined(&target).map_err(|_|"LSP_SOURCE_UNAVAILABLE: source must be a readable UTF-8 workspace file within the text size limit")?.content;
    let uri = Url::from_file_path(&target)
        .map_err(|_| "LSP_SOURCE_UNAVAILABLE: source URI cannot be resolved")?
        .to_string();
    let workspace_uri = Url::from_directory_path(&workspace.root)
        .map_err(|_| "LSP_WORKSPACE_UNAVAILABLE: workspace URI cannot be resolved")?
        .to_string();
    Ok(Source {
        cwd,
        uri,
        workspace_uri,
        language,
        text,
    })
}

/// Return canonical structured data and its bounded model-visible rendering.
pub async fn execute(
    config: Config,
    root: Option<PathBuf>,
    cwd: Option<PathBuf>,
    arguments: &str,
    cancel: watch::Receiver<bool>,
) -> Result<Output, String> {
    let args = Arguments::parse(arguments)?;
    let command = command()?;
    let (Some(root), Some(cwd)) = (root, cwd) else {
        return Err(
            "LSP_WORKSPACE_UNAVAILABLE: a session workspace and current directory are required"
                .into(),
        );
    };
    if *cancel.borrow() {
        return Err("LSP_CANCELLED: query cancelled".into());
    }
    let path = args.file_path.clone();
    let source = tokio::task::spawn_blocking(move || source(root, cwd, &path))
        .await
        .map_err(|_| "LSP_SOURCE_UNAVAILABLE: source preparation failed")??;
    let method = args.method().unwrap();
    let raw = super::lsp_stdio::query(
        &command,
        &source.cwd,
        &source.uri,
        source.language,
        &source.text,
        method,
        json!({"line":args.line-1,"character":args.character-1}),
        cancel,
        Duration::from_millis(config.timeout_ms),
    )
    .await?;
    let canonical = normalize(method, &raw, &source.workspace_uri)?;
    let rendered = render(&canonical, config);
    Ok(Output {
        canonical,
        rendered,
    })
}

fn position(value: &Value) -> Result<(u64, u64), String> {
    let line = value["line"].as_u64().filter(|x| *x <= i32::MAX as u64);
    let character = value["character"]
        .as_u64()
        .filter(|x| *x <= i32::MAX as u64);
    line.zip(character)
        .ok_or_else(|| "LSP_RESULT_INVALID: cursor must contain nonnegative LSP integers".into())
}

fn range(value: &Value) -> Result<Value, String> {
    let start = position(&value["start"])?;
    let end = position(&value["end"])?;
    if start > end {
        return Err("LSP_RESULT_INVALID: reversed location range".into());
    }
    Ok(json!({"start":{"line":start.0,"character":start.1},"end":{"line":end.0,"character":end.1}}))
}

fn hover_text(value: &Value) -> Result<String, String> {
    if let Some(text) = value.as_str() {
        return Ok(text.into());
    }
    if let Some(array) = value.as_array() {
        return array
            .iter()
            .map(hover_text)
            .collect::<Result<Vec<_>, _>>()
            .map(|parts| parts.join("\n\n"));
    }
    let text = value["value"]
        .as_str()
        .ok_or("LSP_RESULT_INVALID: invalid hover contents")?;
    if matches!(value["kind"].as_str(), Some("plaintext" | "markdown")) {
        return Ok(text.into());
    }
    if let Some(language) = value["language"]
        .as_str()
        .filter(|s| !s.contains(['\n', '\r', '`']))
    {
        return Ok(format!("```{language}\n{text}\n```"));
    }
    Err("LSP_RESULT_INVALID: invalid hover markup".into())
}

fn normalize(method: &str, raw: &Value, workspace: &str) -> Result<Value, String> {
    if method == "textDocument/hover" {
        if raw.is_null() {
            return Ok(json!({"kind":"hover","hover":null}));
        }
        let mut hover = json!({"contents":hover_text(&raw["contents"])?});
        if let Some(raw) = raw.get("range") {
            hover["range"] = range(raw)?;
        }
        return Ok(json!({"kind":"hover","hover":hover}));
    }
    let items = if raw.is_null() {
        Vec::new()
    } else if let Some(items) = raw.as_array() {
        items.iter().collect()
    } else {
        vec![raw]
    };
    let mut locations = Vec::with_capacity(items.len());
    for item in items {
        let (uri, range_value) = if item.get("targetUri").is_some() {
            (
                &item["targetUri"],
                item.get("targetSelectionRange")
                    .unwrap_or(&item["targetRange"]),
            )
        } else {
            (&item["uri"], &item["range"])
        };
        let uri = uri
            .as_str()
            .filter(|uri| Url::parse(uri).is_ok())
            .ok_or("LSP_RESULT_INVALID: location requires an absolute URI")?;
        locations.push(json!({"uri":uri,"range":range(range_value)?}));
    }
    Ok(json!({"kind":"locations","locations":locations,"resolvedWorkspaceUri":workspace}))
}

fn bound(text: String, limit: usize, label: &str) -> String {
    if text.chars().count() <= limit {
        return text;
    }
    let notice = format!("\n… {label} truncated (limit {limit} characters).");
    let size = notice.chars().count();
    if size >= limit {
        return notice.chars().take(limit).collect();
    }
    text.chars()
        .take(limit - size)
        .chain(notice.chars())
        .collect()
}

fn render_uri(uri: &str, workspace: &str) -> String {
    let Ok(url) = Url::parse(uri) else {
        return uri.into();
    };
    let Ok(path) = url.to_file_path() else {
        return uri.into();
    };
    if let Some(root) = Url::parse(workspace)
        .ok()
        .and_then(|u| u.to_file_path().ok())
    {
        if let Ok(relative) = path.strip_prefix(root) {
            return relative.to_string_lossy().replace('\\', "/");
        }
    }
    path.to_string_lossy().replace('\\', "/")
}

fn render(canonical: &Value, config: Config) -> String {
    if canonical["kind"] == "hover" {
        return bound(
            canonical["hover"]["contents"]
                .as_str()
                .unwrap_or("No hover information.")
                .into(),
            config.max_result_chars,
            "hover",
        );
    }
    let locations = canonical["locations"].as_array().unwrap();
    if locations.is_empty() {
        return bound("No results.".into(), config.max_result_chars, "locations");
    }
    let workspace = canonical["resolvedWorkspaceUri"].as_str().unwrap();
    let mut groups: Vec<(String, Vec<String>)> = Vec::new();
    for location in locations.iter().take(config.max_locations) {
        let path = render_uri(location["uri"].as_str().unwrap(), workspace);
        let entry = format!(
            "{path}:{}:{}",
            location["range"]["start"]["line"].as_u64().unwrap() + 1,
            location["range"]["start"]["character"].as_u64().unwrap() + 1
        );
        if let Some((_, entries)) = groups.iter_mut().find(|(key, _)| *key == path) {
            entries.push(entry);
        } else {
            groups.push((path, vec![entry]));
        }
    }
    let mut text = groups
        .into_iter()
        .flat_map(|(_, entries)| entries)
        .collect::<Vec<_>>()
        .join("\n");
    if locations.len() > config.max_locations {
        let omitted = locations.len() - config.max_locations;
        text.push_str(&format!(
            "\n… {omitted} more location{} omitted (limit {}).",
            if omitted == 1 { "" } else { "s" },
            config.max_locations
        ));
    }
    bound(text, config.max_result_chars, "locations")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn span() -> Value {
        json!({"start":{"line":0,"character":2},"end":{"line":0,"character":4}})
    }

    #[test]
    fn consumer_config_accepts_safe_integral_values_and_rejects_invalid_fields() {
        assert_eq!(Config::parse(&json!({})).unwrap().max_locations, 100);
        assert_eq!(
            Config::parse(&json!({"maxLocations":1.0}))
                .unwrap()
                .max_locations,
            1
        );
        for invalid in [
            json!({"maxLocations":0}),
            json!({"maxResultChars":0}),
            json!({"timeoutMs":2147483648_u64}),
            json!({"timeoutMs":1.5}),
            json!({"command":"workspace-server"}),
            json!({"maxLocations":null}),
        ] {
            assert!(Config::parse(&invalid).is_err(), "{invalid}");
        }
    }

    #[test]
    fn arguments_select_only_the_four_operations_and_validate_cursor_coordinates() {
        for (operation, method) in [
            ("goToDefinition", "textDocument/definition"),
            ("findReferences", "textDocument/references"),
            ("goToImplementation", "textDocument/implementation"),
            ("hover", "textDocument/hover"),
        ] {
            let args = Arguments::parse(
                &json!({"operation":operation,"file_path":"a.ts","line":1,"character":3})
                    .to_string(),
            )
            .unwrap();
            assert_eq!(args.method(), Some(method));
            assert_eq!(args.character - 1, 2);
        }
        for value in [
            json!({"operation":"documentSymbol","file_path":"a.ts","line":1,"character":1}),
            json!({"operation":"hover","file_path":"a.ts","line":0,"character":1}),
            json!({"operation":"hover","file_path":"a.ts","line":1,"character":1.5}),
        ] {
            assert!(Arguments::parse(&value.to_string()).is_err());
        }
    }

    #[test]
    fn locations_and_location_links_normalize_without_server_private_fields() {
        let raw = json!([{"uri":"file:///root/a.ts","range":span(),"private":"omitted"},{"targetUri":"file:///root/b.ts","targetRange":span(),"targetSelectionRange":span()}]);
        let actual = normalize("textDocument/definition", &raw, "file:///root/").unwrap();
        assert_eq!(
            actual["locations"],
            json!([{"uri":"file:///root/a.ts","range":span()},{"uri":"file:///root/b.ts","range":span()}])
        );
        assert_eq!(
            normalize("textDocument/references", &Value::Null, "file:///root/").unwrap()
                ["locations"],
            json!([])
        );
        for raw in [
            json!({"uri":"relative.ts","range":span()}),
            json!({"uri":"file:///root/a.ts","range":{"start":{"line":-1,"character":0},"end":{"line":0,"character":0}}}),
            json!({"uri":"file:///root/a.ts","range":{"start":{"line":2,"character":0},"end":{"line":0,"character":0}}}),
        ] {
            assert!(normalize("textDocument/definition", &raw, "file:///root/").is_err());
        }
    }

    #[test]
    fn hover_supports_markup_marked_strings_ranges_and_empty_results() {
        let hover=normalize("textDocument/hover",&json!({"contents":["first",{"language":"typescript","value":"const x: number"},{"kind":"markdown","value":"**details**"}],"range":span()}),"file:///root/").unwrap();
        assert_eq!(
            hover["hover"]["contents"],
            "first\n\n```typescript\nconst x: number\n```\n\n**details**"
        );
        assert_eq!(hover["hover"]["range"], span());
        assert_eq!(
            render(
                &normalize("textDocument/hover", &Value::Null, "file:///root/").unwrap(),
                Config::default()
            ),
            "No hover information."
        );
        assert!(normalize(
            "textDocument/hover",
            &json!({"contents":{"kind":"html","value":"x"}}),
            "file:///root/"
        )
        .is_err());
    }

    #[test]
    fn location_and_character_caps_include_the_omission_metadata() {
        let root = tempfile::tempdir().unwrap();
        let base = Url::from_directory_path(root.path()).unwrap().to_string();
        let uri = Url::from_file_path(root.path().join("a.ts"))
            .unwrap()
            .to_string();
        let canonical = normalize(
            "textDocument/references",
            &json!([{"uri":uri,"range":span()},{"uri":uri,"range":span()}]),
            &base,
        )
        .unwrap();
        assert_eq!(
            render(
                &canonical,
                Config {
                    max_locations: 1,
                    ..Config::default()
                }
            ),
            "a.ts:1:3\n… 1 more location omitted (limit 1)."
        );
        for limit in [1, 10, 42] {
            assert!(bound("😀".repeat(100), limit, "hover").chars().count() <= limit);
        }
        assert_eq!(canonical["locations"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn source_read_is_confined_and_rejects_binary_oversize_and_unknown_languages() {
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("a.ts"), "const 😀x = 1;\n").unwrap();
        std::fs::write(root.path().join("bad.ts"), [0, 1, 2]).unwrap();
        std::fs::write(
            root.path().join("large.ts"),
            vec![b'x'; hydra_desktop_rust::files::MAX_TEXT_BYTES + 1],
        )
        .unwrap();
        std::fs::write(outside.path().join("secret.ts"), "outside").unwrap();
        let read = |path: &str| source(root.path().into(), root.path().into(), path);
        assert_eq!(read("a.ts").unwrap().language, "typescript");
        for path in ["bad.ts", "large.ts", "missing.ts", "a.py", "../secret.ts"] {
            assert!(read(path).is_err(), "{path}");
        }
        assert!(read(outside.path().join("secret.ts").to_str().unwrap()).is_err());
        assert!(source(root.path().into(), outside.path().into(), "a.ts").is_err());
    }
}

//! Declare existing files through the session's confined workspace filesystem.

use std::{fmt::Write, io, path::PathBuf};

use hydra_desktop_rust::files::WorkspaceFiles;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::watch;

use super::{fs_tools, session_log::MAX_SAFE_INTEGER};

pub(super) const NAME: &str = "present";
pub(super) const NAMESPACE: &str = "tool-present";
pub(super) const EVENT: &str = "deliverables/presented";
const DEFAULT_MAX_FILES: u64 = 8;
const MAX_DESCRIPTION_BYTES: usize = 4096;

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Config {
    max_files: u64,
}

impl Config {
    pub fn defaults() -> Value {
        json!({"maxFiles":DEFAULT_MAX_FILES})
    }

    pub fn schema() -> Value {
        json!({"maxFiles":{"type":"number"}})
    }

    pub fn parse(value: &Value) -> io::Result<Self> {
        let config: Self = serde_json::from_value(value.clone())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "invalid present settings"))?;
        if !(1..=MAX_SAFE_INTEGER).contains(&config.max_files) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "maxFiles must be a positive safe integer",
            ));
        }
        Ok(config)
    }

    pub fn tool_schema(self) -> Value {
        json!({"name":NAME,
            "description":"Declare existing files as final deliverables for the user. Call when the files are final. Link files in your message when the user needs to review them before the turn ends. The user opens the current files.",
            "parameters":{"type":"object","properties":{"files":{"type":"array","minItems":1,"maxItems":self.max_files,
                "description":"Usually the one or two most important deliverables.",
                "items":{"type":"object","additionalProperties":false,"required":["path"],"properties":{
                    "path":{"type":"string","description":"Path of an existing regular file. Relative paths use the session working directory."},
                    "description":{"type":"string","description":"Brief description for the user."}
                }}}},"required":["files"],"additionalProperties":false}})
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct File {
    pub path: String,
    #[serde(
        default,
        deserialize_with = "description",
        skip_serializing_if = "Option::is_none"
    )]
    pub description: Option<String>,
}

fn description<'de, D: serde::Deserializer<'de>>(de: D) -> Result<Option<String>, D::Error> {
    String::deserialize(de).map(Some)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    files: Vec<File>,
}

pub(super) struct Output {
    pub files: Vec<File>,
    pub text: String,
}

pub(super) fn declare(
    root: PathBuf,
    config: Config,
    arguments: &str,
    cancel: &watch::Receiver<bool>,
) -> io::Result<Output> {
    let Request { mut files } = serde_json::from_str(arguments).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "Expected a list of files to present.",
        )
    })?;
    if !(1..=config.max_files).contains(&(files.len() as u64)) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("Present accepts 1 to {} files.", config.max_files),
        ));
    }
    let workspace = WorkspaceFiles::open(root)?;
    let mut text = String::new();
    for file in &mut files {
        if *cancel.borrow() {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "Tool call canceled",
            ));
        }
        if file
            .description
            .as_ref()
            .is_some_and(|description| description.len() > MAX_DESCRIPTION_BYTES)
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "File descriptions may contain at most 4096 bytes.",
            ));
        }
        let path = fs_tools::target(&workspace, &file.path)?;
        workspace.open_confined(&path).map_err(|error| {
            io::Error::new(
                error.kind(),
                format!("Cannot present {}: {error}", file.path),
            )
        })?;
        file.path = path.into_os_string().into_string().map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "Presented file path is not UTF-8.",
            )
        })?;
        if !text.is_empty() {
            text.push('\n');
        }
        write!(&mut text, "Presented {}", file.path).expect("write to string");
    }
    Ok(Output { files, text })
}

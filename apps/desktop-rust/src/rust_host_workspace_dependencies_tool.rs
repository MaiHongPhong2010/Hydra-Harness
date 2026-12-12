//! Host-owned preparation and model tool for a bundled script runtime.

use serde_json::{json, Value};
use std::{env, io, path::PathBuf};
use tokio::sync::OnceCell;

use super::{workspace_dependencies, workspace_dependencies_install};

pub(super) const NAME: &str = "load_workspace_dependencies";

pub(super) struct Runtime {
    source: PathBuf,
    install: Option<PathBuf>,
    prepared: OnceCell<Value>,
}

pub(super) struct Error {
    pub code: &'static str,
    pub message: &'static str,
}

impl Runtime {
    /// Resolve deployment paths once, independently of Agent and workspace settings.
    pub fn from_environment() -> io::Result<Option<Self>> {
        let source = env::var_os("HYDRA_PRIMARY_RUNTIME")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from);
        let install = env::var_os("HYDRA_PRIMARY_RUNTIME_INSTALL")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from);
        if source.as_ref().is_some_and(|path| !path.is_absolute())
            || install.as_ref().is_some_and(|path| !path.is_absolute())
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "workspace dependency paths must be absolute",
            ));
        }
        if source.is_none() && install.is_some() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "HYDRA_PRIMARY_RUNTIME_INSTALL requires HYDRA_PRIMARY_RUNTIME",
            ));
        }
        Ok(source.map(|source| Self {
            source,
            install,
            prepared: OnceCell::new(),
        }))
    }

    /// Prepare a configured payload once per Host, allowing a failed preparation to retry.
    pub async fn execute(&self, arguments: &str) -> Result<Value, Error> {
        if !matches!(serde_json::from_str::<Value>(arguments), Ok(Value::Object(args)) if args.is_empty())
        {
            return Err(Error {
                code: "WORKSPACE_DEPENDENCY_INVALID_ARGUMENTS",
                message: "load_workspace_dependencies takes an empty object",
            });
        }
        self.prepared
            .get_or_try_init(|| async {
                let source = self.source.clone();
                let install = self.install.clone();
                let payload = tokio::task::spawn_blocking(move || match install {
                    Some(root) => workspace_dependencies_install::install_primary_runtime(&source, &root),
                    None => workspace_dependencies::resolve_primary_runtime(&source),
                })
                .await
                .map_err(|_| preparation_error())?
                .map_err(|error| match error.code() {
                    code @ "WORKSPACE_DEPENDENCY_INVALID_PAYLOAD" => Error {
                        code,
                        message: "The configured script runtime is missing or incomplete",
                    },
                    code @ "WORKSPACE_DEPENDENCY_UNSUPPORTED_PLATFORM" => Error {
                        code,
                        message: "The configured script runtime targets another operating system or architecture",
                    },
                    _ => preparation_error(),
                })?;
                serde_json::to_value(payload).map_err(|_| preparation_error())
            })
            .await
            .cloned()
    }
}

fn preparation_error() -> Error {
    Error {
        code: "WORKSPACE_DEPENDENCY_PREPARATION_FAILED",
        message: "The Host could not prepare its configured script runtime",
    }
}

pub(super) fn schema() -> Value {
    json!({
        "name": NAME,
        "description": "Get absolute paths to bundled Python and its libraries and the recorded distribution versions. Use the installed libraries for Office work when available. If Node.js and pnpm are included, run the pnpm script with the returned Node executable. PATH and package-manager settings are unchanged.",
        "parameters": {"type": "object", "properties": {}, "additionalProperties": false}
    })
}

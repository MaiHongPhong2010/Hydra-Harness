use serde_json::{Value, json};
use std::env;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use url::Url;

const WORKER: &str = "HYDRA_DESKTOP_CEF_LAB_WORKER";
const PATCH: &str = "HYDRA_DESKTOP_CEF_LAB_PATCH";

/// Finds Node in absolute PATH entries for a checkout launch without a CLI wrapper.
pub(crate) fn node_on_path() -> Option<PathBuf> {
    env::split_paths(&env::var_os("PATH")?)
        .filter(|path| path.is_absolute())
        .map(|path| path.join("node.exe"))
        .find(|path| path.is_file())
}

/// Paths and Host environment for an explicit checkout Browser lab run.
pub(crate) struct CefLab {
    pub(crate) home: PathBuf,
    pub(crate) worker: Option<PathBuf>,
    patch: Option<PathBuf>,
}

impl CefLab {
    pub(crate) fn prepare(root: &Path, smoke: bool, fixture: bool) -> io::Result<Self> {
        if !cfg!(all(windows, target_arch = "x86_64")) {
            return Err(io::Error::other(
                "The Desktop Browser lab runs on Windows x64",
            ));
        }
        let build = root.join(".hydra-build/cef-lab");
        let lab = root.join("packages/experimental/browser-lab");
        if !lab.join("build-cef.ps1").is_file() {
            return Err(io::Error::other(
                "Run --cef-lab from the Hydra checkout root",
            ));
        }
        let worker = if env::var("HYDRA_CEF_LAB_BACKEND").as_deref() == Ok("electron") {
            None
        } else {
            Some(
                [
                    build.join("debug/build/hydra_cef_worker.exe"),
                    build.join("debug/hydra_cef_worker.exe"),
                ]
                .into_iter()
                .find(|path| path.is_file())
                .ok_or_else(|| {
                    io::Error::other("Build the Windows x64 lab worker with build-cef.ps1 first")
                })?,
            )
        };
        let home = if smoke || fixture {
            let mut nonce = [0u8; 16];
            getrandom::fill(&mut nonce).map_err(|error| io::Error::other(error.to_string()))?;
            let suffix: String = nonce.iter().map(|byte| format!("{byte:02x}")).collect();
            fs::create_dir_all(&build)?;
            let path = build.join(format!("smoke-home-{suffix}"));
            fs::create_dir(&path)?;
            path
        } else {
            let path = build.join("hydra-home");
            fs::create_dir_all(&path)?;
            path
        };
        let patch = if !smoke
            && worker.is_some()
            && env::var("HYDRA_CEF_LAB_SCRIPTED").as_deref() != Ok("1")
        {
            let plugin = lab.join("lib/index.js");
            if !plugin.is_file() {
                return Err(io::Error::other(
                    "Build the Browser lab plugin with pnpm run build:lib:host first",
                ));
            }
            let plugin = Url::from_file_path(plugin)
                .map_err(|()| io::Error::other("The Browser lab plugin path must be absolute"))?;
            let mut config = json!({
                "database": home.join("browser-memory.sqlite"),
                "observationMode": if env::var("HYDRA_CEF_LAB_OBSERVATION_MODE").as_deref() == Ok("full") { "full" } else { "delta" },
                "memory": env::var("HYDRA_CEF_LAB_MEMORY").as_deref() != Ok("0"),
            });
            if let Ok(model) = env::var("HYDRA_CEF_LAB_MODEL")
                && !model.trim().is_empty()
            {
                config["model"] = json!(model.trim());
            }
            let mut rows = vec![
                json!({ "insert": [{ "id": "browser-lab", "name": plugin.as_str(), "config": config }] }),
            ];
            let mut browser = serde_json::Map::new();
            if env::var("HYDRA_CEF_LAB_EXPERIMENTAL_SCRIPT_EXECUTION").as_deref() == Ok("1") {
                browser.insert("experimentalScriptExecution".into(), Value::Bool(true));
            }
            if let Some(timeout) = env::var_os("HYDRA_CEF_LAB_READINESS_TIMEOUT_MS") {
                let timeout = timeout
                    .to_str()
                    .and_then(|value| value.trim().parse::<u64>().ok())
                    .filter(|value| (1..=9_007_199_254_740_991).contains(value))
                    .ok_or_else(|| io::Error::other("Invalid CEF lab readiness timeout"))?;
                browser.insert("readinessTimeoutMs".into(), json!(timeout));
            }
            if !browser.is_empty() {
                rows.push(json!({ "id": "browser-electron", "config": browser }));
            }
            let patch = home.join("cef-lab.patch.yml");
            fs::write(&patch, serde_json::to_vec_pretty(&rows)?)?;
            Some(patch)
        } else {
            None
        };
        Ok(Self {
            home,
            worker,
            patch,
        })
    }

    pub(crate) fn configure_host(&self, command: &mut Command) {
        command
            .env("HYDRA_HOME", &self.home)
            .env("HYDRA_AGENTS_HOME", self.home.join("agents"))
            .env_remove(WORKER)
            .env_remove(PATCH);
        if let Some(worker) = &self.worker {
            command.env(WORKER, worker);
        }
        if let Some(patch) = &self.patch {
            command.env(PATCH, patch);
        } else {
            command.env_remove("HYDRA_DESKTOP_CEF_LAB_WSL_PATCH");
        }
    }
}

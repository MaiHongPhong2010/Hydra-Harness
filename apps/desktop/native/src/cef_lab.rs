use serde_json::{Value, json};
use std::env;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use url::Url;

const WORKER: &str = "HYDRA_DESKTOP_CEF_LAB_WORKER";
const PATCH: &str = "HYDRA_DESKTOP_CEF_LAB_PATCH";

/// Resolves the bundled CLI relative to the portable Windows preview entry point.
pub(crate) fn portable_preview_root(executable: &Path) -> Option<PathBuf> {
    if !cfg!(all(windows, target_arch = "x86_64"))
        || !executable.file_name()?.to_str()?.eq_ignore_ascii_case("Hydra.exe")
    {
        return None;
    }
    Some(executable.parent()?.join("node_modules/@hydraharness/harness"))
}

/// Finds Node in absolute PATH entries for a checkout launch without a CLI wrapper.
pub(crate) fn node_on_path() -> Option<PathBuf> {
    env::split_paths(&env::var_os("PATH")?)
        .filter(|path| path.is_absolute())
        .map(|path| path.join("node.exe"))
        .find(|path| path.is_file())
}

/// Paths and Host environment for a checkout or portable Browser lab run.
pub(crate) struct CefLab {
    pub(crate) home: PathBuf,
    pub(crate) worker: Option<PathBuf>,
    patch: Option<PathBuf>,
}

impl CefLab {
    pub(crate) fn prepare(root: &Path, electron: bool, smoke: bool, fixture: bool) -> io::Result<Self> {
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
        let worker = if electron {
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
            let path = env::temp_dir().join(format!("hcf-{suffix}"));
            #[cfg(windows)]
            validate_smoke_home(&path)?;
            fs::create_dir(&path).map_err(|error| {
                io::Error::new(
                    error.kind(),
                    format!(
                        "Cannot create disposable CEF home {}: {error}",
                        path.display()
                    ),
                )
            })?;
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

#[cfg(windows)]
fn validate_smoke_home(home: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;

    // CEF's CacheStorage index uses the legacy Windows path limit.
    let index = home
        .join("desktop-cef-lab/native/Default/Service Worker/CacheStorage")
        .join("0".repeat(40))
        .join("0".repeat(36))
        .join("index-dir/the-real-index");
    if index.as_os_str().encode_wide().count() >= 260 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "Disposable CEF home {} exceeds the Windows CacheStorage path limit. Set TEMP and TMP to a shorter directory.",
                home.display(),
            ),
        ));
    }
    Ok(())
}

#[cfg(all(test, windows))]
mod tests {
    use super::{portable_preview_root, validate_smoke_home};
    use std::{io, path::Path};

    #[test]
    fn resolves_the_preview_from_its_executable() {
        let parent = Path::new(r"D:\A Hydra Preview");
        assert_eq!(
            portable_preview_root(&parent.join("Hydra.exe")),
            Some(parent.join("node_modules/@hydraharness/harness")),
        );
        assert_eq!(portable_preview_root(&parent.join("hydra-desktop.exe")), None);
    }

    #[test]
    fn cache_storage_accepts_a_short_temporary_home() {
        let home =
            Path::new(r"C:\Users\fixture\AppData\Local\Temp\hcf-0123456789abcdef0123456789abcdef");
        assert!(validate_smoke_home(home).is_ok());
    }

    #[test]
    fn cache_storage_rejects_a_home_below_the_packaged_installation() {
        let home = Path::new(
            r"C:\Users\fixture\HydraCEF8\node_modules\@hydraharness\harness\.hydra-build\cef-lab\smoke-home-0123456789abcdef0123456789abcdef",
        );
        let error = validate_smoke_home(home)
            .expect_err("CEF cannot open its nested CacheStorage index at this path");
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        assert!(
            error
                .to_string()
                .contains("Set TEMP and TMP to a shorter directory")
        );
    }
}

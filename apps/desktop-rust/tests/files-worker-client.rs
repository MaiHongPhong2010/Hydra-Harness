//! Real Windows-to-WSL Files IPC with a disposable Linux workspace and no GUI.
#![cfg(windows)]
#[path = "../src/files.rs"]
#[allow(dead_code)] // The transport fixture imports the shared native types and their existing tests.
mod files;
#[path = "../src/files_request.rs"]
#[allow(dead_code)]
mod files_request;
#[path = "../src/wsl_share.rs"]
mod wsl_share;
#[path = "../src/wsl_files.rs"]
mod wsl_files;

static ENVIRONMENT: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[test]
#[ignore = "requires HYDRA_TEST_WSL_DISTRO and HYDRA_FILES_WORKER"]
fn windows_client_runs_confined_atomic_linux_operations() -> std::io::Result<()> {
    let _environment = ENVIRONMENT.lock().unwrap();
    use files_request::Request;
    use std::{io, path::Path, process::Command};
    let distro = std::env::var("HYDRA_TEST_WSL_DISTRO").map_err(io::Error::other)?;
    let binary = std::env::var("HYDRA_FILES_WORKER").map_err(io::Error::other)?;
    assert!(wsl_share::valid_distro(&distro));
    let wsl = Path::new(r"C:\Windows\System32\wsl.exe");
    std::env::remove_var("HYDRA_DESKTOP_WSL_FILES_WORKER");
    assert!(wsl_files::Helper::configured(wsl, &distro)?.is_none());
    std::env::set_var("HYDRA_DESKTOP_WSL_FILES_WORKER", "/home/../bad");
    assert!(wsl_files::Helper::configured(wsl, &distro).is_err());
    std::env::set_var("HYDRA_DESKTOP_WSL_FILES_WORKER", binary);
    let helper = tokio::runtime::Builder::new_current_thread().enable_all().build()?.block_on(wsl_files::Helper::discover(wsl, &distro))?.unwrap();
    std::env::remove_var("HYDRA_DESKTOP_WSL_FILES_WORKER");
    let fixture = format!("/tmp/hydra-wsl-client-{}", uuid::Uuid::new_v4());
    let shell = |script: &str| -> io::Result<()> {
        let status = Command::new(wsl).args(["--distribution", &distro, "--exec", "/bin/sh", "-eu", "-c", script, "hydra-files", &fixture]).status()?;
        if status.success() { Ok(()) } else { Err(io::Error::other("WSL client fixture failed")) }
    };
    shell(r#"mkdir -m 700 "$1""#)?;
    let outcome = (|| {
        shell(r#"mkdir "$1/work" "$1/outside"; printf '\357\273\277first\r\n' > "$1/work/note.txt"; chmod 640 "$1/work/note.txt"; printf sentinel > "$1/outside/keep.txt"; ln -s "$1/outside" "$1/work/escape""#)?;
        tokio::runtime::Builder::new_current_thread().enable_all().build()?.block_on(async {
            let root = format!("{fixture}/work");
            let path = format!("{root}/note.txt");
            let first = helper.execute(root.clone().into(), Request::Read { path: path.clone().into() }).await?;
            assert_eq!(first["content"], "first\n");
            let expected = first["version"].as_str().unwrap().to_owned();
            let request = Request::Save { path: path.clone().into(), content: "updated\n".into(), expected_version: expected.clone() };
            assert!(request.mutates());
            helper.execute(root.clone().into(), request).await?;
            shell(r#"test "$(stat -c %a "$1/work/note.txt")" = 640"#)?;
            assert!(helper.execute(root.clone().into(), Request::Save { path: path.into(), content: "stale".into(), expected_version: expected }).await.is_err());
            assert!(helper.execute(root.clone().into(), Request::Read { path: format!("{root}/escape/keep.txt").into() }).await.is_err());
            assert!(helper.execute(root.clone().into(), Request::Read { path: format!("{root}/../outside/keep.txt").into() }).await.is_err());
            shell(r#"printf '#!/bin/sh\nprintf '\''{"protocol":"wrong","result":{"ok":true,"value":1}}'\''\n' > "$1/incompatible"; chmod 700 "$1/incompatible""#)?;
            std::env::set_var("HYDRA_DESKTOP_WSL_FILES_WORKER", format!("{fixture}/incompatible"));
            let incompatible = wsl_files::Helper::configured(wsl, &distro)?.unwrap();
            std::env::remove_var("HYDRA_DESKTOP_WSL_FILES_WORKER");
            assert!(incompatible.execute(root.clone().into(), Request::Root {}).await.err().unwrap().to_string().contains("Incompatible WSL Files worker protocol"));
            std::env::set_var("HYDRA_DESKTOP_WSL_FILES_WORKER", format!("{fixture}/missing"));
            let missing = wsl_files::Helper::configured(wsl, &distro)?.unwrap();
            std::env::remove_var("HYDRA_DESKTOP_WSL_FILES_WORKER");
            let error = missing.execute(root.into(), Request::Root {}).await.err().unwrap();
            assert!(error.to_string().contains("Install the matching Linux helper"));
            Ok::<_, io::Error>(())
        })
    })();
    let cleanup = shell(r#"case "$1" in /tmp/hydra-wsl-client-*) rm -rf -- "$1";; *) exit 1;; esac"#);
    outcome.and(cleanup)
}

#[test]
#[ignore = "requires HYDRA_TEST_WSL_DISTRO and HYDRA_FILES_WORKER"]
fn discovers_only_the_usable_exact_sibling_with_wslpath() -> std::io::Result<()> {
    use std::{io, path::Path, process::Command};
    let _environment = ENVIRONMENT.lock().unwrap();
    let distro = std::env::var("HYDRA_TEST_WSL_DISTRO").map_err(io::Error::other)?;
    let source = std::env::var("HYDRA_FILES_WORKER").map_err(io::Error::other)?;
    let wsl = Path::new(r"C:\Windows\System32\wsl.exe");
    // Windows-mounted files reject the WSL UNC loopback; wslpath returns their native Windows location.
    let mapped = Command::new(wsl).args(["--distribution", &distro, "--exec", "/usr/bin/wslpath", "-a", "-w", &source]).output()?;
    assert!(mapped.status.success());
    let source = String::from_utf8(mapped.stdout).map_err(io::Error::other)?.trim_end_matches(['\r', '\n']).to_owned();
    let portable = tempfile::Builder::new().prefix("Hydra portable tiếng Việt # ").tempdir()?;
    let desktop = portable.path().join("Hydra.exe");
    std::fs::write(&desktop, b"private Desktop placement fixture")?;
    let name = if std::env::consts::ARCH == "aarch64" { "hydra-files-worker-linux-arm64" } else { "hydra-files-worker-linux-x64" };
    let companion = portable.path().join(name);
    tokio::runtime::Builder::new_current_thread().enable_all().build()?.block_on(async {
        assert!(wsl_files::Helper::companion_beside(wsl, &distro, &desktop).await?.is_none());
        std::fs::write(&companion, b"incompatible companion")?;
        assert!(wsl_files::Helper::companion_beside(wsl, &distro, &desktop).await?.is_none());
        std::fs::write(&companion, std::fs::read(&source)?)?;
        let helper = wsl_files::Helper::companion_beside(wsl, &distro, &desktop).await?.expect("exact sibling should execute after wslpath conversion");
        let fixture = format!("/tmp/hydra-wsl-companion-{}", uuid::Uuid::new_v4());
        assert!(Command::new(wsl).args(["--distribution", &distro, "--exec", "mkdir", "-m", "700", &fixture]).status()?.success());
        let result = helper.execute(fixture.clone().into(), files_request::Request::Root {}).await;
        let cleaned = Command::new(wsl).args(["--distribution", &distro, "--exec", "rmdir", &fixture]).status()?;
        assert!(cleaned.success());
        assert_eq!(result?, serde_json::json!(fixture));
        let mut incompatible = std::fs::read(&companion)?;
        for offset in 0..incompatible.len().saturating_sub(12) {
            if &incompatible[offset..offset + 13] == b"hydra-files/1" {
                incompatible[offset + 12] = b'9';
            }
        }
        std::fs::write(&companion, incompatible)?;
        assert!(wsl_files::Helper::companion_beside(wsl, &distro, &desktop).await?.is_none());
        std::fs::remove_file(&companion)?;
        std::fs::write(portable.path().join("hydra-files-worker"), std::fs::read(source)?)?;
        assert!(wsl_files::Helper::companion_beside(wsl, &distro, &desktop).await?.is_none(), "unrelated sibling names are not executable discovery candidates");
        Ok(())
    })
}

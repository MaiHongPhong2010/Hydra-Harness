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

#[test]
#[ignore = "requires HYDRA_TEST_WSL_DISTRO and HYDRA_FILES_WORKER"]
fn windows_client_runs_confined_atomic_linux_operations() -> std::io::Result<()> {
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
    let helper = wsl_files::Helper::configured(wsl, &distro)?.unwrap();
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

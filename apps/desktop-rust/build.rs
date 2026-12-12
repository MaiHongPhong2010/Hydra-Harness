fn main() {
    #[cfg(feature = "rust-host")]
    {
        write_host_vocabulary();
        // Nested agent admission runs on the single-threaded Host runtime. Reserve stack
        // address space for the full call chain while keeping MSVC's demand commit.
        if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
            println!("cargo:rustc-link-arg-bin=hydra-host-rust=/STACK:8388608");
        }
    }
    #[cfg(feature = "desktop")]
    tauri_build::try_build(tauri_build::Attributes::new().app_manifest(
        tauri_build::AppManifest::new().commands(&[
            "terminal_start",
            "terminal_write",
            "terminal_resize",
            "terminal_read",
            "terminal_stop",
            "terminal_list",
            "files_operation",
            "native_preferences",
            "open_session_window",
            "native_notify",
            "native_browser",
            "pick_workspace_directory",
            "open_system_link",
            "desktop_environment",
            "main_window_chrome",
            "shared_texture_event",
        ]),
    ))
    .expect("build desktop IPC permissions");
}

#[cfg(feature = "rust-host")]
fn write_host_vocabulary() {
    use std::{env, fs, path::Path};

    const RPC: &str = "../../packages/host/apiproxy/src/api/rpc-map.ts";
    const EVENTS: &str = "../../packages/core/session/src/known-event-types.ts";
    println!("cargo:rerun-if-changed={RPC}");
    println!("cargo:rerun-if-changed={EVENTS}");
    println!("cargo:rerun-if-changed=build.rs");
    let rpc = fs::read_to_string(RPC).expect("read the canonical Host RPC declarations");
    let events = fs::read_to_string(EVENTS).expect("read the generated session event vocabulary");
    let rpc = catalog(&rpc, "export interface RpcMethodMap {", "}", "':");
    let mut events = catalog(
        &events,
        "export const KNOWN_SESSION_EVENT_TYPES: ReadonlySet<string> = new Set([",
        "])",
        "',",
    );
    // Native Team mode is persisted by the Rust board alongside the shared task vocabulary.
    events.push("team/mode");
    events.sort_unstable();
    events.dedup();
    let out = env::var_os("OUT_DIR").expect("Cargo output directory");
    fs::write(Path::new(&out).join("host_vocabulary.rs"), format!(
        "pub const WEB_RPC_METHODS: &[&str] = &{rpc:?};\npub const SESSION_EVENT_TYPES: &[&str] = &{events:?};\n"
    )).expect("write the Rust Host vocabulary");
}

#[cfg(feature = "rust-host")]
fn catalog<'a>(source: &'a str, start: &str, end: &str, separator: &str) -> Vec<&'a str> {
    let mut lines = source.lines().skip_while(|line| *line != start);
    assert_eq!(lines.next(), Some(start), "missing vocabulary declaration");
    let mut names = Vec::new();
    for line in lines {
        if line == end {
            assert!(!names.is_empty(), "empty vocabulary declaration");
            return names;
        }
        let line = line.trim();
        if line.is_empty() || line.starts_with("//") {
            continue;
        }
        let (name, _) = line
            .split_once(separator)
            .expect("expected a literal vocabulary entry");
        let name = name.strip_prefix('\'').expect("expected a quoted name");
        assert!(
            !name.is_empty() && !names.contains(&name),
            "invalid vocabulary entry"
        );
        names.push(name);
    }
    panic!("unterminated vocabulary declaration");
}

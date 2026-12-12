#![cfg(all(windows, target_arch = "x86_64"))]

mod browser;
mod network_sandbox;
mod process_tree;
mod protected_host;

use cef::{
    CefString, MainArgs, Settings, api_hash, execute_process, initialize, run_message_loop,
    shutdown, sys,
};
use std::path::PathBuf;

/// Entrypoint called by the Windows CEF sandbox bootstrap.
#[unsafe(no_mangle)]
unsafe extern "C" fn RunWinMain(
    instance: sys::HINSTANCE,
    _command_line: *const u8,
    _command_show: i32,
    sandbox_info: *mut u8,
) -> i32 {
    let supervised = match process_tree::bind_parent() {
        Ok(supervised) => supervised,
        Err(error) => { eprintln!("CEF supervisor containment: {error}"); return 1; }
    };
    let _ = api_hash(sys::CEF_API_VERSION_LAST, 0);
    let args = MainArgs { instance };
    let child_exit = execute_process(Some(&args), None, sandbox_info);
    if child_exit >= 0 {
        return child_exit;
    }
    if let Err(error) = protected_host::initialize() {
        eprintln!("CEF Host protection: {error}");
        return 1;
    }
    if supervised {
        use std::io::Write;
        let mut output = std::io::stdout().lock();
        if writeln!(output, "{{\"type\":\"cef-supervised\",\"pid\":{}}}", std::process::id()).and_then(|()| output.flush()).is_err() { return 1; }
    }
    if sandbox_info.is_null() {
        eprintln!("CEF lab requires the Windows sandbox bootstrap");
        return 1;
    }
    if let Err(error) = process_tree::bind() {
        eprintln!("CEF lab could not contain its helper processes: {error}");
        return 1;
    }
    let retry_network_sandbox = match network_sandbox::prepare_runtime() {
        Ok(permissions_changed) => permissions_changed,
        Err(error) => {
            eprintln!("CEF lab network sandbox: {error}");
            return 1;
        }
    };
    let Some(profile) = std::env::args_os()
        .nth(1)
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
    else {
        eprintln!("CEF lab requires an absolute profile directory");
        return 1;
    };
    if let Err(error) = std::fs::create_dir_all(&profile) {
        eprintln!("CEF lab profile: {error}");
        return 1;
    }
    let settings = Settings {
        command_line_args_disabled: 1,
        no_sandbox: 0,
        root_cache_path: CefString::from(profile.to_string_lossy().as_ref()),
        cache_path: CefString::from(profile.to_string_lossy().as_ref()),
        persist_session_cookies: 1,
        remote_debugging_port: 0,
        log_severity: cef::LogSeverity::ERROR,
        ..Default::default()
    };
    let mut app = browser::WorkerApp::new(retry_network_sandbox);
    if initialize(Some(&args), Some(&settings), Some(&mut app), sandbox_info) != 1 {
        eprintln!("CEF lab could not initialize the sandboxed browser");
        return 1;
    }
    run_message_loop();
    browser::report_shutdown();
    protected_host::release_context();
    shutdown();
    0
}

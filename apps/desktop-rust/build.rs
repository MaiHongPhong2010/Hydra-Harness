fn main() {
    #[cfg(feature = "desktop")]
    tauri_build::try_build(
        tauri_build::Attributes::new().app_manifest(
            tauri_build::AppManifest::new().commands(&[
                "terminal_start", "terminal_write", "terminal_resize", "terminal_read", "terminal_stop",
                "terminal_list", "files_operation", "native_preferences", "open_session_window",
                "native_notify", "native_browser", "pick_workspace_directory", "open_system_link",
                "desktop_environment",
            ]),
        ),
    ).expect("build desktop IPC permissions");
}

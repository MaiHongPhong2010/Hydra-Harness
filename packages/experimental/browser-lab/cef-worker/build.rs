//! Embeds the Playwright CSS query engine in the Windows CEF worker.

use std::{env, path::PathBuf, process::Command};

fn main() {
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows")
        || env::var("CARGO_CFG_TARGET_ARCH").as_deref() != Ok("x86_64")
    {
        return;
    }
    let crate_dir = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("Cargo manifest path"));
    let script = crate_dir.join("build-selectors.mjs");
    let output = env::var_os("OUT_DIR").expect("Cargo output path");
    println!("cargo:rerun-if-changed=build-selectors.mjs");
    println!("cargo:rerun-if-changed=../../../browser/browser-electron/package.json");
    println!(
        "cargo:rerun-if-changed=../../../browser/browser-electron/node_modules/playwright-core/lib/coreBundle.js"
    );
    println!("cargo:rerun-if-changed=../../../../pnpm-lock.yaml");
    let status = Command::new("node")
        .arg(script)
        .arg(output)
        .status()
        .expect("Run the CEF build with the Hydra workspace's Node.js toolchain on PATH");
    assert!(
        status.success(),
        "Could not build the CEF CSS selector engine"
    );
}

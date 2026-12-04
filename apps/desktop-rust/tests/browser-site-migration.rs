//! Headless tests exercise the production Site reader, guarded Electron reader and atomic writer.
#![cfg(windows)]
#[path = "../src/browser_platform_legacy.rs"]
mod legacy;
#[path = "../src/browser_platform_sites.rs"]
mod sites;
#[path = "../src/browser_platform_store.rs"]
mod store;

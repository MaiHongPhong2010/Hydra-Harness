//! Filesystem operations and protocol frames shared by Desktop and the Rust Host.

#[cfg(feature = "rust-host")]
pub mod browser_profiles;
#[cfg(any(feature = "rust-host", all(feature = "desktop", windows)))]
pub mod browser_wire;
#[cfg(any(feature = "desktop", feature = "rust-host"))]
pub mod files;
#[cfg(any(feature = "desktop", feature = "rust-host"))]
pub mod native_installation;
#[cfg(feature = "rust-host")]
pub mod preview_assets;
#[cfg(all(windows, any(feature = "desktop", feature = "rust-host")))]
pub mod shared_texture_d3d;
#[cfg(any(feature = "desktop", feature = "rust-host"))]
pub mod system_open;

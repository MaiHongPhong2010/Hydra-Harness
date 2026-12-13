//! Deployment limits for the shared Office engine and its temporary output store.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::io;

pub(super) const NAMESPACE: &str = "office-kit";

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub(super) struct Config {
    pub max_concurrent_conversions: usize,
    pub max_queued_jobs: usize,
    pub max_input_bytes: usize,
    pub max_output_bytes: usize,
    pub max_output_store_bytes: u64,
    pub output_retention_ms: u64,
    pub timeout_ms: u64,
    pub max_image_resolution: u32,
    pub max_archive_entries: usize,
    pub max_uncompressed_bytes: u64,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            max_concurrent_conversions: 2,
            max_queued_jobs: 8,
            max_input_bytes: 50 * 1024 * 1024,
            max_output_bytes: 100 * 1024 * 1024,
            max_output_store_bytes: 512 * 1024 * 1024,
            output_retention_ms: 24 * 60 * 60 * 1000,
            timeout_ms: 60_000,
            max_image_resolution: 192,
            max_archive_entries: 10_000,
            max_uncompressed_bytes: 250 * 1024 * 1024,
        }
    }
}

impl Config {
    pub fn defaults() -> Value {
        json!(Self::default())
    }

    pub fn schema() -> Value {
        json!({
            "maxConcurrentConversions":{"type":"integer","minimum":1,"maximum":16},
            "maxQueuedJobs":{"type":"integer","minimum":1,"maximum":128},
            "maxInputBytes":{"type":"integer","minimum":1,"maximum":536870912},
            "maxOutputBytes":{"type":"integer","minimum":1,"maximum":536870912},
            "maxOutputStoreBytes":{"type":"integer","minimum":1,"maximum":8589934592_u64},
            "outputRetentionMs":{"type":"integer","minimum":1,"maximum":2147483647},
            "timeoutMs":{"type":"integer","minimum":1,"maximum":2147483647},
            "maxImageResolution":{"type":"integer","minimum":1,"maximum":600},
            "maxArchiveEntries":{"type":"integer","minimum":1,"maximum":100000},
            "maxUncompressedBytes":{"type":"integer","minimum":1,"maximum":2147483648_u64}
        })
    }

    pub fn parse(value: &Value) -> io::Result<Self> {
        let invalid = || io::Error::new(io::ErrorKind::InvalidInput, "Invalid Office Kit limits");
        let config = serde_json::from_value::<Self>(value.clone()).map_err(|_| invalid())?;
        if !(1..=16).contains(&config.max_concurrent_conversions)
            || !(1..=128).contains(&config.max_queued_jobs)
            || !(1..=512 * 1024 * 1024).contains(&config.max_input_bytes)
            || !(1..=512 * 1024 * 1024).contains(&config.max_output_bytes)
            || !(1..=8 * 1024 * 1024 * 1024).contains(&config.max_output_store_bytes)
            || !(1..=i32::MAX as u64).contains(&config.output_retention_ms)
            || !(1..=i32::MAX as u64).contains(&config.timeout_ms)
            || !(1..=600).contains(&config.max_image_resolution)
            || !(1..=100_000).contains(&config.max_archive_entries)
            || !(1..=2 * 1024 * 1024 * 1024).contains(&config.max_uncompressed_bytes)
        {
            return Err(invalid());
        }
        Ok(config)
    }
}

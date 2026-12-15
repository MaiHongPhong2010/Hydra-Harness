//! Provider-owned pi-ai image budgets and deterministic request targets from DeepSeek da0d984.

use serde_json::{json, Value};

pub(super) const FIELDS: [&str; 7] = [
    "maxRequestImageBytes",
    "maxRequestImages",
    "imageOffloadCountQuantum",
    "requestImageBudgetCount",
    "requestImagePixelBudget",
    "requestImageMaxDimension",
    "requestImageMaxBytes",
];
const MAX_SAFE: u64 = 9_007_199_254_740_991;

#[derive(Clone, Copy)]
pub(super) struct Policy {
    max_request_bytes: u64,
    max_images: usize,
    count_quantum: usize,
    budget_count: u64,
    pixel_budget: u64,
    max_dimension: Option<u64>,
    max_raw_bytes: Option<u64>,
}
impl Default for Policy {
    fn default() -> Self {
        Self {
            max_request_bytes: 20 * 1024 * 1024,
            max_images: 50,
            count_quantum: 10,
            budget_count: 20,
            pixel_budget: 2048 * 2048,
            max_dimension: None,
            max_raw_bytes: None,
        }
    }
}
impl Policy {
    pub fn schema() -> Value {
        Value::Object(
            FIELDS
                .into_iter()
                .map(|field| {
                    (
                        field.into(),
                        json!({"type":"number","min":1,"step":1,"max":MAX_SAFE}),
                    )
                })
                .collect(),
        )
    }
    /// Resolve only provider fields; the provider parser rejects unrelated unknown keys.
    pub fn parse(value: &Value) -> Result<Self, &'static str> {
        let defaults = Self::default();
        let max_request_bytes =
            positive(value, "maxRequestImageBytes")?.unwrap_or(defaults.max_request_bytes);
        let max_images = usize::try_from(
            positive(value, "maxRequestImages")?.unwrap_or(defaults.max_images as u64),
        )
        .map_err(|_| "pi-ai image count exceeds this platform")?;
        let count_quantum = usize::try_from(
            positive(value, "imageOffloadCountQuantum")?.unwrap_or(10.min(max_images as u64)),
        )
        .map_err(|_| "pi-ai image offload count exceeds this platform")?;
        if count_quantum > max_images {
            return Err("imageOffloadCountQuantum must not exceed maxRequestImages");
        }
        let budget_count =
            positive(value, "requestImageBudgetCount")?.unwrap_or(defaults.budget_count);
        if budget_count > max_request_bytes / 4 {
            return Err(
                "maxRequestImageBytes must allow four base64 bytes per requestImageBudgetCount",
            );
        }
        Ok(Self {
            max_request_bytes,
            max_images,
            count_quantum,
            budget_count,
            pixel_budget: positive(value, "requestImagePixelBudget")?
                .unwrap_or(defaults.pixel_budget),
            max_dimension: positive(value, "requestImageMaxDimension")?,
            max_raw_bytes: positive(value, "requestImageMaxBytes")?,
        })
    }

    pub fn bind(self, catalog: Option<&Value>) -> Result<ModelPolicy, &'static str> {
        let catalog = catalog.map(CatalogResize::parse).transpose()?;
        let max_width = self
            .max_dimension
            .or(catalog.and_then(|value| value.max_width));
        let max_height = self
            .max_dimension
            .or(catalog.and_then(|value| value.max_height));
        let catalog_raw = catalog
            .and_then(|value| value.max_base64_bytes)
            .map(|bytes| bytes / 4 * 3);
        let allocated_raw = self.max_request_bytes / self.budget_count / 4 * 3;
        let raw_cap = allocated_raw
            .min(self.max_raw_bytes.or(catalog_raw).unwrap_or(1024 * 1024))
            .min(super::request_image::MAX_IMAGE_BYTES as u64);
        if raw_cap == 0 {
            return Err("pi-ai image byte budget cannot encode a nonempty base64 image");
        }
        Ok(ModelPolicy {
            policy: self,
            catalog,
            max_width,
            max_height,
            raw_cap: raw_cap as usize,
        })
    }
}

#[derive(Clone, Copy)]
struct CatalogResize {
    max_width: Option<u64>,
    max_height: Option<u64>,
    max_base64_bytes: Option<u64>,
}
impl CatalogResize {
    fn parse(value: &Value) -> Result<Self, &'static str> {
        if !value.is_object() {
            return Err("installed image resize limits must be an object");
        }
        Ok(Self {
            max_width: positive(value, "maxWidth")?,
            max_height: positive(value, "maxHeight")?,
            max_base64_bytes: positive(value, "maxBytes")?,
        })
    }
}

#[derive(Clone, Copy)]
pub(super) struct ModelPolicy {
    policy: Policy,
    catalog: Option<CatalogResize>,
    max_width: Option<u64>,
    max_height: Option<u64>,
    raw_cap: usize,
}
impl ModelPolicy {
    pub fn budget(&self) -> super::image_offload::Budget {
        super::image_offload::Budget {
            max_images: Some(self.policy.max_images),
            max_bytes: Some(self.policy.max_request_bytes),
            count_quantum: self.policy.count_quantum,
            byte_quantum: 1,
        }
    }
    pub fn target(
        &self,
        reference: &super::attachments::Reference,
    ) -> super::request_image::Target {
        let (width, height) = reference.dimensions();
        let (width, height) = self.dimensions(width, height);
        super::request_image::Target {
            width,
            height,
            max_image_bytes: self.raw_cap,
            image_target_bytes: self.raw_cap,
        }
    }
    pub fn record(&self) -> Value {
        let mut value = json!({"version":1,"maxRequestImageBytes":self.policy.max_request_bytes,"maxRequestImages":self.policy.max_images,"imageOffloadCountQuantum":self.policy.count_quantum,
            "requestImageBudgetCount":self.policy.budget_count,"requestImagePixelBudget":self.policy.pixel_budget,
            "maxWidth":self.max_width,"maxHeight":self.max_height,"maxImageBytes":self.raw_cap,"imageTargetBytes":self.raw_cap});
        if let Some(dimension) = self.policy.max_dimension {
            value["requestImageMaxDimension"] = json!(dimension);
        }
        if let Some(bytes) = self.policy.max_raw_bytes {
            value["requestImageMaxBytes"] = json!(bytes);
        }
        if let Some(catalog) = self.catalog {
            value["catalogResize"] = json!({"maxWidth":catalog.max_width,"maxHeight":catalog.max_height,"maxBytes":catalog.max_base64_bytes});
        }
        value
    }
    fn dimensions(&self, width: u32, height: u32) -> (u32, u32) {
        let scale = (self.policy.pixel_budget as f64 / (f64::from(width) * f64::from(height)))
            .sqrt()
            .min(1.0)
            .min(
                self.max_width
                    .map_or(f64::INFINITY, |maximum| maximum as f64 / f64::from(width)),
            )
            .min(
                self.max_height
                    .map_or(f64::INFINITY, |maximum| maximum as f64 / f64::from(height)),
            );
        if scale == 1.0 {
            return (width, height);
        }
        let landscape = width >= height;
        let (major, minor) = if landscape {
            (width, height)
        } else {
            (height, width)
        };
        let mut long = (f64::from(major) * scale).floor().max(1.0) as u32;
        let short = |long: u32| {
            (f64::from(long) * f64::from(minor) / f64::from(major))
                .round()
                .max(1.0) as u32
        };
        while u64::from(long) * u64::from(short(long)) > self.policy.pixel_budget && long > 1 {
            long -= 1;
        }
        if landscape {
            (long, short(long))
        } else {
            (short(long), long)
        }
    }
}

fn positive(value: &Value, key: &str) -> Result<Option<u64>, &'static str> {
    value
        .get(key)
        .map(|value| {
            value
                .as_u64()
                .filter(|value| *value > 0 && *value <= MAX_SAFE)
                .ok_or("pi-ai image settings must be positive safe integers")
        })
        .transpose()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn default_count_overflow_offloads_ten_and_allocates_a_fixed_raw_share() {
        let policy = Policy::parse(&json!({})).unwrap().bind(None).unwrap();
        assert_eq!(
            super::super::image_offload::required_prefix(&[4; 51], policy.budget()).unwrap(),
            10
        );
        assert_eq!(policy.record()["maxImageBytes"], 786432);
        assert_eq!(policy.dimensions(4096, 4096), (2048, 2048));
        assert_eq!(policy.dimensions(16, 8), (16, 8));
        assert_eq!(
            Policy::parse(&json!({"maxRequestImages":3}))
                .unwrap()
                .bind(None)
                .unwrap()
                .record()["imageOffloadCountQuantum"],
            3
        );
    }
    #[test]
    fn catalog_bounds_and_explicit_provider_overrides_keep_distinct_units() {
        let catalog = json!({"maxWidth":1000,"maxHeight":500,"maxBytes":400000});
        let inherited = Policy::default().bind(Some(&catalog)).unwrap();
        assert_eq!(inherited.record()["maxImageBytes"], 300000);
        assert_eq!(inherited.dimensions(4000, 2000), (1000, 500));
        let overridden =
            Policy::parse(&json!({"requestImageMaxDimension":800,"requestImageMaxBytes":600000}))
                .unwrap()
                .bind(Some(&catalog))
                .unwrap();
        assert_eq!(overridden.dimensions(4000, 2000), (800, 400));
        assert_eq!(overridden.record()["maxImageBytes"], 600000);
        assert_eq!(overridden.record()["catalogResize"]["maxBytes"], 400000);
        let capped=Policy::parse(&json!({"maxRequestImageBytes":80,"requestImageBudgetCount":2,"requestImageMaxBytes":100})).unwrap().bind(None).unwrap();
        assert_eq!(capped.record()["maxImageBytes"], 30);
        assert_eq!(capped.record()["imageTargetBytes"], 30);
    }
    #[test]
    fn malformed_and_inert_policy_names_fail_before_model_binding() {
        for fields in [
            json!({"maxRequestImageBytes":0}),
            json!({"maxRequestImages":0}),
            json!({"maxRequestImages":3,"imageOffloadCountQuantum":4}),
            json!({"maxRequestImageBytes":79}),
            json!({"requestImageBudgetCount":0}),
            json!({"requestImagePixelBudget":1.5}),
            json!({"requestImageMaxDimension":null}),
            json!({"requestImageMaxBytes":9007199254740992u64}),
        ] {
            assert!(Policy::parse(&fields).is_err(), "{fields}");
        }
        assert!(Policy::default()
            .bind(Some(&json!({"maxBytes":3})))
            .is_err());
    }
}

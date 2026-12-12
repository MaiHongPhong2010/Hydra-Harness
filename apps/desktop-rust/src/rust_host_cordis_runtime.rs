//! Dispatch read-only Cordis queries through the running Host and Client registries.

use std::time::Duration;

use super::*;
use crate::cordis_tools::{
    self, ConfigEntry, ConfigStatus, Error, HostSnapshot, Platform, Request,
};

// An unattended Client cannot hold an Agent step open indefinitely.
const CLIENT_QUERY_DEADLINE: Duration = Duration::from_secs(30);

impl Chat {
    pub(super) async fn cordis_tool_rows(
        &self,
        step: &Step<'_>,
        call: &str,
        seq: Value,
        arguments: &str,
        cancel: &watch::Receiver<bool>,
    ) -> (Vec<Row>, Option<Change>, Option<Value>) {
        let request = serde_json::from_str(arguments)
            .map_err(|_| {
                Error::new(
                    "INSPECT_INVALID_INPUT",
                    "Cordis arguments must be valid JSON",
                )
            })
            .and_then(|arguments| cordis_tools::parse(&arguments));
        let outcome = match &request {
            Ok(request) => self.inspect_cordis(step, request, cancel).await,
            Err(error) => Err(Error::new(error.code, &error.message)),
        };
        let (text, value, error) = match outcome {
            Ok(value) => (cordis_tools::render(&value), Some(value), None),
            Err(error) => (error.message, None, Some(json!({"code":error.code}))),
        };
        let mut result = tool_result(step.turn, step.number, call, seq, &text, error.is_some());
        if let Ok(request) = request {
            result.1["meta"] = json!({"presentation":cordis_tools::presentation(&request)});
        }
        if let Some(error) = error {
            result.1["error"] = error;
        }
        (vec![result], None, value)
    }

    async fn inspect_cordis(
        &self,
        step: &Step<'_>,
        request: &Request,
        cancel: &watch::Receiver<bool>,
    ) -> Result<Value, Error> {
        if *cancel.borrow() {
            return Err(Error::new("ABORTED", "Cordis inspection was cancelled"));
        }
        if let Request::Query(query) = request {
            if query.platform == Platform::Client {
                let data = self
                    .inspection
                    .query(
                        step.session,
                        &query.provider,
                        &query.method,
                        query.input.clone(),
                        CLIENT_QUERY_DEADLINE,
                        cancel,
                        &self.host,
                    )
                    .await
                    .map_err(|error| {
                        let code = if *cancel.borrow() {
                            "ABORTED"
                        } else {
                            "INSPECT_CLIENT_QUERY_FAILED"
                        };
                        Error::new(code, error.to_string())
                    })?;
                return Ok(
                    json!({"platform":"client","provider":query.provider,"method":query.method,"data":data}),
                );
            }
        }
        let configs = self.cordis_config_entries();
        let client = self.inspection.client_manifest();
        cordis_tools::execute(
            request,
            &HostSnapshot {
                version: env!("CARGO_PKG_VERSION"),
                tools: step.direct_tools,
                configs: Some(&configs),
                client_providers: client.as_ref().and_then(Value::as_array).map(Vec::as_slice),
            },
        )
    }

    fn cordis_config_entries(&self) -> Vec<ConfigEntry> {
        let mut entries = Vec::new();
        for plugin in NativePlugin::ALL {
            let enabled = self.native_plugins.enabled(plugin);
            let declared = entries.len();
            for namespace in plugin
                .namespaces()
                .iter()
                .filter_map(|name| Namespace::parse(name))
            {
                entries.push(ConfigEntry {
                    id: namespace.name().into(),
                    patch_id: namespace.name().into(),
                    name: plugin.module().into(),
                    status: if enabled {
                        ConfigStatus::Schema
                    } else {
                        ConfigStatus::Inactive
                    },
                    schema: enabled.then(|| namespace.schema()),
                    accepts_missing: true,
                    limitations: Vec::new(),
                    package_dir: None,
                });
            }
            if entries.len() == declared {
                entries.push(ConfigEntry {
                    id: plugin.module().into(),
                    patch_id: plugin.module().into(),
                    name: plugin.module().into(),
                    status: if enabled {
                        ConfigStatus::Absent
                    } else {
                        ConfigStatus::Inactive
                    },
                    schema: None,
                    accepts_missing: enabled,
                    limitations: Vec::new(),
                    package_dir: None,
                });
            }
        }
        entries
    }
}

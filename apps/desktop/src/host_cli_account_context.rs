//! Required model context for local vendor CLIs, recorded in the Session before use.

use super::super::cli_account_config::is_executable;
use super::super::cli_accounts::Method;
use super::super::context::Context;
use super::*;
use serde_json::Value;
use std::path::Path;

const SOURCE: &str = "hydra-native:cli-accounts";

impl Chat {
    pub fn watch_connector_accounts(&self) -> watch::Receiver<()> {
        self.connector_account_changes.subscribe()
    }

    pub async fn connector_account_snapshot(&self) -> Value {
        let mut result = self
            .connector_accounts_rpc(Method::List, &json!({}), "")
            .await;
        if result["ok"] == true {
            result["value"].take()
        } else {
            json!({"accounts":[]})
        }
    }

    pub async fn connector_accounts_rpc(
        &self,
        method: Method,
        payload: &Value,
        origin: &str,
    ) -> Value {
        let cli = |method, payload: &Value| match &self.cli_accounts {
            Some(registry) => registry.rpc(method, payload),
            None => super::super::cli_accounts::unavailable(),
        };
        let mcp_id = payload["id"]
            .as_str()
            .and_then(|key| key.strip_prefix("mcp:"));
        let list = matches!(method, Method::List);
        if !list && mcp_id.is_none() {
            let result = cli(method, payload);
            if result["ok"] != true || !self.native_plugins.enabled(NativePlugin::Mcp) {
                return result;
            }
            return self.append_mcp_accounts(result).await;
        }
        if !self.native_plugins.enabled(NativePlugin::Mcp) {
            return cli(method, payload);
        }
        if list {
            if !payload.as_object().is_some_and(serde_json::Map::is_empty) {
                return bad_request("Expected an empty account list request.");
            }
        } else {
            let _disk = self.disk.lock().await;
            let Ok(bindings) = self.mcp.oauth_bindings().await else {
                return internal("Could not load managed MCP accounts.");
            };
            let Some(binding) = bindings
                .iter()
                .find(|binding| Some(binding.name()) == mcp_id)
            else {
                return failure(
                    "connector-account-not-found",
                    "Connector account was not found.",
                    json!({}),
                );
            };
            let action = match method {
                Method::Start => {
                    let Ok(request) = serde_json::from_value::<McpStart>(payload.clone()) else {
                        return bad_request("Expected a connector and operation ID.");
                    };
                    match request.operation.as_str() {
                        "connect" | "reconnect" => {
                            self.mcp.oauth.start(binding, origin).await.map(|_| ())
                        }
                        "sign-out" if request.confirmed => {
                            let result = self.mcp.oauth.sign_out(binding).await;
                            if result.is_ok() {
                                self.mcp.retire_oauth(binding).await;
                            }
                            result
                        }
                        "sign-out" => {
                            return failure(
                                "confirmation-required",
                                "Confirm signing out of this account.",
                                json!({}),
                            )
                        }
                        "retry" => {
                            drop(_disk);
                            self.mcp.retry_oauth(binding).await
                        }
                        _ => {
                            return failure(
                                "operation-not-found",
                                "Connector operation was not found.",
                                json!({}),
                            )
                        }
                    }
                }
                Method::Cancel => {
                    let Ok(request) = serde_json::from_value::<McpCancel>(payload.clone()) else {
                        return bad_request("Expected a connector and active operation ID.");
                    };
                    self.mcp
                        .oauth
                        .cancel(binding, request.operation_id)
                        .await
                        .map(|_| ())
                }
                Method::List => unreachable!(),
            };
            if let Err(message) = action {
                let code = if matches!(method, Method::Cancel) {
                    "operation-not-active"
                } else {
                    "mcp-authorization-unavailable"
                };
                return failure(code, message, json!({}));
            }
        }
        let mut result = cli(Method::List, &json!({}));
        if self.cli_accounts.is_none() {
            result = ok(json!({"accounts":[]}));
        }
        self.append_mcp_accounts(result).await
    }

    async fn append_mcp_accounts(&self, mut result: Value) -> Value {
        if let Some(accounts) = result["value"]["accounts"].as_array_mut() {
            if let Ok(bindings) = self.mcp.oauth_bindings().await {
                for binding in &bindings {
                    let account = match self.mcp.connectors().vendor(binding.name()) {
                        Some(vendor) => {
                            self.mcp.oauth.connector_account_view(binding, vendor).await
                        }
                        None => self.mcp.account_view(binding).await,
                    };
                    accounts.push(account);
                }
            }
        }
        result
    }

    pub async fn mcp_oauth_callback(&self, callback_url: &str) -> bool {
        self.native_plugins.enabled(NativePlugin::Mcp)
            && self.mcp.oauth_bindings().await.is_ok()
            && self.mcp.oauth.callback(callback_url).await
    }

    pub(super) async fn record_cli_account_context(
        &self,
        id: &str,
        writer: &Arc<Mutex<Writer>>,
        cancel: &watch::Receiver<bool>,
    ) -> io::Result<()> {
        let definitions = self
            .cli_accounts
            .as_ref()
            .map_or_else(Vec::new, |accounts| accounts.definitions());
        let sections = if definitions.is_empty() {
            Vec::new()
        } else {
            tokio::task::spawn_blocking(move || {
                definitions
                    .iter()
                    .filter_map(|(definition, adapter)| {
                        (is_executable(&definition.executable) && adapter.ready()).then(|| {
                            json!({
                                "name":format!("{}:cli", definition.id),
                                "text":instructions(definition),
                            })
                        })
                    })
                    .collect::<Vec<_>>()
            })
            .await?
        };
        if *cancel.borrow() || !changed(&writer.lock().unwrap().context, &sections) {
            return Ok(());
        }
        let _disk = self.disk.lock().await;
        if !*cancel.borrow() && changed(&writer.lock().unwrap().context, &sections) {
            let row = (
                "user/message",
                message(sections),
                json!({"surfaceOp":"append"}),
            );
            self.commit_locked_with_time(id, writer, vec![row], None, Some(cancel.clone()))
                .await?;
        }
        Ok(())
    }
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct McpStart {
    #[serde(rename = "id")]
    _id: String,
    operation: String,
    #[serde(default)]
    confirmed: bool,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct McpCancel {
    #[serde(rename = "id")]
    _id: String,
    operation_id: Uuid,
}

fn changed(context: &Context, sections: &[Value]) -> bool {
    let prior = context.nodes().iter().rev().find_map(|node| {
        let message = &node.event["data"];
        (node.event["type"] == "user/message"
            && message["source"]["kind"] == "plugin"
            && message["source"]["plugin"] == SOURCE
            && message["source"]["form"] == "snapshot")
            .then(|| message["source"]["sections"].as_array().map(Vec::as_slice))
            .flatten()
    });
    prior.map_or(!sections.is_empty(), |prior| sections != prior)
}

fn instructions(definition: &super::super::cli_account_config::Account) -> String {
    let executable = quote(&definition.executable);
    let invoke = if cfg!(windows) {
        format!("& {executable}")
    } else {
        executable
    };
    let mut text = format!(
        "{} CLI: run {} with {invoke}. The bare name can resolve to another installation.",
        definition.title,
        json!(definition.program)
    );
    if definition.scripts {
        let directory = quote(
            definition
                .executable
                .parent()
                .expect("absolute executable has a directory"),
        );
        let prefix = if cfg!(windows) {
            format!("$env:PATH = {directory} + ';' + $env:PATH")
        } else {
            format!("PATH={directory}:\"$PATH\"")
        };
        text.push_str(&format!(
            " Scripts for this connector can use {prefix} within their command invocation."
        ));
    }
    text
}

fn quote(path: &Path) -> String {
    let path = path.to_string_lossy();
    let apostrophe = if cfg!(windows) { "''" } else { "'\\''" };
    format!("'{}'", path.replace('\'', apostrophe))
}

fn message(sections: Vec<Value>) -> Value {
    let text = if sections.is_empty() {
        "No registered connector CLI is currently available.".to_owned()
    } else {
        sections
            .iter()
            .filter_map(|section| section["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n")
    };
    json!({"role":"user","id":uuid::Uuid::new_v4().to_string(),
        "content":[{"type":"text","text":format!("Current connector CLI context. This snapshot supersedes earlier connector CLI snapshots.\n\n{text}")}],
        "source":{"kind":"plugin","plugin":SOURCE,"form":"snapshot","sections":sections},
    })
}

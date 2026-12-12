//! Profile-owned hosted MCP registrations with stable account and tool names.

use super::{documents, mcp, mcp::oauth::Connector};
use serde::Deserialize;
use serde_json::{Map, Value};
use std::io;

pub(super) const NAMESPACE: &str = "mcp-connectors";
const VENDORS: [Connector; 2] = [Connector::Linear, Connector::Notion];

/// Determines how a named connector's granted tools appear in an Agent.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "kebab-case")]
pub(super) enum ToolLoading {
    Eager,
    #[default]
    OnDemand,
}

#[derive(Clone)]
struct Registration {
    vendor: Connector,
    url: String,
    loading: ToolLoading,
}

/// Registrations owned by one MCP Host.
#[derive(Clone, Default)]
pub(super) struct Config(Vec<Registration>);

impl Connector {
    pub fn server_name(self) -> &'static str {
        match self {
            Self::Linear => "linear",
            Self::Notion => "notion",
        }
    }

    pub fn package_alias(self) -> &'static str {
        match self {
            Self::Linear => "@deepseek-ai/dsh-linear",
            Self::Notion => "@deepseek-ai/dsh-notion",
        }
    }

    pub(super) fn credential_key(self) -> &'static str {
        match self {
            Self::Linear => "mcp-client/linear",
            Self::Notion => "mcp-client/notion",
        }
    }

    fn endpoint(self) -> &'static str {
        match self {
            Self::Linear => "https://mcp.linear.app/mcp",
            Self::Notion => "https://mcp.notion.com/mcp",
        }
    }
}

pub(super) fn vendor_for_package(package: &str) -> Option<&'static str> {
    VENDORS
        .into_iter()
        .find(|vendor| vendor.package_alias() == package)
        .map(Connector::server_name)
}

pub(super) fn parse(raw: &Map<String, Value>) -> io::Result<Config> {
    let mut registrations = Vec::with_capacity(raw.len());
    for (name, value) in raw {
        let vendor = VENDORS
            .into_iter()
            .find(|vendor| vendor.server_name() == name)
            .ok_or_else(|| documents::invalid("unknown managed MCP connector"))?;
        let object = value
            .as_object()
            .filter(|object| {
                object
                    .keys()
                    .all(|key| matches!(key.as_str(), "url" | "toolLoading"))
            })
            .ok_or_else(|| documents::invalid("invalid managed MCP connector options"))?;
        let url = object
            .get("url")
            .map(|value| {
                value
                    .as_str()
                    .ok_or_else(|| documents::invalid("invalid MCP connector URL"))
            })
            .transpose()?
            .unwrap_or_else(|| vendor.endpoint());
        let loading = object
            .get("toolLoading")
            .map(|value| {
                serde_json::from_value(value.clone())
                    .map_err(|_| documents::invalid("invalid MCP connector toolLoading"))
            })
            .transpose()?
            .unwrap_or_default();
        registrations.push(Registration {
            vendor,
            url: mcp::managed_endpoint(url)
                .ok_or_else(|| documents::invalid("invalid MCP connector URL"))?,
            loading,
        });
    }
    Ok(Config(registrations))
}

impl Config {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn vendor(&self, name: &str) -> Option<Connector> {
        self.0
            .iter()
            .map(|entry| entry.vendor)
            .find(|vendor| vendor.server_name() == name)
    }

    pub fn definitions(&self) -> Vec<mcp::Server> {
        self.0
            .iter()
            .map(|entry| mcp::registered_connector(entry.vendor, entry.loading, &entry.url))
            .collect()
    }

    pub fn check_names<'a>(&self, names: impl IntoIterator<Item = &'a str>) -> io::Result<()> {
        if names.into_iter().any(|name| self.vendor(name).is_some()) {
            return Err(documents::invalid(
                "MCP server name is reserved by a managed connector",
            ));
        }
        Ok(())
    }

    pub fn check_rows(&self, rows: &[Value]) -> io::Result<()> {
        self.check_names(rows.iter().filter_map(|row| row["name"].as_str()))?;
        if rows.iter().any(|row| {
            row["oauth"]["credentialKey"].as_str().is_some_and(|key| {
                self.0
                    .iter()
                    .any(|entry| entry.vendor.credential_key() == key)
            })
        }) {
            return Err(documents::invalid(
                "MCP OAuth credential key is reserved by a managed connector",
            ));
        }
        Ok(())
    }
}

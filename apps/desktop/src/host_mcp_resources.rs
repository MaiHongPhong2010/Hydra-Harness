//! Shared MCP resource tools preserve canonical JSON and omit inline blobs from model text.

use serde_json::{json, Map, Value};
use std::io;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Tool {
    List,
    Templates,
    Read,
}

impl Tool {
    pub const ALL: [Self; 3] = [Self::List, Self::Templates, Self::Read];

    pub fn name(self) -> &'static str {
        match self {
            Self::List => "list_mcp_resources",
            Self::Templates => "list_mcp_resource_templates",
            Self::Read => "read_mcp_resource",
        }
    }

    pub fn schema(self) -> Value {
        let description = match self {
            Self::List => "List resources available from an MCP server.",
            Self::Templates => "List parameterized resource URI templates from an MCP server.",
            Self::Read => "Read an MCP resource by URI from the named server. Use a listed URI or an expanded resource template.",
        };
        let mut properties = json!({
            "server":{"type":"string","description":"Configured MCP server name."}
        });
        let required = match self {
            Self::List | Self::Templates => {
                properties["cursor"] = json!({"type":"string","description":"Continuation cursor returned by this server."});
                json!(["server"])
            }
            Self::Read => {
                properties["uri"] = json!({"type":"string","description":"Resource URI to read."});
                json!(["server", "uri"])
            }
        };
        json!({"name":self.name(),"description":description,"parameters":{
            "type":"object","additionalProperties":false,"properties":properties,"required":required
        }})
    }

    /// Keep an omitted cursor distinct from an explicitly supplied page, including an empty cursor.
    pub fn parse(self, arguments: &str) -> io::Result<Request> {
        let value: Value = serde_json::from_str(arguments).map_err(|_| invalid())?;
        let fields = value.as_object().ok_or_else(invalid)?;
        let optional = match self {
            Self::List | Self::Templates => "cursor",
            Self::Read => "uri",
        };
        if fields.keys().any(|key| key != "server" && key != optional) {
            return Err(invalid());
        }
        let server = string(fields, "server")?.to_owned();
        let operation = match self {
            Self::List | Self::Templates => {
                let cursor = fields
                    .get("cursor")
                    .map(|value| value.as_str().map(str::to_owned).ok_or_else(invalid))
                    .transpose()?;
                match self {
                    Self::List => Operation::List { cursor },
                    Self::Templates => Operation::Templates { cursor },
                    Self::Read => unreachable!("list operations own the cursor"),
                }
            }
            Self::Read => Operation::Read {
                uri: string(fields, "uri")?.to_owned(),
            },
        };
        Ok(Request { server, operation })
    }
}

#[derive(Debug, Eq, PartialEq)]
pub(super) struct Request {
    pub server: String,
    pub operation: Operation,
}

#[derive(Debug, Eq, PartialEq)]
pub(super) enum Operation {
    /// No cursor collects all server pages; a supplied cursor requests one page.
    List {
        cursor: Option<String>,
    },
    Templates {
        cursor: Option<String>,
    },
    Read {
        uri: String,
    },
}

fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        "Invalid MCP resource arguments.",
    )
}

fn string<'a>(fields: &'a Map<String, Value>, key: &str) -> io::Result<&'a str> {
    fields.get(key).and_then(Value::as_str).ok_or_else(invalid)
}

/// Render the server's complete JSON as text without modifying its programmatic value.
pub(super) fn render(server: &str, value: &Value) -> String {
    format!("MCP server: {server}\n{}", display_value(value))
}

fn display_value(value: &Value) -> Value {
    match value {
        Value::Array(items) => Value::Array(items.iter().map(display_value).collect()),
        Value::Object(fields) => Value::Object(
            fields
                .iter()
                .map(|(key, value)| {
                    let displayed = match (key.as_str(), value) {
                        ("blob", Value::String(blob)) => json!(format!(
                            "[binary resource: {} base64 characters; available to programmatic callers]",
                            blob.encode_utf16().count()
                        )),
                        _ => display_value(value),
                    };
                    (key.clone(), displayed)
                })
                .collect(),
        ),
        _ => value.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cursor_absence_and_explicit_pages_remain_distinct_and_opaque() {
        for tool in [Tool::List, Tool::Templates] {
            let absent = tool.parse(r#"{"server":"docs"}"#).unwrap();
            let empty = tool.parse(r#"{"server":"docs","cursor":""}"#).unwrap();
            let opaque = tool
                .parse(r#"{"server":"docs","cursor":"next+/= page"}"#)
                .unwrap();
            let cursor = |request: Request| match request.operation {
                Operation::List { cursor } | Operation::Templates { cursor } => cursor,
                Operation::Read { .. } => panic!("expected list operation"),
            };
            assert_eq!(absent.server, "docs");
            assert_eq!(cursor(absent), None);
            assert_eq!(cursor(empty), Some(String::new()));
            assert_eq!(cursor(opaque), Some("next+/= page".into()));
            assert!(tool.parse(r#"{"server":"docs","cursor":null}"#).is_err());
        }
        assert_eq!(
            Tool::Read
                .parse(r#"{"server":"docs","uri":"docs://guide/{key}?a=1"}"#)
                .unwrap(),
            Request {
                server: "docs".into(),
                operation: Operation::Read {
                    uri: "docs://guide/{key}?a=1".into()
                }
            }
        );
    }

    #[test]
    fn invalid_requests_do_not_echo_server_data_or_unknown_fields() {
        for (tool, arguments) in [
            (Tool::List, "not JSON"),
            (Tool::List, "[]"),
            (Tool::List, r#"{"server":null}"#),
            (Tool::List, r#"{"server":"secret","cursor":4}"#),
            (Tool::List, r#"{"server":"secret","uri":"private"}"#),
            (Tool::Read, r#"{"uri":"private"}"#),
            (Tool::Read, r#"{"server":"secret"}"#),
            (Tool::Read, r#"{"server":"secret","uri":null}"#),
            (
                Tool::Read,
                r#"{"server":"secret","uri":"private","cursor":"secret"}"#,
            ),
        ] {
            let error = tool.parse(arguments).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
            assert_eq!(error.to_string(), "Invalid MCP resource arguments.");
        }
    }

    #[test]
    fn resource_text_masks_nested_binary_fields_and_preserves_canonical_json() {
        let value = json!({"contents":[
            {"uri":"docs://text","mimeType":"text/plain","text":"Read this guide."},
            {"uri":"docs://binary","mimeType":"application/octet-stream","blob":"AQIDBA=="},
            {"nested":{"blob":"🦀"},"blob":null}
        ],"nextCursor":"opaque+/= page"});
        let original = value.clone();
        let displayed = render("docs", &value);
        let (attribution, body) = displayed.split_once('\n').unwrap();
        assert_eq!(attribution, "MCP server: docs");
        assert!(!body.contains("AQIDBA=="));
        assert!(!body.contains('🦀'));
        let rendered: Value = serde_json::from_str(body).unwrap();
        assert_eq!(rendered["contents"][0], value["contents"][0]);
        assert_eq!(
            rendered["contents"][1]["blob"],
            "[binary resource: 8 base64 characters; available to programmatic callers]"
        );
        assert_eq!(
            rendered["contents"][2]["nested"]["blob"],
            "[binary resource: 2 base64 characters; available to programmatic callers]"
        );
        assert!(rendered["contents"][2]["blob"].is_null());
        assert_eq!(rendered["nextCursor"], "opaque+/= page");
        assert_eq!(value, original);
    }
}

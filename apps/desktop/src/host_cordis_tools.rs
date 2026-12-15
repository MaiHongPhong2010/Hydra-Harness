//! Read-only Cordis inspection from DeepSeek da0d9842537f4ce472691d53ad9467eaa5a0b0a8.
//! Callers supply the current Agent's direct tools and the running Host's Config declarations.

use serde_json::{json, Map, Value};
use std::fmt;

pub(super) const NAME: &str = "cordis_inspect";
const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Platform {
    Host,
    Client,
}
impl Platform {
    pub fn name(self) -> &'static str {
        match self {
            Self::Host => "host",
            Self::Client => "client",
        }
    }
}

#[derive(Clone, Debug)]
pub(super) enum Request {
    Directory,
    Query(Query),
}
#[derive(Clone, Debug)]
pub(super) struct Query {
    pub platform: Platform,
    pub provider: String,
    pub method: String,
    pub input: Option<Value>,
}

#[derive(Debug)]
pub(super) struct Error {
    pub code: &'static str,
    pub message: String,
}
impl Error {
    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}
impl fmt::Display for Error {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}
impl std::error::Error for Error {}
fn invalid(message: impl Into<String>) -> Error {
    Error::new("INSPECT_INVALID_INPUT", message)
}

/// A declaration projected from one real Host entry; this type carries no effective settings.
pub(super) struct ConfigEntry {
    pub id: String,
    pub patch_id: String,
    pub name: String,
    pub status: ConfigStatus,
    pub schema: Option<Value>,
    pub accepts_missing: bool,
    pub limitations: Vec<String>,
    pub package_dir: Option<String>,
}
#[derive(Clone, Copy)]
pub(super) enum ConfigStatus {
    Schema,
    Absent,
    Inactive,
}
impl ConfigStatus {
    fn name(self) -> &'static str {
        match self {
            Self::Schema => "schema",
            Self::Absent => "absent",
            Self::Inactive => "inactive",
        }
    }
}
impl ConfigEntry {
    fn listing(&self) -> Value {
        json!({"id":self.id,"patchId":self.patch_id,"name":self.name,"status":self.status.name()})
    }
    fn exact(&self) -> Value {
        let mut result = self.listing();
        if let Some(directory) = &self.package_dir {
            result["packageDir"] = json!(directory);
        }
        if matches!(self.status, ConfigStatus::Schema) {
            if let Some(schema) = &self.schema {
                result["schema"] = schema.clone();
                result["acceptsMissing"] = json!(self.accepts_missing);
                result["limitations"] = json!(self.limitations);
            }
        }
        result
    }
}

pub(super) struct HostSnapshot<'a> {
    pub version: &'a str,
    /// Actual direct-call schemas: a PTC caller supplies only its program entry and direct tools.
    pub tools: &'a [Value],
    /// None means this Host has no running composition whose entries it can inspect.
    pub configs: Option<&'a [ConfigEntry]>,
    /// Complete validated manifest last mirrored by the existing Client inspection owner.
    pub client_providers: Option<&'a [Value]>,
}

pub(super) fn schema() -> Value {
    json!({"name":NAME,"description":"Inspect runtime APIs before writing or configuring plugins. Omit query to discover providers, methods, and input schemas; then query an exact entry from that directory. Read-only: cannot invoke business Service methods or modify the runtime. Client queries require a connected page.","parameters":{"type":"object","properties":{"query":{"type":"object","additionalProperties":false,"properties":{"platform":{"type":"string","enum":["host","client"],"description":"Provider platform."},"provider":{"type":"string","description":"Provider ID from the directory."},"method":{"type":"string","description":"Method name from the directory."},"input":{}},"required":["platform","provider","method"]}},"required":[]}})
}

pub(super) fn parse(arguments: &Value) -> Result<Request, Error> {
    let fields = arguments
        .as_object()
        .ok_or_else(|| invalid("Cordis inspection arguments must be an object"))?;
    let Some(query) = fields.get("query") else {
        return Ok(Request::Directory);
    };
    let query = query
        .as_object()
        .ok_or_else(|| invalid("query must be an object"))?;
    reject_unknown(query, &["platform", "provider", "method", "input"])?;
    let platform = match text(query, "platform")?.as_str() {
        "host" => Platform::Host,
        "client" => Platform::Client,
        _ => return Err(invalid("platform must be host or client")),
    };
    Ok(Request::Query(Query {
        platform,
        provider: text(query, "provider")?,
        method: text(query, "method")?,
        input: query.get("input").cloned(),
    }))
}

pub(super) fn presentation(request: &Request) -> Value {
    let title = match request {
        Request::Directory => "List Cordis Inspect Providers".into(),
        Request::Query(query) => format!(
            "Query Cordis {} {}.{}",
            query.platform.name(),
            query.provider,
            query.method
        ),
    };
    json!({"card":"generic","kind":"read","title":title})
}
pub(super) fn render(value: &Value) -> String {
    serde_json::to_string_pretty(value).expect("inspection results are JSON")
}

/// Execute native read providers. Client queries remain owned by the asynchronous page bridge.
pub(super) fn execute(request: &Request, host: &HostSnapshot<'_>) -> Result<Value, Error> {
    let Request::Query(query) = request else {
        return Ok(json!({"providers":directory(host)}));
    };
    if query.platform == Platform::Client {
        return Err(Error::new("INSPECT_CLIENT_UNAVAILABLE","Client inspection requires a responding Harness page. Open or reconnect the Harness page, then retry."));
    }
    let method = match query.provider.as_str() {
        "Config" => "listConfigs",
        "Runtime" => "getVersion",
        "Tool" => "listTools",
        _ => {
            return Err(Error::new(
                "INSPECT_PROVIDER_NOT_FOUND",
                format!(
                    "Host Cordis inspect provider {:?} is not registered",
                    query.provider
                ),
            ))
        }
    };
    if query.method != method {
        return Err(Error::new(
            "INSPECT_METHOD_NOT_FOUND",
            format!(
                "unknown {} inspect method {:?}",
                query.provider, query.method
            ),
        ));
    }
    let data = match query.provider.as_str() {
        "Config" => query_configs(host.configs, &query.input)?,
        "Runtime" => {
            empty_input(&query.input)?;
            json!({"version":host.version})
        }
        "Tool" => {
            empty_input(&query.input)?;
            json!({"tools":host.tools})
        }
        _ => unreachable!("provider was resolved above"),
    };
    Ok(json!({"platform":"host","provider":query.provider,"method":query.method,"data":data}))
}

fn directory(host: &HostSnapshot<'_>) -> Vec<Value> {
    let empty = json!({"type":"object","properties":{},"additionalProperties":false});
    let mut providers=vec![
        provider("Config","Progressive live plugin Config discovery: paged entry directory with schema status, then one entry's exact JSON Schema.","listConfigs",json!({"type":"object","properties":{"entry":{"type":"string","description":"Exact Loader entry id from the directory; returns that entry's projected Config schema."},"name":{"type":"string","description":"Exact plugin package name; limits the directory to its entries."},"offset":{"type":"number","description":"Zero-based directory offset; defaults to 0."},"limit":{"type":"number","description":"Directory page size, from 1 to 100; defaults to 25."}},"additionalProperties":false})),
        provider("Runtime","Running Harness version.","getVersion",empty.clone()),
        provider("Tool","Tools the requesting Agent can call directly in its current presentation.","listTools",empty),
    ];
    for manifest in host.client_providers.unwrap_or_default() {
        let mut manifest = manifest.clone();
        manifest["platform"] = json!("client");
        providers.push(manifest);
    }
    providers
}
fn provider(id: &str, description: &str, method: &str, input: Value) -> Value {
    json!({"platform":"host","id":id,"description":description,"methods":[{"name":method,"description":description,"inputSchema":input,"outputSchema":{"description":"JSON data owned by this inspect provider."}}]})
}
fn empty_input(input: &Option<Value>) -> Result<(), Error> {
    match input {
        None | Some(Value::Null) => Ok(()),
        Some(Value::Object(fields)) if fields.is_empty() => Ok(()),
        _ => Err(invalid(
            "this inspect method accepts only an empty input object",
        )),
    }
}
fn query_configs(entries: Option<&[ConfigEntry]>, input: &Option<Value>) -> Result<Value, Error> {
    let entries = entries.ok_or_else(|| {
        Error::new(
            "TOOL_CONTEXT_UNAVAILABLE",
            "Config inspection requires the composition that mounted this Host",
        )
    })?;
    let empty = Map::new();
    let fields = match input {
        None | Some(Value::Null) => &empty,
        Some(Value::Object(fields)) => fields,
        _ => return Err(invalid("Config input must be an object")),
    };
    reject_unknown(fields, &["entry", "name", "offset", "limit"])?;
    let entry = optional_text(fields, "entry")?;
    let name = optional_text(fields, "name")?;
    let offset = integer(fields, "offset", 0)?;
    let limit = integer(fields, "limit", 25)?;
    if !(1..=100).contains(&limit) {
        return Err(invalid("limit must be an integer from 1 to 100"));
    }
    if let Some(id) = entry {
        return entries
            .iter()
            .find(|entry| entry.id == id)
            .map(ConfigEntry::exact)
            .ok_or_else(|| {
                Error::new(
                    "INSPECT_TARGET_NOT_FOUND",
                    format!("unknown entry id {id:?}"),
                )
            });
    }
    let matching: Vec<_> = entries
        .iter()
        .filter(|entry| name.as_ref().is_none_or(|name| entry.name == *name))
        .collect();
    let page: Vec<_> = matching
        .iter()
        .skip(offset)
        .take(limit)
        .map(|entry| entry.listing())
        .collect();
    let end = offset.saturating_add(page.len());
    Ok(
        json!({"entries":page,"total":matching.len(),"nextOffset":if end<matching.len(){Some(end)}else{None}}),
    )
}
fn text(fields: &Map<String, Value>, key: &str) -> Result<String, Error> {
    fields
        .get(key)
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| invalid(format!("{key} must be a string")))
}
fn optional_text(fields: &Map<String, Value>, key: &str) -> Result<Option<String>, Error> {
    fields
        .get(key)
        .map(|_| {
            let value = text(fields, key)?;
            if value.is_empty() {
                Err(invalid(format!("{key} must be a non-empty string")))
            } else {
                Ok(value)
            }
        })
        .transpose()
}
fn integer(fields: &Map<String, Value>, key: &str, default: usize) -> Result<usize, Error> {
    fields
        .get(key)
        .map(|value| {
            value
                .as_u64()
                .filter(|value| *value <= MAX_SAFE_INTEGER)
                .and_then(|value| usize::try_from(value).ok())
                .ok_or_else(|| invalid(format!("{key} must be a non-negative integer")))
        })
        .unwrap_or(Ok(default))
}
fn reject_unknown(fields: &Map<String, Value>, allowed: &[&str]) -> Result<(), Error> {
    if fields.keys().any(|key| !allowed.contains(&key.as_str())) {
        Err(invalid("unknown inspect query field"))
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn entry(id: &str, status: ConfigStatus) -> ConfigEntry {
        ConfigEntry {
            id: id.into(),
            patch_id: id.into(),
            name: "hydra-native:example".into(),
            status,
            schema: Some(
                json!({"type":"object","properties":{"enabled":{"type":"boolean"}},"additionalProperties":false}),
            ),
            accepts_missing: true,
            limitations: vec![],
            package_dir: None,
        }
    }
    fn query(provider: &str, method: &str, input: Value) -> Request {
        parse(
            &json!({"query":{"platform":"host","provider":provider,"method":method,"input":input}}),
        )
        .unwrap()
    }
    #[test]
    fn canonical_directory_query_and_rendering_keep_one_read_only_tool() {
        let host = HostSnapshot {
            version: "1.2.3",
            tools: &[],
            configs: Some(&[]),
            client_providers: None,
        };
        assert!(matches!(parse(&json!({})).unwrap(), Request::Directory));
        assert_eq!(
            presentation(&Request::Directory)["title"],
            "List Cordis Inspect Providers"
        );
        let request = query("Runtime", "getVersion", json!({}));
        let value = execute(&request, &host).unwrap();
        assert_eq!(
            value,
            json!({"platform":"host","provider":"Runtime","method":"getVersion","data":{"version":"1.2.3"}})
        );
        assert_eq!(
            presentation(&request)["title"],
            "Query Cordis host Runtime.getVersion"
        );
        assert!(render(&value).contains('\n'));
        assert_eq!(
            execute(&Request::Directory, &host).unwrap()["providers"]
                .as_array()
                .unwrap()
                .len(),
            3
        );
        assert_eq!(schema()["name"], NAME);
    }
    #[test]
    fn direct_tool_snapshot_never_expands_a_ptc_catalog() {
        let tools = [json!({"name":"python","parameters":{"type":"object"}})];
        let host = HostSnapshot {
            version: "v",
            tools: &tools,
            configs: None,
            client_providers: None,
        };
        assert_eq!(
            execute(&query("Tool", "listTools", json!({})), &host).unwrap()["data"]["tools"],
            json!(tools)
        );
        assert_eq!(
            execute(&query("Config", "listConfigs", json!({})), &host)
                .unwrap_err()
                .code,
            "TOOL_CONTEXT_UNAVAILABLE"
        );
    }
    #[test]
    fn configs_page_actual_entries_and_expose_declarations_without_values() {
        let entries = [
            entry("one", ConfigStatus::Schema),
            entry("two", ConfigStatus::Inactive),
            entry("three", ConfigStatus::Absent),
        ];
        let host = HostSnapshot {
            version: "v",
            tools: &[],
            configs: Some(&entries),
            client_providers: None,
        };
        let page = execute(&query("Config", "listConfigs", json!({"limit":1})), &host).unwrap();
        assert_eq!(page["data"]["total"], 3);
        assert_eq!(page["data"]["nextOffset"], 1);
        assert_eq!(page["data"]["entries"][0]["patchId"], "one");
        assert!(page["data"]["entries"][0].get("schema").is_none());
        let exact = execute(
            &query("Config", "listConfigs", json!({"entry":"one"})),
            &host,
        )
        .unwrap();
        assert_eq!(
            exact["data"]["schema"]["properties"]["enabled"]["type"],
            "boolean"
        );
        assert!(exact["data"].get("value").is_none());
        assert!(exact["data"].get("user").is_none());
        let inactive = execute(
            &query("Config", "listConfigs", json!({"entry":"two"})),
            &host,
        )
        .unwrap();
        assert!(inactive["data"].get("schema").is_none());
        assert_eq!(
            execute(
                &query("Config", "listConfigs", json!({"name":"missing"})),
                &host
            )
            .unwrap()["data"],
            json!({"entries":[],"total":0,"nextOffset":null})
        );
    }
    #[test]
    fn invalid_inputs_and_unknown_targets_reject_before_provider_execution() {
        let host = HostSnapshot {
            version: "v",
            tools: &[],
            configs: Some(&[]),
            client_providers: None,
        };
        for input in [
            json!({"offset":-1}),
            json!({"offset":1.5}),
            json!({"limit":0}),
            json!({"limit":101}),
            json!({"entry":""}),
            json!({"values":true}),
        ] {
            assert_eq!(
                execute(&query("Config", "listConfigs", input), &host)
                    .unwrap_err()
                    .code,
                "INSPECT_INVALID_INPUT"
            );
        }
        assert_eq!(
            execute(
                &query("Config", "listConfigs", json!({"entry":"unknown"})),
                &host
            )
            .unwrap_err()
            .code,
            "INSPECT_TARGET_NOT_FOUND"
        );
        assert_eq!(
            execute(&query("Tool", "execute", json!({})), &host)
                .unwrap_err()
                .code,
            "INSPECT_METHOD_NOT_FOUND"
        );
        assert_eq!(
            execute(&query("Service", "call", json!({})), &host)
                .unwrap_err()
                .code,
            "INSPECT_PROVIDER_NOT_FOUND"
        );
        assert!(parse(&json!({"query":null})).is_err());
        assert!(parse(&json!({"query":{"platform":"host","provider":"Tool","method":"listTools","execute":true}})).is_err());
    }
    #[test]
    fn mirrored_client_directory_is_real_but_does_not_fabricate_a_query_result() {
        let clients =
            [json!({"id":"Slots","description":"Live page","methods":[{"name":"listSlots"}]})];
        let host = HostSnapshot {
            version: "v",
            tools: &[],
            configs: None,
            client_providers: Some(&clients),
        };
        let providers = execute(&Request::Directory, &host).unwrap();
        assert_eq!(providers["providers"][3]["platform"], "client");
        let request =
            parse(&json!({"query":{"platform":"client","provider":"Slots","method":"listSlots"}}))
                .unwrap();
        assert_eq!(
            execute(&request, &host).unwrap_err().code,
            "INSPECT_CLIENT_UNAVAILABLE"
        );
    }
}

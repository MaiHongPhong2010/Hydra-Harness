//! Claude and Codex MCP adapters for the native transport and connector account manager.
use super::*;
use reqwest::Url;

const NO_ENV: &str = "Imported servers cannot request access to arbitrary environment variables.";
const NO_OAUTH: &str = "The requested OAuth client settings are unavailable in this Host.";

pub(super) struct Normalized {
    pub row: Value,
    pub unsupported: Option<&'static str>,
}

pub(super) fn field<'a>(config: &'a Value, keys: &[&str]) -> io::Result<Option<&'a Value>> {
    let mut matches = keys.iter().filter_map(|key| config.get(key));
    let first = matches.next();
    if matches.next().is_some() {
        return Err(documents::invalid("conflicting MCP field aliases"));
    }
    Ok(first)
}

fn string(value: &Value) -> io::Result<&str> {
    value
        .as_str()
        .filter(|s| !s.trim().is_empty() && !s.chars().any(char::is_control))
        .ok_or_else(invalid)
}

fn oauth(config: &Value, identity: &str, raw: &str, result: &mut Normalized) -> io::Result<()> {
    let options = config.get("oauth");
    let resource = field(config, &["oauth_resource", "oauthResource"])?;
    let mut scope = field(config, &["scope", "scopes"])?;
    if options.is_none() && resource.is_none() && scope.is_none() {
        return Ok(());
    }
    let endpoint = mcp::managed_endpoint(string(&config["url"])?)
        .ok_or_else(|| documents::invalid("MCP OAuth requires HTTPS or a loopback endpoint"))?;
    if let Some(resource) = resource {
        let audience = mcp::managed_endpoint(string(resource)?).ok_or_else(invalid)?;
        if endpoint != audience {
            if Url::parse(&endpoint).map_err(|_| invalid())?.origin()
                != Url::parse(&audience).map_err(|_| invalid())?.origin()
            {
                return Err(documents::invalid(
                    "MCP OAuth resource belongs to another origin",
                ));
            }
            result.unsupported =
                Some("The requested OAuth resource differs from the MCP endpoint.");
        }
    }
    let key = hex(&Sha256::digest(serde_json::to_vec(&(identity, raw))?));
    let mut auth = json!({"credentialKey":format!("mcp-client/plugin-{key}")});
    if let Some(options) = options {
        let map = options.as_object().ok_or_else(invalid)?;
        if field(options, &["credentialKey", "credential_key"])?.is_some() {
            return Err(documents::invalid(
                "an imported server cannot choose a credential key",
            ));
        }
        if let Some(id) = field(options, &["clientId", "client_id"])? {
            auth["clientId"] = json!(string(id)?);
        }
        if let Some(nested) = field(options, &["scope", "scopes"])? {
            if scope.is_some() {
                return Err(invalid());
            }
            scope = Some(nested);
        }
        if map
            .keys()
            .any(|key| !matches!(key.as_str(), "clientId" | "client_id" | "scope" | "scopes"))
        {
            result.unsupported = Some(NO_OAUTH);
        }
    }
    if let Some(value) = scope {
        let scopes = if let Some(scopes) = value.as_array() {
            let scopes = scopes.iter().map(string).collect::<io::Result<Vec<_>>>()?;
            if scopes.iter().any(|s| s.contains(' ')) {
                return Err(invalid());
            }
            scopes.join(" ")
        } else {
            string(value)?.to_owned()
        };
        if !scopes.is_empty() {
            auth["scope"] = json!(scopes);
        }
    }
    result.row["oauth"] = auth;
    Ok(())
}

fn expand(value: &str, root: &Path, data: &Path) -> String {
    value
        .replace("${CLAUDE_PLUGIN_ROOT}", &root.to_string_lossy())
        .replace("${PLUGIN_ROOT}", &root.to_string_lossy())
        .replace("${CLAUDE_PLUGIN_DATA}", &data.to_string_lossy())
        .replace("${PLUGIN_DATA}", &data.to_string_lossy())
}

pub(super) fn normalize(
    files: &WorkspaceFiles,
    root: &Path,
    data: &Path,
    identity: &str,
    raw: &str,
    config: &Value,
) -> io::Result<Normalized> {
    if !config.is_object() || raw.trim().is_empty() || raw.chars().any(char::is_control) {
        return Err(invalid());
    }
    let digest = |s: &str| hex(&Sha256::digest(serde_json::to_vec(s).unwrap()));
    let name = format!("p{}-{}", &digest(identity)[..10], &digest(raw)[..10]);
    let kind = field(config, &["type", "transport"])?
        .map(string)
        .transpose()?
        .map(|s| s.trim().to_ascii_lowercase());
    let http = match kind.as_deref() {
        Some("stdio") => false,
        Some("streamable-http" | "streamable_http" | "http") => true,
        None => config.get("url").is_some(),
        _ => return Err(documents::invalid("unsupported MCP transport")),
    };
    let mut result = Normalized {
        row: json!({"name":name,"pluginServerName":raw}),
        unsupported: None,
    };
    if let Some(value) = field(config, &["toolCallTimeoutMs", "tool_timeout_sec"])? {
        let seconds = config.get("tool_timeout_sec").is_some();
        let ms = value.as_f64().ok_or_else(invalid)? * if seconds { 1000.0 } else { 1.0 };
        if ms <= 0. || ms > i32::MAX as f64 || (!seconds && ms.fract() != 0.) {
            return Err(invalid());
        }
        result.row["toolCallTimeoutMs"] = json!(ms.ceil() as u64);
    }
    let has = |keys: &[&str]| keys.iter().any(|key| config.get(*key).is_some());
    if has(&[
        "enabled_tools",
        "disabled_tools",
        "enabledTools",
        "disabledTools",
    ]) {
        result.unsupported = Some("This server requires an unsupported tool filter.");
    }
    if has(&["env_vars", "envVars", "env_http_headers", "envHttpHeaders"]) {
        result.unsupported = Some(NO_ENV);
    }
    let bearer = field(config, &["bearer_token_env_var", "bearerTokenEnvVar"])?;
    let headers = field(config, &["headers", "http_headers", "httpHeaders"])?;
    if http {
        if has(&["command", "args", "cwd", "env"]) {
            return Err(invalid());
        }
        result.row["transport"] = json!("streamable-http");
        result.row["url"] = json!(string(&config["url"])?);
        let mut map = Map::new();
        if let Some(headers) = headers {
            for (key, value) in headers.as_object().ok_or_else(invalid)? {
                let normalized = key.to_ascii_lowercase();
                if map.contains_key(&normalized)
                    || (bearer.is_some() && normalized == "authorization")
                {
                    return Err(invalid());
                }
                if value.as_str().ok_or_else(invalid)?.contains("${") {
                    result.unsupported = Some(NO_ENV);
                }
                map.insert(normalized, value.clone());
            }
        }
        result.row["headers"] = Value::Object(map);
        if let Some(token) = bearer {
            result.row["bearerTokenEnvVar"] = json!(string(token)?);
        }
        oauth(config, identity, raw, &mut result)?;
    } else {
        if headers.is_some()
            || bearer.is_some()
            || has(&[
                "url",
                "oauth",
                "oauth_resource",
                "oauthResource",
                "scope",
                "scopes",
                "env_http_headers",
                "envHttpHeaders",
            ])
        {
            return Err(documents::invalid(
                "MCP HTTP options require HTTP transport",
            ));
        }
        let cwd = inside(
            root,
            &expand(
                config.get("cwd").map(string).transpose()?.unwrap_or("."),
                root,
                data,
            ),
        )?;
        files.open_private_directory(&cwd, false)?;
        let replace = |item: &Value| -> io::Result<Value> {
            Ok(json!(expand(
                item.as_str().ok_or_else(invalid)?,
                root,
                data
            )))
        };
        let args = config
            .get("args")
            .map(|args| {
                args.as_array()
                    .ok_or_else(invalid)?
                    .iter()
                    .map(replace)
                    .collect::<io::Result<Vec<_>>>()
            })
            .transpose()?
            .unwrap_or_default();
        let mut env = Map::new();
        if let Some(values) = config.get("env") {
            for (key, value) in values.as_object().ok_or_else(invalid)? {
                let expanded = replace(value)?;
                if expanded.as_str().is_some_and(|s| s.contains("${")) {
                    result.unsupported = Some(NO_ENV);
                }
                env.insert(key.clone(), expanded);
            }
        }
        result.row["transport"] = json!("stdio");
        result.row["command"] = replace(&config["command"])?;
        result.row["args"] = json!(args);
        result.row["env"] = Value::Object(env);
        result.row["cwd"] = json!(cwd);
    }
    Ok(result)
}

impl Definition {
    pub(super) async fn view(
        &self,
        entry: &Entry,
        runtime: &mcp::Runtime,
        active: bool,
    ) -> io::Result<Value> {
        let oauth = self.row.get("oauth").is_some();
        let server = (entry.supported && self.unsupported.is_none())
            .then(|| entry.server(self))
            .transpose()?;
        let auth = match &server {
            None => "unsupported",
            Some(server) if active && oauth => runtime.imported_authentication(server).await,
            Some(_) if oauth => "required",
            Some(_) if self.row["transport"] == "stdio" => "not-applicable",
            Some(_) => "unknown",
        };
        let (state, tools) = match &server {
            Some(server) if active && (!oauth || auth == "connected") => {
                runtime.imported_status(server).await
            }
            None if active => ("failed", Vec::new()),
            _ => ("not-started", Vec::new()),
        };
        let mode = if oauth {
            "oauth"
        } else if self.row.get("bearerTokenEnvVar").is_some() {
            "bearer"
        } else if self.row["headers"]
            .as_object()
            .is_some_and(|v| !v.is_empty())
        {
            "headers"
        } else {
            "none"
        };
        let mut view = json!({"name":self.name,"enabled":self.enabled,"startupState":state,
       "authenticationState":auth,"authMode":mode,"defaultToolsApprovalMode":self.policy.default_tools_approval_mode,
       "toolApproval":self.policy.tool_approval,"tools":tools});
        if let Some(transport) = self.row.get("transport") {
            view["transport"] = transport.clone();
        }
        if let Some(origin) = self.row["url"]
            .as_str()
            .and_then(|u| Url::parse(u).ok())
            .map(|url| url.origin().ascii_serialization())
        {
            view["endpointOrigin"] = json!(origin);
        }
        if oauth && server.is_some() {
            view["accountId"] = json!(format!(
                "mcp:{}",
                self.row["name"].as_str().ok_or_else(invalid)?
            ));
        }
        if let Some(detail) = self.unsupported {
            view["detail"] = json!(detail);
        }
        Ok(view)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn parse(identity: &str, config: Value) -> io::Result<Normalized> {
        let dir = tempfile::tempdir()?;
        let files = WorkspaceFiles::open(dir.path().to_owned())?;
        normalize(
            &files,
            &files.root,
            &files.root.join("data"),
            identity,
            "weather.api",
            &config,
        )
    }
    #[test]
    fn normalizes_scopes_and_separates_account_keys() {
        let config = json!({"url":"https://mcp.figma.com/mcp","oauth_resource":"https://mcp.figma.com/mcp","oauth":{"client_id":"weather"},"scopes":["read","write"],"tool_timeout_sec":1.25});
        let a = parse("first", config.clone()).unwrap();
        let b = parse("second", config).unwrap();
        assert!(a.unsupported.is_none());
        assert_eq!(a.row["oauth"]["scope"], "read write");
        assert_eq!(a.row["oauth"]["clientId"], "weather");
        assert_eq!(a.row["toolCallTimeoutMs"], 1250);
        assert_ne!(
            a.row["oauth"]["credentialKey"],
            b.row["oauth"]["credentialKey"]
        );
    }
    #[test]
    fn refuses_ambiguous_or_unsafe_declarations() {
        for config in [
            json!({"url":"https://example.org","oauth":{"credentialKey":"mine"}}),
            json!({"url":"https://example.org","oauth_resource":"https://other.example.org"}),
            json!({"url":"https://u@example.org","oauth":{}}),
            json!({"url":"https://example.org","http_headers":{},"headers":{}}),
            json!({"url":"https://example.org","command":"node"}),
            json!({"command":"node","cwd":"../outside"}),
            json!({"command":"node","tool_timeout_sec":0}),
        ] {
            assert!(parse("a", config).is_err());
        }
    }
    #[test]
    fn preserves_unavailable_servers_without_oauth_secrets() {
        for config in [
            json!({"url":"https://example.org","oauth":{"client_secret":"never-export"}}),
            json!({"url":"https://example.org/mcp","oauth_resource":"https://example.org"}),
            json!({"command":"node","env_vars":["HOME"]}),
            json!({"url":"https://example.org","enabled_tools":["read"]}),
        ] {
            let server = parse("a", config).unwrap();
            assert!(server.unsupported.is_some());
            assert!(!server.row.to_string().contains("never-export"));
        }
    }
    #[test]
    fn expands_both_plugin_roots() {
        let row=parse("a",json!({"command":"node","args":["${CLAUDE_PLUGIN_ROOT}","${PLUGIN_DATA}"],"cwd":"${PLUGIN_ROOT}","env":{"CACHE":"${CLAUDE_PLUGIN_DATA}"}})).unwrap().row;
        let root = Path::new(row["args"][0].as_str().unwrap());
        assert!(root.is_absolute());
        assert_eq!(Path::new(row["cwd"].as_str().unwrap()), root);
        assert_eq!(row["env"]["CACHE"], row["args"][1]);
        assert!(row["args"][1].as_str().unwrap().ends_with("data"));
    }
}

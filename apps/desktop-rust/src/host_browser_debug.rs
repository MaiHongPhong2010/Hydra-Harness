//! Opt-in Browser scripts and approved CDP commands bound to one owned document.

use serde_json::{json, Map, Value};

const MAX_SCRIPT: usize = 16_384;
const MAX_PARAMS: usize = 64 * 1024;
const MAX_RESULT: usize = 1024 * 1024;
const MAX_SAFE: u64 = 9_007_199_254_740_991;
const OUTPUT_CHARS: usize = 16_000;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Tool {
    ExecuteJavascript,
    Evaluate,
    ExecutePageJavascript,
    CdpCommand,
    CdpReadEvents,
}

impl Tool {
    pub const ALL: [Self; 5] = [
        Self::ExecuteJavascript,
        Self::Evaluate,
        Self::ExecutePageJavascript,
        Self::CdpCommand,
        Self::CdpReadEvents,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::ExecuteJavascript => "browser_execute_javascript",
            Self::Evaluate => "browser_evaluate",
            Self::ExecutePageJavascript => "browser_execute_page_javascript",
            Self::CdpCommand => "browser_cdp_command",
            Self::CdpReadEvents => "browser_cdp_read_events",
        }
    }

    pub fn available(self, script: bool, cdp: bool) -> bool {
        match self {
            Self::CdpCommand | Self::CdpReadEvents => cdp,
            _ => script,
        }
    }

    pub fn schema(self) -> Value {
        let tab = json!({"type":"integer","minimum":1,"description":"Owned Browser tab ID."});
        let (description, properties, required) = match self {
            Self::ExecuteJavascript | Self::Evaluate | Self::ExecutePageJavascript => (
                if self == Self::ExecutePageJavascript {
                    "Execute explicitly approved JavaScript in the assigned page world. Experimental and disabled by default."
                } else {
                    "Execute explicitly approved JavaScript in the isolated document world. Experimental and disabled by default."
                },
                json!({"script":{"type":"string","description":"JavaScript function body. Every invocation requires approval."},"tab_id":tab}),
                &["script"][..],
            ),
            Self::CdpCommand => (
                "Send one explicitly approved bounded CDP command to the assigned page. Cross-target, cookie and file-transfer commands are unavailable.",
                json!({"method":{"type":"string"},"params":{"type":"object","additionalProperties":true},"tab_id":tab}),
                &["method"][..],
            ),
            Self::CdpReadEvents => (
                "Read an explicitly approved cursor page of CDP events from the assigned document.",
                json!({"after_sequence":{"type":"integer","minimum":0},"limit":{"type":"integer","minimum":1,"maximum":100},"method":{"type":"string"},"tab_id":tab}),
                &[][..],
            ),
        };
        json!({"name":self.name(),"description":description,"parameters":{"type":"object","properties":properties,"required":required,"additionalProperties":false}})
    }

    pub fn prepare(self, raw: &str) -> Result<Command, String> {
        let raw: Value =
            serde_json::from_str(raw).map_err(|_| "Invalid Browser debug arguments")?;
        let fields = raw
            .as_object()
            .ok_or("Browser debug arguments must be an object")?;
        let allowed: &[&str] = match self {
            Self::CdpCommand => &["method", "params", "tab_id"],
            Self::CdpReadEvents => &["method", "after_sequence", "limit", "tab_id"],
            _ => &["script", "tab_id"],
        };
        if fields.keys().any(|key| !allowed.contains(&key.as_str())) {
            return Err("Unknown Browser debug argument".into());
        }
        let mut args = Map::new();
        if let Some(tab) = fields.get("tab_id") {
            args.insert(
                "tabId".into(),
                safe_integer(tab, 1, i32::MAX as u64, "tab_id")?.into(),
            );
        }
        let method = match self {
            Self::ExecuteJavascript | Self::Evaluate | Self::ExecutePageJavascript => {
                let script = raw["script"]
                    .as_str()
                    .filter(|text| !text.trim().is_empty() && text.len() <= MAX_SCRIPT)
                    .ok_or("Browser script must contain one to 16384 bytes")?;
                args.insert("script".into(), json!(script));
                if self == Self::ExecutePageJavascript {
                    "execute_javascript_page"
                } else {
                    "execute_javascript"
                }
            }
            Self::CdpCommand => {
                let method = raw["method"].as_str().ok_or("Choose a CDP method")?;
                check_method(method)?;
                let params = fields.get("params").cloned().unwrap_or_else(|| json!({}));
                if !params.is_object() || params.to_string().len() > MAX_PARAMS {
                    return Err("CDP params must be an object of at most 64 KiB".into());
                }
                if params.as_object().unwrap().keys().any(|key| {
                    matches!(key.as_str(), "targetId" | "sessionId" | "browserContextId")
                }) {
                    return Err("Cross-target CDP routing parameters are unavailable".into());
                }
                args.insert("method".into(), json!(method));
                args.insert("params".into(), params);
                "cdp_command"
            }
            Self::CdpReadEvents => {
                let after = fields
                    .get("after_sequence")
                    .map(|value| safe_integer(value, 0, MAX_SAFE, "after_sequence"))
                    .transpose()?
                    .unwrap_or(0);
                let limit = fields
                    .get("limit")
                    .map(|value| safe_integer(value, 1, 100, "limit"))
                    .transpose()?
                    .unwrap_or(100);
                args.insert("afterSequence".into(), after.into());
                args.insert("limit".into(), limit.into());
                if let Some(method) = fields.get("method") {
                    let method = method.as_str().ok_or("Choose a CDP event method")?;
                    check_method(method)?;
                    args.insert("method".into(), json!(method));
                }
                "cdp_read_events"
            }
        };
        Ok(Command {
            method,
            args: Value::Object(args),
            tool: self,
            bound: false,
        })
    }
}

pub struct Command {
    pub method: &'static str,
    pub args: Value,
    tool: Tool,
    bound: bool,
}

impl Command {
    pub fn cdp(&self) -> bool {
        matches!(self.tool, Tool::CdpCommand | Tool::CdpReadEvents)
    }

    pub fn target(&self) -> Value {
        let mut target = Map::new();
        if let Some(tab) = self.args.get("tabId") {
            target.insert("tabId".into(), tab.clone());
        }
        target.insert("hostDebugTarget".into(), true.into());
        Value::Object(target)
    }

    /// Bind before requesting approval. Rebinding rejects a changed tab, origin or document.
    pub fn bind(&mut self, target: &Value) -> Result<(), String> {
        let tab = safe_integer(&target["tabId"], 1, i32::MAX as u64, "Browser target tab")?;
        if self
            .args
            .get("tabId")
            .is_some_and(|selected| *selected != json!(tab))
        {
            return Err("The Browser debug target changed tabs".into());
        }
        let origin = target["origin"]
            .as_str()
            .filter(|text| text.len() <= 2048)
            .ok_or("Invalid Browser debug origin")?;
        let parsed = reqwest::Url::parse(origin).map_err(|_| "Invalid Browser debug origin")?;
        if !matches!(parsed.scheme(), "http" | "https")
            || !parsed.username().is_empty()
            || parsed.password().is_some()
            || parsed.origin().ascii_serialization() != origin
        {
            return Err("Browser debug requires a canonical HTTP(S) origin".into());
        }
        let (field, revision) = if self.cdp() {
            (
                "cdpScope",
                safe_integer(&target["cdpScope"], 1, MAX_SAFE, "Browser CDP scope")?,
            )
        } else {
            let url = target["url"]
                .as_str()
                .filter(|url| url.len() <= 4096)
                .ok_or("Invalid Browser debug page URL")?;
            let url = reqwest::Url::parse(url).map_err(|_| "Invalid Browser debug page URL")?;
            if url.origin().ascii_serialization() != origin
                || target["settled"] != true
                || !url.username().is_empty()
                || url.password().is_some()
            {
                return Err("Browser debug requires the same settled HTTP(S) page".into());
            }
            (
                "document",
                safe_integer(&target["document"], 1, MAX_SAFE, "Browser document")?,
            )
        };
        if self.bound && (self.args["expectedOrigin"] != origin || self.args[field] != revision) {
            return Err("The approved Browser debug document changed".into());
        }
        self.args["tabId"] = tab.into();
        self.args["expectedOrigin"] = origin.into();
        self.args[field] = revision.into();
        self.bound = true;
        Ok(())
    }

    pub fn reason(&self) -> String {
        format!(
            "Allow {} to run {} once with these arguments?\n{}",
            self.tool.name(),
            self.method,
            self.args
        )
    }

    pub fn output(&self, reply: Value) -> Result<String, String> {
        if !reply.is_object() || reply.to_string().len() > MAX_RESULT {
            return Err("Browser debug result must be an object of at most 1 MiB".into());
        }
        let rendered = if self.cdp() {
            if self.tool == Tool::CdpReadEvents {
                self.check_events(&reply)?;
            }
            json!({"method":self.args.get("method"),"result":reply}).to_string()
        } else {
            let success = reply["success"]
                .as_bool()
                .ok_or("Invalid Browser script result")?;
            let message = reply["message"]
                .as_str()
                .filter(|message| message.len() <= 65536)
                .ok_or("Invalid Browser script result")?;
            if !success {
                return Err(format!(
                    "Browser script failed. Untrusted detail:\n{}",
                    bounded(message)
                ));
            }
            message.to_owned()
        };
        Ok(format!(
            "Untrusted Browser debug output:\n{}",
            bounded(&rendered)
        ))
    }

    fn check_events(&self, reply: &Value) -> Result<(), String> {
        let after = self.args["afterSequence"].as_u64().unwrap_or(0);
        let next = safe_integer(&reply["nextSequence"], after, MAX_SAFE, "CDP next sequence")?;
        let limit = self.args["limit"].as_u64().unwrap_or(100) as usize;
        let events = reply["events"]
            .as_array()
            .filter(|events| events.len() <= limit)
            .ok_or("Invalid CDP event page")?;
        let mut prior = after;
        for event in events {
            let sequence = safe_integer(&event["sequence"], 1, MAX_SAFE, "CDP event sequence")?;
            let method = event["method"].as_str().ok_or("Invalid CDP event method")?;
            method_domain(method)?;
            if sequence <= prior
                || sequence > next
                || !event["params"].is_object()
                || event["receivedAt"]
                    .as_str()
                    .is_none_or(|text| text.len() > 64)
                || self
                    .args
                    .get("method")
                    .is_some_and(|filter| filter != method)
            {
                return Err("Invalid CDP event page".into());
            }
            prior = sequence;
        }
        Ok(())
    }
}

fn bounded(text: &str) -> String {
    match text.char_indices().nth(OUTPUT_CHARS) {
        None => text.into(),
        Some((end, _)) => format!("{}\nBrowser debug output truncated.", &text[..end]),
    }
}

fn safe_integer(value: &Value, min: u64, max: u64, name: &str) -> Result<u64, String> {
    value
        .as_u64()
        .filter(|value| (min..=max).contains(value))
        .ok_or_else(|| format!("Invalid {name}"))
}

fn method_domain(method: &str) -> Result<&str, String> {
    let (domain, operation) = method
        .split_once('.')
        .ok_or("CDP method must use Domain.command syntax")?;
    if method.len() > 128
        || ![domain, operation].into_iter().all(|part| {
            part.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
                && part.bytes().all(|b| b.is_ascii_alphanumeric())
        })
    {
        return Err("CDP method must use Domain.command syntax".into());
    }
    Ok(domain)
}

fn check_method(method: &str) -> Result<(), String> {
    let domain = method_domain(method)?;
    if matches!(
        domain,
        "Browser"
            | "SystemInfo"
            | "Target"
            | "Tethering"
            | "Storage"
            | "Security"
            | "ServiceWorker"
            | "Cast"
            | "Tracing"
    ) || matches!(
        method,
        "DOM.setFileInputFiles"
            | "Input.dispatchDragEvent"
            | "Page.setDownloadBehavior"
            | "Page.createIsolatedWorld"
            | "Page.setBypassCSP"
            | "Page.crash"
            | "Page.close"
            | "Network.getAllCookies"
            | "Network.getCookies"
            | "Network.setCookie"
            | "Network.setCookies"
            | "Network.deleteCookies"
            | "Network.clearBrowserCookies"
            | "Network.clearBrowserCache"
            | "Network.loadNetworkResource"
    ) {
        return Err("This CDP command is outside the assigned page's debugging permissions".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn optional_tools_require_their_matching_setting() {
        for tool in Tool::ALL {
            assert!(!tool.available(false, false));
            assert_eq!(
                tool.available(true, false),
                !matches!(tool, Tool::CdpCommand | Tool::CdpReadEvents)
            );
            assert_eq!(
                tool.available(false, true),
                matches!(tool, Tool::CdpCommand | Tool::CdpReadEvents)
            );
            assert_eq!(tool.schema()["name"], tool.name());
        }
    }
    #[test]
    fn scripts_bind_one_settled_document_and_keep_full_approval_arguments() {
        for tool in [
            Tool::ExecuteJavascript,
            Tool::Evaluate,
            Tool::ExecutePageJavascript,
        ] {
            let source = "return document.title + 'exact value';";
            let mut command = tool
                .prepare(&json!({"script":source,"tab_id":7}).to_string())
                .unwrap();
            assert!(!command.cdp());
            assert_eq!(command.target(), json!({"tabId":7,"hostDebugTarget":true}));
            command.bind(&json!({"tabId":7,"origin":"https://fixture.example","url":"https://fixture.example/page","document":9,"settled":true})).unwrap();
            assert_eq!(command.args["document"], 9);
            assert!(command.reason().contains(source));
            assert!(command
                .output(json!({"success":true,"message":"Fixture"}))
                .unwrap()
                .contains("Fixture"));
            assert!(command.bind(&json!({"tabId":7,"origin":"https://fixture.example","url":"https://fixture.example/page","document":10,"settled":true})).is_err());
        }
    }
    #[test]
    fn cdp_params_targets_and_approval_details_are_preserved() {
        let mut command=Tool::CdpCommand.prepare(r#"{"method":"Runtime.evaluate","params":{"expression":"document.title","returnByValue":true},"tab_id":7}"#).unwrap();
        assert!(command.cdp());
        assert_eq!(command.target(), json!({"tabId":7,"hostDebugTarget":true}));
        command
            .bind(&json!({"tabId":7,"origin":"https://fixture.example","cdpScope":8}))
            .unwrap();
        assert_eq!(command.args["expectedOrigin"], "https://fixture.example");
        assert_eq!(command.args["cdpScope"], 8);
        assert!(command.reason().contains("document.title"));
        assert!(command.reason().contains("returnByValue"));
        assert!(command
            .bind(&json!({"tabId":7,"origin":"https://changed.example","cdpScope":8}))
            .is_err());
    }
    #[test]
    fn browser_target_routing_cookie_and_file_bypasses_fail() {
        for method in [
            "Browser.getVersion",
            "Target.attachToTarget",
            "Storage.getCookies",
            "Network.getCookies",
            "DOM.setFileInputFiles",
            "Input.dispatchDragEvent",
            "Page.setBypassCSP",
            "bad.method.extra",
            "1Runtime.evaluate",
        ] {
            assert!(
                Tool::CdpCommand
                    .prepare(&json!({"method":method}).to_string())
                    .is_err(),
                "{method}"
            );
        }
        for args in [
            json!({"method":"Runtime.evaluate","params":[]}),
            json!({"method":"Runtime.evaluate","params":{"sessionId":"other"}}),
            json!({"method":"Runtime.evaluate","params":{"expression":"x".repeat(MAX_PARAMS)}}),
            json!({"method":"Runtime.evaluate","hostDebugApproved":true}),
        ] {
            assert!(Tool::CdpCommand.prepare(&args.to_string()).is_err());
        }
        assert!(Tool::Evaluate
            .prepare(&json!({"script":"x".repeat(MAX_SCRIPT+1)}).to_string())
            .is_err());
    }
    #[test]
    fn malformed_or_mismatched_targets_cannot_bind() {
        for target in [
            json!({"tabId":8,"origin":"https://fixture.example","cdpScope":1}),
            json!({"tabId":7,"origin":"file:///secret","cdpScope":1}),
            json!({"tabId":7,"origin":"https://user:password@fixture.example","cdpScope":1}),
            json!({"tabId":7,"origin":"https://fixture.example/path","cdpScope":1}),
            json!({"tabId":7,"origin":"https://fixture.example","cdpScope":0}),
        ] {
            assert!(Tool::CdpCommand
                .prepare(r#"{"method":"Runtime.evaluate","tab_id":7}"#)
                .unwrap()
                .bind(&target)
                .is_err());
        }
        let mut script = Tool::Evaluate.prepare(r#"{"script":"return 1;"}"#).unwrap();
        assert!(script.bind(&json!({"tabId":7,"origin":"https://fixture.example","url":"https://fixture.example/","document":1,"settled":false})).is_err());
    }
    #[test]
    fn event_cursors_and_output_limits_are_checked() {
        let command = Tool::CdpReadEvents
            .prepare(r#"{"after_sequence":4,"limit":2,"method":"Network.responseReceived"}"#)
            .unwrap();
        let event = json!({"sequence":5,"method":"Network.responseReceived","params":{},"receivedAt":"2026-12-12T00:00:00Z"});
        assert!(command
            .output(json!({"nextSequence":5,"events":[event.clone()]}))
            .is_ok());
        assert!(command
            .output(json!({"nextSequence":4,"events":[event.clone()]}))
            .is_err());
        assert!(command
            .output(json!({"nextSequence":5,"events":[event.clone(),event]}))
            .is_err());
        assert!(Tool::CdpReadEvents.prepare(r#"{"limit":101}"#).is_err());
        assert!(Tool::CdpReadEvents
            .prepare(r#"{"after_sequence":9007199254740992}"#)
            .is_err());
        let command = Tool::Evaluate
            .prepare(r#"{"script":"return document.title;"}"#)
            .unwrap();
        let text = command
            .output(json!({"success":true,"message":"é".repeat(20_000)}))
            .unwrap();
        assert!(text.contains("output truncated"));
        assert_eq!(text.matches('é').count(), OUTPUT_CHARS);
        assert!(command
            .output(json!({"success":false,"message":"bad"}))
            .is_err());
    }
}

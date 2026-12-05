//! Bounded, sanitized network metadata from one Agent controller's main document.
use regex::{Regex, RegexBuilder};
use serde_json::{json, Map, Value};
use std::collections::VecDeque;
use tauri::Url;

const MAX_ENTRIES: usize = 100;
const MAX_BYTES: usize = 32 * 1024;
const MAX_READ: usize = 16 * 1024;
pub(super) const MAX_EVENT: usize = 64 * 1024;
pub(super) const EVENTS: [&str; 6] = [
    "Page.frameNavigated", "Network.requestWillBeSent", "Network.requestWillBeSentExtraInfo",
    "Network.responseReceived", "Network.loadingFailed", "Network.loadingFinished",
];
const MAX_ID: usize = 256;
const MAX_INDEX: u64 = 9_007_199_254_740_991;

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Identity {
    frame: String,
    loader: String,
    pub(super) origin: String,
}

fn id(value: &Value) -> Option<&str> {
    value.as_str().filter(|value| {
        !value.is_empty() && value.len() <= MAX_ID && !value.chars().any(char::is_control)
    })
}

fn safe_url(value: &str) -> Option<(String, String)> {
    if value.len() > 2048 {
        return None;
    }
    let mut url = Url::parse(value).ok()?;
    if !matches!(url.scheme(), "http" | "https") {
        return None;
    }
    let origin = url.origin().ascii_serialization();
    url.set_username("").ok()?;
    url.set_password(None).ok()?;
    url.set_query(None);
    url.set_fragment(None);
    Some((origin, url.to_string()))
}

fn safe_headers(value: &Value, response: bool) -> Map<String, Value> {
    let mut headers = Map::new();
    if let Some(object) = value.as_object() {
        for (name, value) in object {
            let name = name.to_ascii_lowercase();
            let allowed = if response {
                matches!(
                    name.as_str(),
                    "content-type" | "content-length" | "cache-control"
                )
            } else {
                matches!(name.as_str(), "accept" | "content-type")
            };
            if let Some(text) = value
                .as_str()
                .filter(|text| allowed && text.len() <= 512 && !text.chars().any(char::is_control))
            {
                headers.insert(name, json!(text));
            }
        }
    }
    headers
}

fn private_headers(value: &Value) -> bool {
    value.as_object().is_some_and(|headers| {
        headers.keys().any(|name| {
            matches!(
                name.to_ascii_lowercase().as_str(),
                "authorization"
                    | "proxy-authorization"
                    | "cookie"
                    | "set-cookie"
                    | "x-api-key"
                    | "x-auth-token"
                    | "x-csrf-token"
                    | "x-xsrf-token"
            )
        })
    })
}

fn text_content_type(headers: &Map<String, Value>) -> bool {
    headers
        .get("content-type")
        .and_then(Value::as_str)
        .is_some_and(|value| {
            let kind = value
                .split(';')
                .next()
                .unwrap_or_default()
                .trim()
                .to_ascii_lowercase();
            kind == "text/plain"
                || kind == "application/json"
                || kind.starts_with("application/") && kind.ends_with("+json")
        })
}

fn post_data_length(headers: &Value) -> Option<u64> {
    let mut values = headers
        .as_object()?
        .iter()
        .filter(|(name, _)| name.eq_ignore_ascii_case("content-length"));
    let length = values
        .next()?
        .1
        .as_str()?
        .parse::<u64>()
        .ok()
        .filter(|length| *length <= MAX_READ as u64)?;
    values
        .all(|(_, value)| {
            value.as_str().and_then(|value| value.parse::<u64>().ok()) == Some(length)
        })
        .then_some(length)
}

#[derive(Clone)]
pub(super) struct BodyPermit {
    token: String,
    connection: String,
    epoch: u64,
    index: u64,
    request: String,
    identity: Identity,
    part: String,
    document: u32,
    revision: u32,
}

impl BodyPermit {
    pub(super) fn protocol(&self) -> (&'static str, &str) {
        (
            if self.part == "request-body" {
                "Network.getRequestPostData"
            } else {
                "Network.getResponseBody"
            },
            &self.request,
        )
    }
}

#[derive(Clone)]
struct Entry {
    index: u64,
    request: String,
    identity: Identity,
    url: String,
    method: String,
    kind: String,
    status: Option<u16>,
    failed: bool,
    has_post_data: bool,
    post_data_length: Option<u64>,
    wire_headers_seen: bool,
    body_blocked: bool,
    finished: bool,
    request_headers: Map<String, Value>,
    response_headers: Map<String, Value>,
}
impl Entry {
    fn details(&self, part: Option<&str>) -> Value {
        match part {
            Some("request-headers") => json!(self.request_headers),
            Some("response-headers") => json!(self.response_headers),
            _ => {
                json!({"index":self.index,"method":self.method,"url":self.url,"status":self.status,
                "failed":self.failed,"requestHeaders":self.request_headers,"responseHeaders":self.response_headers})
            }
        }
    }
    fn bytes(&self) -> usize {
        self.details(None).to_string().len()
            + self.request.len()
            + self.identity.frame.len()
            + self.identity.loader.len()
            + self.identity.origin.len()
            + self.kind.len()
    }
}

#[derive(Default)]
pub(crate) struct State {
    pub(super) epoch: u64,
    frame: String,
    next: u64,
    connection: Option<String>,
    enabled: [bool; 2],
    pub(super) failed: bool,
    pub(super) active: bool,
    entries: VecDeque<Entry>,
    body_permit: Option<BodyPermit>,
    body_receipt: Option<BodyPermit>,
}
impl State {
    pub(super) fn bind_connection(&mut self, connection: &str) {
        if self.connection.as_deref() == Some(connection) {
            return;
        }
        if self
            .connection
            .as_deref()
            .is_some_and(|prior| prior != connection)
        {
            self.suspend();
        }
        self.connection = Some(connection.into());
    }
    pub(crate) fn clear(&mut self) {
        self.entries.clear();
        self.body_permit = None;
        self.body_receipt = None;
    }
    pub(crate) fn suspend(&mut self) {
        self.clear();
        self.active = false;
    }
    pub(super) fn resume(&mut self, identity: &Identity) {
        self.frame = identity.frame.clone();
        self.active = true;
    }
    pub(super) fn begin(&mut self, frame: &str) -> Result<u64, String> {
        if id(&json!(frame)).is_none() {
            return Err("Network observation requires the main document frame".into());
        }
        self.epoch = self
            .epoch
            .checked_add(1)
            .ok_or("Network observation has expired")?;
        self.frame = frame.into();
        self.clear();
        self.enabled = [false; 2];
        self.failed = false;
        self.active = true;
        Ok(self.epoch)
    }
    pub(super) fn enable(&mut self, epoch: u64, method: &str, success: bool) {
        if epoch != self.epoch {
            return;
        }
        if !success {
            self.failed = true;
            self.suspend();
        }
        self.enabled[usize::from(method == "Network.enable")] = success;
    }
    pub(super) fn ready(&self) -> Result<(), String> {
        if self.failed || !self.enabled.iter().all(|enabled| *enabled) {
            return Err("Network observation is unavailable or still starting".into());
        }
        Ok(())
    }
    fn bound(&mut self) {
        while self.entries.len() > MAX_ENTRIES
            || self.entries.iter().map(Entry::bytes).sum::<usize>() > MAX_BYTES
        {
            self.entries.pop_front();
        }
    }
    pub(super) fn observation_lost(&mut self, epoch: u64, method: &str) {
        if epoch == self.epoch && EVENTS.contains(&method) {
            self.suspend();
        }
    }
    pub(super) fn observe(&mut self, epoch: u64, method: &str, payload: &str, origin: Option<&str>) {
        if epoch != self.epoch || !EVENTS.contains(&method) {return;}
        if payload.len() > MAX_EVENT {
            self.observation_lost(epoch, method);
            return;
        }
        match serde_json::from_str::<Value>(payload) {
            Ok(value) => self.event(epoch, method, &value, false, origin),
            Err(_) => self.observation_lost(epoch, method),
        }
    }
    pub(super) fn event(
        &mut self,
        epoch: u64,
        method: &str,
        value: &Value,
        paused: bool,
        origin: Option<&str>,
    ) {
        if epoch != self.epoch {
            return;
        }
        if paused {
            self.suspend();
            return;
        }
        if !self.active || self.failed || !EVENTS.contains(&method) {
            return;
        }
        if method == "Page.frameNavigated" {
            let frame = &value["frame"];
            if let Some(parent) = frame.get("parentId") {
                if id(parent).is_some() && id(&frame["id"]).is_some_and(|frame| frame != self.frame) {return;}
                self.observation_lost(epoch, method);
                return;
            }
            let Some(identity) = identity(frame) else {
                self.observation_lost(epoch, method);
                return;
            };
            self.frame = identity.frame.clone();
            self.entries.retain(|entry| entry.identity == identity);
            return;
        }
        let Some(request) = id(&value["requestId"]) else {
            self.observation_lost(epoch, method);
            return;
        };
        if method == "Network.requestWillBeSent" {
            // Redirect request ids cannot identify a late size event's original hop.
            let tracked = self.entries.iter().any(|entry|entry.request == request);
            let redirected = value.get("redirectResponse").is_some() || tracked;
            self.entries.retain(|entry| entry.request != request);
            let (Some(frame), Some(loader), Some(url), Some(verb)) = (
                id(&value["frameId"]),
                id(&value["loaderId"]),
                value["request"]["url"].as_str(),
                value["request"]["method"].as_str(),
            ) else {
                if tracked {self.observation_lost(epoch, method);}
                return;
            };
            let Some((request_origin, url)) = safe_url(url) else {
                if tracked {self.observation_lost(epoch, method);}
                return;
            };
            if frame != self.frame
                || Some(request_origin.as_str()) != origin
                || verb.len() > 20
                || verb.is_empty()
                || !verb.bytes().all(|byte| byte.is_ascii_uppercase())
                || self.next == MAX_INDEX
            {
                if tracked {self.observation_lost(epoch, method);}
                return;
            }
            self.next += 1;
            self.entries.push_back(Entry {
                index: self.next,
                request: request.into(),
                identity: Identity {
                    frame: frame.into(),
                    loader: loader.into(),
                    origin: request_origin,
                },
                url,
                method: verb.into(),
                kind: value["type"]
                    .as_str()
                    .filter(|kind| kind.len() <= 32)
                    .unwrap_or("Other")
                    .into(),
                status: None,
                failed: false,
                has_post_data: value["request"]["hasPostData"] == true
                    || value["request"]["postData"].is_string(),
                post_data_length: None,
                wire_headers_seen: false,
                body_blocked: redirected || private_headers(&value["request"]["headers"]),
                finished: false,
                request_headers: safe_headers(&value["request"]["headers"], false),
                response_headers: Map::new(),
            });
        } else if method == "Network.requestWillBeSentExtraInfo" {
            // Early or foreign events have no verified request to receive their metadata.
            let Some(entry) = self.entries.iter_mut().find(|entry| entry.request == request
                && entry.identity.frame == self.frame && Some(entry.identity.origin.as_str()) == origin) else {return;};
            let invalid_headers = value["headers"].as_object().is_none_or(|headers|
                headers.is_empty() || headers.values().any(|value| !value.is_string()));
            let contradictory_method = value["headers"].get(":method")
                .is_some_and(|method| method.as_str() != Some(entry.method.as_str()));
            entry.body_blocked |= entry.wire_headers_seen || invalid_headers || contradictory_method
                || private_headers(&value["headers"]);
            entry.wire_headers_seen = true;
            entry.post_data_length = if entry.method == "POST" && entry.has_post_data {
                post_data_length(&value["headers"])
            } else {None};
        } else if method == "Network.responseReceived" {
            let Some(index) = self
                .entries
                .iter()
                .position(|entry| entry.request == request)
            else {
                return;
            };
            let entry = &self.entries[index];
            let valid = value["frameId"] == entry.identity.frame
                && value["loaderId"] == entry.identity.loader
                && Some(entry.identity.origin.as_str()) == origin
                && value["response"]["url"]
                    .as_str()
                    .and_then(safe_url)
                    .is_some_and(|(origin, url)| {
                        origin == entry.identity.origin && url == entry.url
                    });
            if !valid {
                self.observation_lost(epoch, method);
                return;
            }
            let entry = &mut self.entries[index];
            entry.status = value["response"]["status"]
                .as_f64()
                .filter(|status| status.fract() == 0.0 && (100.0..=599.0).contains(status))
                .map(|status| status as u16);
            entry.response_headers = safe_headers(&value["response"]["headers"], true);
            entry.body_blocked |= private_headers(&value["response"]["headers"]);
        } else if method == "Network.loadingFailed" || method == "Network.loadingFinished" {
            if let Some(entry) = self
                .entries
                .iter_mut()
                .find(|entry| entry.request == request)
            {
                entry.failed |= method == "Network.loadingFailed";
                entry.finished = method == "Network.loadingFinished";
            }
        }
        self.bound();
    }

    fn body_entry(&self, proof: &Identity, index: u64, part: &str) -> Result<&Entry, String> {
        self.ready()?;
        let entry = self
            .entries
            .iter()
            .find(|entry| entry.index == index && entry.identity == *proof)
            .filter(|entry| self.active && entry.wire_headers_seen && !entry.failed && !entry.body_blocked)
            .ok_or("Network body inspection is unavailable for this private or expired request")?;
        let eligible = match part {
            "request-body" => {
                entry.method == "POST"
                    && entry.has_post_data
                    && entry.post_data_length.is_some()
                    && text_content_type(&entry.request_headers)
            }
            "response-body" => {
                entry.finished
                    && entry.status.is_some()
                    && text_content_type(&entry.response_headers)
            }
            _ => false,
        };
        if !eligible {
            return Err("Only an available text or JSON body can be approved".into());
        }
        Ok(entry)
    }

    pub(super) fn prepare_body(
        &mut self,
        proof: &Identity,
        connection: &str,
        tab: u32,
        document: u32,
        revision: u32,
        args: &Value,
        token: String,
    ) -> Result<Value, String> {
        self.body_permit = None;
        self.body_receipt = None;
        if revision == u32::MAX {
            return Err("Browser control has expired".into());
        }
        let index = args["index"]
            .as_u64()
            .filter(|index| *index > 0 && *index <= MAX_INDEX)
            .ok_or("Choose an observed request index")?;
        let part = args["part"]
            .as_str()
            .ok_or("Choose a request or response body")?;
        let entry = self.body_entry(proof, index, part)?;
        let result = json!({"tabId":tab,"origin":proof.origin,"document":document,"controlRevision":revision,
            "index":index,"part":part,"url":entry.url,"permit":token});
        self.body_permit = Some(BodyPermit {
            token,
            connection: connection.into(),
            epoch: self.epoch,
            index,
            request: entry.request.clone(),
            identity: proof.clone(),
            part: part.into(),
            document,
            revision,
        });
        Ok(result)
    }

    pub(super) fn consume_body(
        &mut self,
        proof: &Identity,
        connection: &str,
        tab: u32,
        document: u32,
        revision: u32,
        args: &Value,
    ) -> Result<BodyPermit, String> {
        let permit = self
            .body_permit
            .take()
            .ok_or("Body approval is unavailable or already consumed")?;
        if permit.connection != connection
            || permit.document != document
            || permit.revision != revision
            || revision == u32::MAX
            || args["bodyPermit"] != permit.token
            || args["tabId"] != tab
            || args["index"] != permit.index
            || args["part"] != permit.part
            || args["expectedOrigin"] != proof.origin
            || args["expectedDocument"] != document
            || args["expectedControlRevision"] != revision
            || args.as_object().is_none_or(|args| args.len() != 7)
        {
            return Err("The approved network body target changed".into());
        }
        self.validate_body(proof, &permit)?;
        Ok(permit)
    }

    pub(super) fn validate_body(
        &self,
        proof: &Identity,
        permit: &BodyPermit,
    ) -> Result<(), String> {
        if permit.epoch != self.epoch
            || permit.identity != *proof
            || self.body_entry(proof, permit.index, &permit.part)?.request != permit.request
        {
            return Err("The approved network request expired".into());
        }
        Ok(())
    }
    pub(super) fn complete_body(&mut self, permit: BodyPermit) -> Result<(), String> {
        self.validate_body(&permit.identity, &permit)?;
        self.body_receipt = Some(permit);
        Ok(())
    }

    pub(crate) fn check_body_receipt(
        &self,
        connection: &str,
        tab: u32,
        document: u32,
        revision: u32,
        origin: &str,
        args: &Value,
    ) -> Result<(), String> {
        let receipt = self
            .body_receipt
            .as_ref()
            .ok_or("The network body receipt expired")?;
        if receipt.connection != connection
            || receipt.document != document
            || receipt.revision != revision
            || receipt.identity.origin != origin
            || revision == u32::MAX
            || args["metadataOnly"] != true
            || args["bodyPermit"] != receipt.token
            || args["tabId"] != tab
            || args["networkBodyIndex"] != receipt.index
            || args["networkBodyPart"] != receipt.part
            || args["expectedOrigin"] != origin
            || args["expectedDocument"] != document
            || args["expectedControlRevision"] != revision
        {
            return Err(
                "The network body source changed before its result could be released".into(),
            );
        }
        self.validate_body(&receipt.identity, &receipt)
    }

    pub(crate) fn confirm_body(
        &mut self,
        connection: &str,
        tab: u32,
        document: u32,
        revision: u32,
        origin: &str,
        args: &Value,
    ) -> Result<(), String> {
        let result = self.check_body_receipt(connection, tab, document, revision, origin, args);
        self.body_receipt = None;
        result
    }

    pub(super) fn read(
        &self,
        identity: &Identity,
        method: &str,
        args: &Value,
    ) -> Result<Value, String> {
        self.ready()?;
        if !self.active {
            return Err("Network observation is waiting for Agent control".into());
        }
        let current = |entry: &&Entry| entry.identity == *identity;
        let message = if method == "network_requests" {
            let include_static = args["includeStatic"]
                .as_bool()
                .ok_or("Invalid static-resource option")?;
            let filter = args.get("filter").map(url_filter).transpose()?;
            let mut output = String::new();
            for entry in self.entries.iter().filter(current) {
                if filter
                    .as_ref()
                    .is_some_and(|filter| !filter.is_match(&entry.url))
                    || !include_static
                        && !matches!(entry.kind.as_str(), "Document" | "Fetch" | "XHR")
                        && !entry.failed
                        && entry.status.is_some_and(|status| status < 400)
                {
                    continue;
                }
                let status = if entry.failed {
                    "failed".into()
                } else {
                    entry
                        .status
                        .map_or_else(|| "pending".into(), |status| status.to_string())
                };
                let line = format!(
                    "[{}] {} {} {}\n",
                    entry.index, entry.method, entry.url, status
                );
                let notice = "(Output truncated. Narrow the URL filter.)";
                if json!({"success":true,"message":format!("{output}{line}{notice}")})
                    .to_string()
                    .len()
                    > MAX_READ
                {
                    output.push_str(notice);
                    break;
                }
                output.push_str(&line);
            }
            if output.is_empty() {
                "No retained network requests.".into()
            } else {
                output
            }
        } else {
            let index = args["index"]
                .as_u64()
                .filter(|index| *index > 0 && *index <= MAX_INDEX)
                .ok_or("Choose an observed request index")?;
            let part = args
                .get("part")
                .map(|value| value.as_str().ok_or("Invalid network request part"))
                .transpose()?;
            if matches!(part, Some("request-body" | "response-body")) {
                return Err("Network body inspection is unavailable. Only sanitized request and response headers are supported.".into());
            }
            if part.is_some_and(|part| !matches!(part, "request-headers" | "response-headers")) {
                return Err("Invalid network request part".into());
            }
            let Some(entry) = self
                .entries
                .iter()
                .filter(current)
                .find(|entry| entry.index == index)
            else {
                return Ok(
                    json!({"success":false,"message":"Request is unavailable or expired. Read browser_network_requests for current indexes."}),
                );
            };
            entry.details(part).to_string()
        };
        let result = json!({"success":true,"message":message});
        if result.to_string().len() > MAX_READ {
            return Err("Network diagnostic exceeds the bounded read limit".into());
        }
        Ok(result)
    }
}

pub(super) fn identity(frame: &Value) -> Option<Identity> {
    if frame.get("parentId").is_some() {
        return None;
    }
    Some(Identity {
        frame: id(&frame["id"])?.into(),
        loader: id(&frame["loaderId"])?.into(),
        origin: safe_url(frame["url"].as_str()?)?.0,
    })
}

fn url_filter(value: &Value) -> Result<Regex, String> {
    let text = value
        .as_str()
        .filter(|text| !text.trim().is_empty() && text.len() <= 256)
        .ok_or("URL regex must contain 1 to 256 bytes")?;
    let (pattern, flags) = if text.starts_with('/') {
        text.rsplit_once('/')
            .filter(|(pattern, _)| !pattern.is_empty())
            .map_or((text, ""), |(pattern, flags)| (&pattern[1..], flags))
    } else {
        (text, "")
    };
    if flags.chars().any(|flag| !"imsu".contains(flag)) {
        return Err("URL regex flags must use i, m, s or u".into());
    }
    RegexBuilder::new(pattern)
        .case_insensitive(flags.contains('i'))
        .multi_line(flags.contains('m'))
        .dot_matches_new_line(flags.contains('s'))
        .size_limit(64 * 1024)
        .build()
        .map_err(|_| "Invalid or oversized URL regex".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn setup() -> (State, u64, Identity) {
        let mut state = State::default();
        let epoch = state.begin("top").unwrap();
        state.enable(epoch, "Page.enable", true);
        state.enable(epoch, "Network.enable", true);
        let proof = Identity {
            frame: "top".into(),
            loader: "current".into(),
            origin: "https://fixture.test".into(),
        };
        (state, epoch, proof)
    }
    fn request(request: &str) -> Value {
        json!({"requestId":request,"frameId":"top","loaderId":"current","type":"Fetch",
            "request":{"method":"GET","url":"https://fixture.test/api?q=fixture-private#private",
                "headers":{"Accept":"application/json","Authorization":"fixture-private","Cookie":"fixture-private","X-Custom":"fixture-private"},
                "postData":"fixture-private"}})
    }
    fn send(state: &mut State, epoch: u64, event: &str, value: &Value) {
        state.event(epoch, event, value, false, Some("https://fixture.test"));
    }
    fn list(state: &State, proof: &Identity) -> String {
        state
            .read(proof, "network_requests", &json!({"includeStatic":true}))
            .unwrap()["message"]
            .as_str()
            .unwrap()
            .into()
    }

    fn body_setup() -> (State, u64, Identity) {
        let (mut state, epoch, proof) = setup();
        let mut value = request("body");
        value["request"]["method"] = json!("POST");
        value["request"]["headers"] = json!({"Content-Type":"text/plain","Content-Length":"12"});
        value["request"]["hasPostData"] = json!(true);
        send(&mut state, epoch, "Network.requestWillBeSent", &value);
        send(&mut state, epoch, "Network.requestWillBeSentExtraInfo", &json!({"requestId":"body","headers":{"Content-Length":"12"}}));
        send(
            &mut state,
            epoch,
            "Network.responseReceived",
            &json!({"requestId":"body","frameId":"top","loaderId":"current",
            "response":{"url":"https://fixture.test/api?q=fixture-private#private","status":200,"headers":{"Content-Type":"application/json"}}}),
        );
        send(
            &mut state,
            epoch,
            "Network.loadingFinished",
            &json!({"requestId":"body"}),
        );
        (state, epoch, proof)
    }

    fn body_args(target: &Value) -> Value {
        json!({"index":target["index"],"part":target["part"],"tabId":target["tabId"],
            "expectedOrigin":target["origin"],"expectedDocument":target["document"],
            "expectedControlRevision":target["controlRevision"],"bodyPermit":target["permit"]})
    }

    #[test]
    fn body_permits_select_fixed_methods_and_are_consumed_once() {
        let (mut state, _, proof) = body_setup();
        for (part, method) in [
            ("request-body", "Network.getRequestPostData"),
            ("response-body", "Network.getResponseBody"),
        ] {
            let target = state
                .prepare_body(
                    &proof,
                    "connection",
                    4,
                    7,
                    0,
                    &json!({"index":1,"part":part}),
                    "a".repeat(32),
                )
                .unwrap();
            assert_eq!(target["url"], "https://fixture.test/api");
            assert!(!target.to_string().contains("requestId"));
            let args = body_args(&target);
            let permit = state
                .consume_body(&proof, "connection", 4, 7, 0, &args)
                .unwrap();
            assert_eq!(permit.protocol(), (method, "body"));
            assert!(
                state
                    .consume_body(&proof, "connection", 4, 7, 0, &args)
                    .is_err()
            );
        }
    }

    #[test]
    fn final_body_metadata_consumes_only_the_current_completed_read_identity() {
        for change in [
            "none",
            "document",
            "revision",
            "connection",
            "origin",
            "epoch",
            "redirect",
            "index",
            "snapshot",
        ] {
            let (mut state, epoch, proof) = body_setup();
            let target = state
                .prepare_body(
                    &proof,
                    "connection",
                    4,
                    7,
                    0,
                    &json!({"index":1,"part":"response-body"}),
                    "a".repeat(32),
                )
                .unwrap();
            let permit = state
                .consume_body(&proof, "connection", 4, 7, 0, &body_args(&target))
                .unwrap();
            state.complete_body(permit).unwrap();
            let mut args = json!({"metadataOnly":true,"tabId":4,"expectedOrigin":proof.origin,"expectedDocument":7,
                "expectedControlRevision":0,"bodyPermit":target["permit"],"networkBodyIndex":1,"networkBodyPart":"response-body"});
            if change == "epoch" {
                state.epoch += 1;
            }
            if change == "redirect" {
                send(
                    &mut state,
                    epoch,
                    "Network.requestWillBeSent",
                    &request("body"),
                );
            }
            if change == "index" {
                args["networkBodyIndex"] = json!(2);
            }
            if change == "snapshot" {
                args["metadataOnly"] = json!(false);
            }
            let connection = if change == "connection" {
                "other"
            } else {
                "connection"
            };
            let document = if change == "document" { 8 } else { 7 };
            let revision = if change == "revision" { 1 } else { 0 };
            let origin = if change == "origin" {
                "https://foreign.test"
            } else {
                "https://fixture.test"
            };
            let checked =
                state.check_body_receipt(connection, 4, document, revision, origin, &args);
            assert_eq!(checked.is_ok(), change == "none", "{change}");
            let confirmed = state.confirm_body(connection, 4, document, revision, origin, &args);
            assert_eq!(confirmed.is_ok(), change == "none", "{change}");
            assert!(state.body_receipt.is_none());
            assert!(
                state
                    .confirm_body(connection, 4, document, revision, origin, &args)
                    .is_err()
            );
        }
    }

    #[test]
    fn body_permits_reject_changed_authority_request_and_connection() {
        for change in [
            "connection",
            "document",
            "revision",
            "origin",
            "index",
            "part",
            "permit",
            "extra",
        ] {
            let (mut state, _, proof) = body_setup();
            let target = state
                .prepare_body(
                    &proof,
                    "connection",
                    4,
                    7,
                    0,
                    &json!({"index":1,"part":"response-body"}),
                    "a".repeat(32),
                )
                .unwrap();
            let mut args = body_args(&target);
            match change {
                "document" => args["expectedDocument"] = json!(8),
                "revision" => args["expectedControlRevision"] = json!(1),
                "origin" => args["expectedOrigin"] = json!("https://foreign.test"),
                "index" => args["index"] = json!(2),
                "part" => args["part"] = json!("request-body"),
                "permit" => args["bodyPermit"] = json!("b".repeat(32)),
                "extra" => args["requestId"] = json!("foreign"),
                _ => {}
            }
            let connection = if change == "connection" {
                "other"
            } else {
                "connection"
            };
            assert!(
                state
                    .consume_body(&proof, connection, 4, 7, 0, &args)
                    .is_err(),
                "{change}"
            );
            assert!(state.body_permit.is_none());
        }
    }

    #[test]
    fn private_headers_binary_types_and_unfinished_responses_cannot_receive_permits() {
        for change in ["private", "binary", "unfinished", "failed"] {
            let (mut state, _, proof) = body_setup();
            let entry = &mut state.entries[0];
            match change {
                "private" => entry.body_blocked = true,
                "binary" => {
                    entry
                        .response_headers
                        .insert("content-type".into(), json!("application/octet-stream"));
                }
                "unfinished" => entry.finished = false,
                "failed" => entry.failed = true,
                _ => unreachable!(),
            }
            assert!(
                state
                    .prepare_body(
                        &proof,
                        "connection",
                        4,
                        7,
                        0,
                        &json!({"index":1,"part":"response-body"}),
                        "a".repeat(32)
                    )
                    .is_err(),
                "{change}"
            );
        }
        let (mut state, epoch, proof) = setup();
        send(
            &mut state,
            epoch,
            "Network.requestWillBeSent",
            &request("private"),
        );
        assert!(
            state
                .prepare_body(
                    &proof,
                    "connection",
                    4,
                    7,
                    0,
                    &json!({"index":1,"part":"request-body"}),
                    "a".repeat(32)
                )
                .is_err()
        );
    }

    #[test]
    fn post_size_extra_info_requires_an_already_owned_nonredirected_request() {
        for change in ["valid","missing","early","foreign","frame","method","duplicate","oversize","invalid","private","redirect","reused","epoch"] {
            let (mut state,epoch,proof) = setup();
            let mut row = request("body");
            row["request"]["method"] = json!(if change == "method" {"PUT"} else {"POST"});
            row["request"]["headers"] = json!({"Content-Type":"text/plain","Content-Length":"12"});
            row["request"]["hasPostData"] = json!(true);
            let mut extra = json!({"requestId":"body","headers":{"Content-Length":"12"}});
            if change == "early" {send(&mut state,epoch,"Network.requestWillBeSentExtraInfo",&extra);}
            if change == "frame" {row["frameId"] = json!("child");}
            if change == "redirect" {row["redirectResponse"] = json!({"status":307});}
            if change == "reused" {send(&mut state,epoch,"Network.requestWillBeSent",&row);}
            send(&mut state,epoch,"Network.requestWillBeSent",&row);
            if change == "foreign" {extra["requestId"] = json!("foreign");}
            if change == "oversize" {extra["headers"]["Content-Length"] = json!("16385");}
            if change == "invalid" {extra["headers"]["Content-Length"] = json!("unknown");}
            if change == "private" {extra["headers"]["Cookie"] = json!("not-retained");}
            if !matches!(change,"missing"|"early") {send(&mut state,if change=="epoch" {epoch+1}else{epoch},"Network.requestWillBeSentExtraInfo",&extra);}
            if change == "duplicate" {send(&mut state,epoch,"Network.requestWillBeSentExtraInfo",&extra);}
            let approved = state.prepare_body(&proof,"connection",4,7,0,&json!({"index":1,"part":"request-body"}),"a".repeat(32)).is_ok();
            assert_eq!(approved,change=="valid","{change}");
            assert!(!list(&state,&proof).contains("not-retained"));
        }
    }

    #[test]
    fn contradictory_wire_headers_revoke_a_pending_or_completed_body_read() {
        for headers in [json!({"Content-Length":"12"}),json!({"Cookie":"not-retained"}),json!({}),Value::Null] {
            let (mut state,epoch,proof) = body_setup();
            let target=state.prepare_body(&proof,"connection",4,7,0,&json!({"index":1,"part":"response-body"}),"a".repeat(32)).unwrap();
            let permit=state.consume_body(&proof,"connection",4,7,0,&body_args(&target)).unwrap();
            send(&mut state,epoch,"Network.requestWillBeSentExtraInfo",&json!({"requestId":"body","headers":headers}));
            assert!(state.validate_body(&proof,&permit).is_err());
            assert!(state.complete_body(permit).is_err());
            assert!(!state.entries[0].details(None).to_string().contains("not-retained"));
        }
    }

    #[test]
    fn every_body_requires_positive_current_wire_credential_clearance() {
        for change in ["valid","missing","early","foreign","wrong-origin","private","empty","missing-headers","invalid-value","method"] {
            let (mut state,epoch,proof)=setup();
            let mut request=request("cleared");
            request["request"]["method"]=json!("POST");
            request["request"]["hasPostData"]=json!(true);
            request["request"]["headers"]=json!({"Content-Type":"text/plain","Content-Length":"12"});
            let mut extra=json!({"requestId":"cleared","headers":{"Content-Length":"12"}});
            if change=="early" {send(&mut state,epoch,"Network.requestWillBeSentExtraInfo",&extra);}
            send(&mut state,epoch,"Network.requestWillBeSent",&request);
            send(&mut state,epoch,"Network.responseReceived",&json!({"requestId":"cleared","frameId":"top","loaderId":"current",
                "response":{"url":"https://fixture.test/api?q=fixture-private#private","status":200,"headers":{"Content-Type":"application/json"}}}));
            send(&mut state,epoch,"Network.loadingFinished",&json!({"requestId":"cleared"}));
            match change {
                "foreign"=>extra["requestId"]=json!("other"),
                "private"=>extra["headers"]["Authorization"]=json!("not-retained"),
                "empty"=>extra["headers"]=json!({}),
                "missing-headers"=>{extra.as_object_mut().unwrap().remove("headers");},
                "invalid-value"=>extra["headers"]["Content-Length"]=json!(12),
                "method"=>extra["headers"][":method"]=json!("GET"),
                _=>{}
            }
            if !matches!(change,"missing"|"early") {state.event(epoch,"Network.requestWillBeSentExtraInfo",&extra,false,
                Some(if change=="wrong-origin" {"https://other.test"}else{"https://fixture.test"}));}
            for part in ["request-body","response-body"] {
                let approved=state.prepare_body(&proof,"connection",4,7,0,&json!({"index":1,"part":part}),"a".repeat(32)).is_ok();
                assert_eq!(approved,change=="valid","{change} {part}");
            }
            assert!(!state.entries[0].details(None).to_string().contains("not-retained"));
        }
    }

    #[test]
    fn observer_identity_loss_retires_pending_consumed_and_completed_body_authority() {
        for phase in ["pending","consumed","completed"] {
            for loss in ["callback","json","size","request-id","request-fields","response-fields","frame"] {
                let (mut state,epoch,proof)=body_setup();
                let target=state.prepare_body(&proof,"connection",4,7,0,&json!({"index":1,"part":"response-body"}),"a".repeat(32)).unwrap();
                let args=body_args(&target);
                let consumed=if phase=="pending" {None}else{Some(state.consume_body(&proof,"connection",4,7,0,&args).unwrap())};
                if phase=="completed" {state.complete_body(consumed.as_ref().unwrap().clone()).unwrap();}
                match loss {
                    "callback"=>state.observation_lost(epoch,"Network.requestWillBeSent"),
                    "json"=>state.observe(epoch,"Network.requestWillBeSent","{",Some(&proof.origin)),
                    "size"=>state.observe(epoch,"Network.responseReceived",&" ".repeat(MAX_EVENT+1),Some(&proof.origin)),
                    "request-id"=>send(&mut state,epoch,"Network.requestWillBeSentExtraInfo",&json!({})),
                    "request-fields"=>send(&mut state,epoch,"Network.requestWillBeSent",&json!({"requestId":"body"})),
                    "response-fields"=>send(&mut state,epoch,"Network.responseReceived",&json!({"requestId":"body"})),
                    "frame"=>send(&mut state,epoch,"Page.frameNavigated",&json!({"frame":{"id":"top"}})),
                    _=>unreachable!()
                }
                assert!(!state.active,"{phase} {loss}");
                assert!(state.entries.is_empty()&&state.body_permit.is_none()&&state.body_receipt.is_none());
                if let Some(permit)=&consumed {assert!(state.validate_body(&proof,permit).is_err());}
                assert!(state.consume_body(&proof,"connection",4,7,0,&args).is_err());
                state.resume(&proof);
                let mut fresh=request("fresh");
                fresh["request"]["method"]=json!("POST");
                fresh["request"]["headers"]=json!({"Content-Type":"text/plain"});
                fresh["request"]["hasPostData"]=json!(true);
                send(&mut state,epoch,"Network.requestWillBeSent",&fresh);
                send(&mut state,epoch,"Network.requestWillBeSentExtraInfo",&json!({"requestId":"fresh","headers":{"Content-Length":"12"}}));
                assert_eq!(state.entries[0].index,2);
                if let Some(permit)=&consumed {assert!(state.validate_body(&proof,permit).is_err());}
                let fresh=state.prepare_body(&proof,"connection",4,7,0,&json!({"index":2,"part":"request-body"}),"b".repeat(32)).unwrap();
                assert!(state.consume_body(&proof,"connection",4,7,0,&body_args(&fresh)).is_ok());
            }
        }
    }

    #[test]
    fn old_epochs_unrelated_events_and_known_foreign_requests_do_not_retire_current_authority() {
        let (mut state,epoch,proof)=body_setup();
        let target=state.prepare_body(&proof,"connection",4,7,0,&json!({"index":1,"part":"response-body"}),"a".repeat(32)).unwrap();
        state.observation_lost(epoch-1,"Network.responseReceived");
        state.observe(epoch-1,"Network.requestWillBeSent","{",Some(&proof.origin));
        state.observe(epoch,"Runtime.consoleAPICalled","{",Some(&proof.origin));
        send(&mut state,epoch,"Unrelated.event",&Value::Null);
        let mut foreign=request("child");foreign["frameId"]=json!("child");
        send(&mut state,epoch,"Network.requestWillBeSent",&foreign);
        assert!(state.active);
        assert_eq!(state.entries.len(),1);
        assert!(state.consume_body(&proof,"connection",4,7,0,&body_args(&target)).is_ok());
    }

    #[test]
    fn post_body_reads_require_a_small_known_length_without_retaining_the_payload() {
        assert_eq!(post_data_length(&json!({"Content-Length":"12"})), Some(12));
        for value in [
            json!({}),
            json!({"Content-Length":"-1"}),
            json!({"Content-Length":"999999999"}),
            json!({"Content-Length":"12","content-length":"13"}),
        ] {
            assert_eq!(post_data_length(&value), None);
        }
        let (mut state, _, proof) = body_setup();
        state.entries[0].post_data_length = None;
        assert!(
            state
                .prepare_body(
                    &proof,
                    "connection",
                    4,
                    7,
                    0,
                    &json!({"index":1,"part":"request-body"}),
                    "a".repeat(32)
                )
                .is_err()
        );
        assert!(
            !state.entries[0]
                .details(None)
                .to_string()
                .contains("postData")
        );
    }

    #[test]
    fn body_results_are_revoked_by_redirect_retention_clear_and_new_epoch() {
        for change in ["redirect", "eviction", "clear", "epoch"] {
            let (mut state, epoch, proof) = body_setup();
            let target = state
                .prepare_body(
                    &proof,
                    "connection",
                    4,
                    7,
                    0,
                    &json!({"index":1,"part":"response-body"}),
                    "a".repeat(32),
                )
                .unwrap();
            let permit = state
                .consume_body(&proof, "connection", 4, 7, 0, &body_args(&target))
                .unwrap();
            match change {
                "redirect" => send(
                    &mut state,
                    epoch,
                    "Network.requestWillBeSent",
                    &request("body"),
                ),
                "eviction" => {
                    state.entries.pop_front();
                }
                "clear" => state.suspend(),
                "epoch" => {
                    state.begin("top").unwrap();
                }
                _ => unreachable!(),
            }
            assert!(state.validate_body(&proof, &permit).is_err(), "{change}");
        }
    }

    #[test]
    fn projects_same_document_metadata_and_only_allowed_headers() {
        let (mut state, epoch, proof) = setup();
        send(
            &mut state,
            epoch,
            "Network.requestWillBeSent",
            &request("one"),
        );
        send(
            &mut state,
            epoch,
            "Network.responseReceived",
            &json!({"requestId":"one","frameId":"top","loaderId":"current",
            "response":{"url":"https://fixture.test/api?q=fixture-private","status":200,
                "headers":{"Content-Type":"application/json","Content-Length":"12","Set-Cookie":"fixture-private","Location":"fixture-private"}}}),
        );
        assert_eq!(
            list(&state, &proof),
            "[1] GET https://fixture.test/api 200\n"
        );
        let message = state
            .read(&proof, "network_request", &json!({"index":1}))
            .unwrap()["message"]
            .as_str()
            .unwrap()
            .to_owned();
        assert!(message.contains("application/json"));
        assert!(message.contains("content-length"));
        for omitted in [
            "fixture-private",
            "postData",
            "Authorization",
            "Cookie",
            "X-Custom",
            "Location",
            "?",
        ] {
            assert!(!message.contains(omitted));
        }
        let selected = state
            .read(
                &proof,
                "network_request",
                &json!({"index":1,"part":"request-headers"}),
            )
            .unwrap();
        assert_eq!(selected["message"], r#"{"accept":"application/json"}"#);
    }
    #[test]
    fn unknown_frames_loaders_origins_and_retired_epochs_cannot_supply_results() {
        let (mut state, epoch, proof) = setup();
        for (field, value) in [("frameId", "child"), ("loaderId", "")] {
            let mut event = request("invalid");
            event[field] = json!(value);
            send(&mut state, epoch, "Network.requestWillBeSent", &event);
        }
        let mut foreign = request("foreign");
        foreign["request"]["url"] = json!("https://other.test/api");
        send(&mut state, epoch, "Network.requestWillBeSent", &foreign);
        state.event(
            epoch + 1,
            "Network.requestWillBeSent",
            &request("late"),
            false,
            Some("https://fixture.test"),
        );
        assert_eq!(list(&state, &proof), "No retained network requests.");
        let mut old = request("old");
        old["loaderId"] = json!("retired");
        send(&mut state, epoch, "Network.requestWillBeSent", &old);
        assert_eq!(list(&state, &proof), "No retained network requests.");
        assert_eq!(
            state
                .read(&proof, "network_request", &json!({"index":1}))
                .unwrap()["success"],
            false
        );
    }
    #[test]
    fn connection_changes_expire_issued_indexes_and_never_revive_them() {
        let (mut state, epoch, proof) = setup();
        send(
            &mut state,
            epoch,
            "Network.requestWillBeSent",
            &request("unqueried"),
        );
        state.bind_connection("first");
        assert!(list(&state, &proof).starts_with("[1]"));
        state.bind_connection("first");
        assert!(state.active);
        assert!(list(&state, &proof).starts_with("[1]"));
        for (connection, index) in [("replacement", 2), ("first", 3)] {
            state.bind_connection(connection);
            assert!(!state.active);
            send(
                &mut state,
                epoch,
                "Network.requestWillBeSent",
                &request("before-fence"),
            );
            assert!(state.entries.is_empty());
            state.resume(&proof);
            assert_eq!(
                state
                    .read(&proof, "network_request", &json!({"index":1}))
                    .unwrap()["success"],
                false
            );
            send(
                &mut state,
                epoch,
                "Network.requestWillBeSent",
                &request("after-fence"),
            );
            assert!(list(&state, &proof).starts_with(&format!("[{index}]")));
        }
    }
    #[test]
    fn redirect_reuse_navigation_and_takeover_expire_indexes_without_reusing_them() {
        let (mut state, epoch, proof) = setup();
        send(
            &mut state,
            epoch,
            "Network.requestWillBeSent",
            &request("same"),
        );
        send(
            &mut state,
            epoch,
            "Network.requestWillBeSent",
            &request("same"),
        );
        assert_eq!(
            state
                .read(&proof, "network_request", &json!({"index":1}))
                .unwrap()["success"],
            false
        );
        assert!(list(&state, &proof).starts_with("[2]"));
        send(
            &mut state,
            epoch,
            "Page.frameNavigated",
            &json!({"frame":{"id":"top","loaderId":"new","url":"https://fixture.test/new"}}),
        );
        assert_eq!(list(&state, &proof), "No retained network requests.");
        send(
            &mut state,
            epoch,
            "Network.requestWillBeSent",
            &request("next"),
        );
        state.suspend();
        send(
            &mut state,
            epoch,
            "Network.requestWillBeSent",
            &request("manual"),
        );
        assert!(state.entries.is_empty());
        assert!(!state.active);
        state.resume(&proof);
        send(
            &mut state,
            epoch,
            "Network.requestWillBeSent",
            &request("returned"),
        );
        assert!(list(&state, &proof).starts_with("[4]"));
        state.clear();
        assert_eq!(list(&state, &proof), "No retained network requests.");
    }
    #[test]
    fn response_attribution_and_initial_enable_fail_closed() {
        let (mut state, epoch, proof) = setup();
        send(
            &mut state,
            epoch,
            "Network.requestWillBeSent",
            &request("one"),
        );
        send(
            &mut state,
            epoch,
            "Network.responseReceived",
            &json!({"requestId":"one","frameId":"child","loaderId":"current",
            "response":{"url":"https://fixture.test/api","status":200}}),
        );
        assert!(!state.active && state.entries.is_empty());
        assert!(state.read(&proof, "network_requests", &json!({"includeStatic":true})).is_err());
        state.resume(&proof);
        assert_eq!(list(&state, &proof), "No retained network requests.");
        state.enable(epoch, "Network.enable", false);
        assert!(state
            .read(&proof, "network_requests", &json!({"includeStatic":true}))
            .is_err());
        assert!(identity(&json!({"id":"child","loaderId":"current","url":"https://fixture.test/","parentId":"top"})).is_none());
    }
    #[test]
    fn resumed_capture_uses_the_verified_frame_after_manual_navigation() {
        let (mut state, epoch, mut proof) = setup();
        state.suspend();
        assert!(state
            .read(&proof, "network_requests", &json!({"includeStatic":true}))
            .is_err());
        proof.frame = "replacement".into();
        state.resume(&proof);
        send(
            &mut state,
            epoch,
            "Network.requestWillBeSent",
            &request("retired-frame"),
        );
        let mut value = request("returned");
        value["frameId"] = json!("replacement");
        send(&mut state, epoch, "Network.requestWillBeSent", &value);
        assert_eq!(
            list(&state, &proof),
            "[1] GET https://fixture.test/api pending\n"
        );
    }
    #[test]
    fn typed_body_parts_are_unavailable_and_header_sizes_remain_bounded() {
        let (mut state, epoch, proof) = setup();
        let mut value = request("one");
        value["request"]["headers"]["Content-Type"] = json!("x".repeat(513));
        send(&mut state, epoch, "Network.requestWillBeSent", &value);
        assert!(!state.entries[0]
            .request_headers
            .contains_key("content-type"));
        for part in ["request-body", "response-body"] {
            assert!(state
                .read(&proof, "network_request", &json!({"index":1,"part":part}))
                .unwrap_err()
                .contains("body inspection is unavailable"));
        }
        assert!(state
            .read(&proof, "network_request", &json!({"index":0}))
            .is_err());
        assert!(state
            .read(
                &proof,
                "network_request",
                &json!({"index":1,"part":"unknown"})
            )
            .is_err());
    }
    #[test]
    fn static_filter_and_regex_select_only_sanitized_urls() {
        let (mut state, epoch, proof) = setup();
        let mut value = request("static");
        value["type"] = json!("Image");
        send(&mut state, epoch, "Network.requestWillBeSent", &value);
        send(
            &mut state,
            epoch,
            "Network.responseReceived",
            &json!({"requestId":"static","frameId":"top","loaderId":"current",
            "response":{"url":"https://fixture.test/api","status":200}}),
        );
        assert_eq!(
            state
                .read(&proof, "network_requests", &json!({"includeStatic":false}))
                .unwrap()["message"],
            "No retained network requests."
        );
        assert!(state
            .read(
                &proof,
                "network_requests",
                &json!({"includeStatic":true,"filter":"/API/i"})
            )
            .unwrap()["message"]
            .as_str()
            .unwrap()
            .contains("[1]"));
        assert_eq!(
            state
                .read(
                    &proof,
                    "network_requests",
                    &json!({"includeStatic":true,"filter":"private"})
                )
                .unwrap()["message"],
            "No retained network requests."
        );
        for filter in ["", "[", "/test/g"] {
            assert!(url_filter(&json!(filter)).is_err());
        }
    }
    #[test]
    fn retention_and_complete_reads_obey_utf8_budgets() {
        let (mut state, epoch, proof) = setup();
        for number in 0..200 {
            let mut value = request(&number.to_string());
            value["request"]["url"] = json!(format!("https://fixture.test/{}", "é".repeat(300)));
            send(&mut state, epoch, "Network.requestWillBeSent", &value);
        }
        assert!(state.entries.len() <= MAX_ENTRIES);
        assert!(state.entries.iter().map(Entry::bytes).sum::<usize>() <= MAX_BYTES);
        assert!(list(&state, &proof).len() <= MAX_READ);
        assert!(
            state
                .read(&proof, "network_requests", &json!({"includeStatic":true}))
                .unwrap()
                .to_string()
                .len()
                <= MAX_READ
        );
        assert_eq!(
            state
                .read(&proof, "network_request", &json!({"index":1}))
                .unwrap()["success"],
            false
        );
        let safe = safe_url("https://fixture:private@fixture.test/path?q=private#private").unwrap();
        assert_eq!(safe.1, "https://fixture.test/path");
    }
}

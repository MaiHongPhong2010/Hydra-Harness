//! Bounded, sanitized network metadata from one Agent controller's main document.
use regex::{Regex, RegexBuilder};
use serde_json::{json, Map, Value};
use std::collections::VecDeque;
use tauri::Url;

const MAX_ENTRIES: usize = 100;
const MAX_BYTES: usize = 32 * 1024;
const MAX_READ: usize = 16 * 1024;
pub(super) const MAX_EVENT: usize = 64 * 1024;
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
        if !self.active || self.failed {
            return;
        }
        if method == "Page.frameNavigated" {
            let frame = &value["frame"];
            if frame.get("parentId").is_some() {
                return;
            }
            let Some(identity) = identity(frame) else {
                self.clear();
                return;
            };
            self.frame = identity.frame.clone();
            self.entries.retain(|entry| entry.identity == identity);
            return;
        }
        let Some(request) = id(&value["requestId"]) else {
            return;
        };
        if method == "Network.requestWillBeSent" {
            // A redirect reuses its CDP request id but receives a new observed index.
            self.entries.retain(|entry| entry.request != request);
            let (Some(frame), Some(loader), Some(url), Some(verb)) = (
                id(&value["frameId"]),
                id(&value["loaderId"]),
                value["request"]["url"].as_str(),
                value["request"]["method"].as_str(),
            ) else {
                return;
            };
            let Some((request_origin, url)) = safe_url(url) else {
                return;
            };
            if frame != self.frame
                || Some(request_origin.as_str()) != origin
                || verb.len() > 20
                || verb.is_empty()
                || !verb.bytes().all(|byte| byte.is_ascii_uppercase())
                || self.next == MAX_INDEX
            {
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
                request_headers: safe_headers(&value["request"]["headers"], false),
                response_headers: Map::new(),
            });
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
                self.entries.remove(index);
                return;
            }
            let entry = &mut self.entries[index];
            entry.status = value["response"]["status"]
                .as_f64()
                .filter(|status| status.fract() == 0.0 && (100.0..=599.0).contains(status))
                .map(|status| status as u16);
            entry.response_headers = safe_headers(&value["response"]["headers"], true);
        } else if method == "Network.loadingFailed" {
            if let Some(entry) = self
                .entries
                .iter_mut()
                .find(|entry| entry.request == request)
            {
                entry.failed = true;
            }
        }
        self.bound();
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

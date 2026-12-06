//! Bounded DevTools diagnostics for the tab assigned to the current Browser task.

use super::{Reply, STATE, cdp, frame, http_url, regex_matcher, upload};
use serde_json::{Value as Json, json};
use std::{
    collections::VecDeque,
    sync::atomic::{AtomicU64, Ordering},
};

const MAX_BODY_BYTES: usize = 64 * 1024;
const MAX_NETWORK_BYTES: usize = 4 * 1024 * 1024;
const MAX_REQUESTS: usize = 1_000;
const MAX_CONSOLE: usize = 256;
const MAX_CONSOLE_BYTES: usize = 2_048;
static NEXT_INDEX: AtomicU64 = AtomicU64::new(1);
const PAGE_METRICS: &str = "function() {
    const root = document.scrollingElement ?? document.documentElement;
    if (!root) return null;
    const [navigation] = performance.getEntriesByType('navigation');
    const milestone = time => Number.isFinite(time) && time > 0 ? Math.round(time) : null;
    return {
        viewport: { width: innerWidth, height: innerHeight },
        documentSize: { width: root.scrollWidth, height: root.scrollHeight },
        navigationMs: {
            domContentLoaded: milestone(navigation?.domContentLoadedEventEnd),
            load: milestone(navigation?.loadEventEnd),
        },
    };
}";

#[derive(Default)]
pub(super) struct Diagnostics {
    generation: u64,
    enabled: bool,
    console: VecDeque<(u8, String)>,
    requests: VecDeque<Request>,
    network_bytes: usize,
}

struct Request {
    index: u64,
    request_id: String,
    resource_type: String,
    request: Json,
    response: Option<Json>,
    request_bytes: usize,
    response_bytes: usize,
    redirected: bool,
    failed: bool,
}

impl Diagnostics {
    pub(super) fn reset(&mut self) {
        let generation = self.generation + 1;
        *self = Diagnostics {
            generation,
            ..Default::default()
        };
    }

    fn entry(&self, index: u64) -> Option<&Request> {
        self.requests.iter().find(|request| request.index == index)
    }

    fn update_response(&mut self, id: &str, response: &Json, redirected: bool) {
        let Some(entry) = self
            .requests
            .iter_mut()
            .rev()
            .find(|entry| entry.request_id == id && !entry.redirected)
        else {
            return;
        };
        entry.redirected = redirected;
        let mut response = response.clone();
        clean_headers(&mut response);
        self.network_bytes -= entry.response_bytes;
        entry.response_bytes = size(&response);
        self.network_bytes += entry.response_bytes;
        entry.response = Some(response);
    }

    fn prune_requests(&mut self) {
        while self.network_bytes > MAX_NETWORK_BYTES || self.requests.len() > MAX_REQUESTS {
            let Some(entry) = self.requests.pop_front() else {
                break;
            };
            self.network_bytes -= entry.request_bytes + entry.response_bytes;
        }
    }

    fn record_network(&mut self, event: &str, value: &Json) {
        let Some(id) = value["requestId"].as_str().filter(|id| id.len() <= 160) else {
            return;
        };
        match event {
            "Network.requestWillBeSent" => {
                if let Some(response) = value.get("redirectResponse") {
                    self.update_response(id, response, true);
                }
                let mut request = value["request"].clone();
                if request["url"].as_str().and_then(http_url).is_none() {
                    self.prune_requests();
                    return;
                }
                clean_headers(&mut request);
                // Request metadata omits the binary postDataEntries field and keeps Chrome's textual postData.
                if let Some(request) = request.as_object_mut() {
                    request.remove("postDataEntries");
                }
                let request_bytes = size(&request) + id.len() + 128;
                let resource_type = value["type"].as_str().unwrap_or("").to_owned();
                self.requests.push_back(Request {
                    index: NEXT_INDEX.fetch_add(1, Ordering::Relaxed),
                    request_id: id.into(),
                    resource_type,
                    request,
                    response: None,
                    request_bytes,
                    response_bytes: 0,
                    redirected: false,
                    failed: false,
                });
                self.network_bytes += request_bytes;
            }
            "Network.responseReceived" => self.update_response(id, &value["response"], false),
            "Network.loadingFailed" => {
                if let Some(entry) = self
                    .requests
                    .iter_mut()
                    .rev()
                    .find(|entry| entry.request_id == id && !entry.redirected)
                {
                    entry.failed = true;
                }
            }
            _ => return,
        }
        self.prune_requests();
    }
}

fn size(value: &Json) -> usize {
    value.to_string().len()
}

fn clean_headers(value: &mut Json) {
    if let Some(headers) = value.get_mut("headers").and_then(Json::as_object_mut) {
        for (key, value) in headers {
            if matches!(
                key.to_ascii_lowercase().as_str(),
                "authorization"
                    | "proxy-authorization"
                    | "cookie"
                    | "set-cookie"
                    | "x-api-key"
                    | "x-auth-token"
            ) {
                *value = json!("[redacted]");
            }
        }
    }
    // The typed header map is authoritative. Raw protocol text can repeat credentials.
    if let Some(value) = value.as_object_mut() {
        for key in ["headersText", "requestHeaders", "requestHeadersText"] {
            value.remove(key);
        }
    }
}

fn severity(level: &str) -> u8 {
    match level {
        "error" | "assert" => 0,
        "warning" | "warn" => 1,
        "debug" => 3,
        _ => 2,
    }
}

fn clip(text: &str, bytes: usize) -> &str {
    &text[..text.floor_char_boundary(bytes.min(text.len()))]
}

pub(super) fn record(tab: i32, method: &str, params: &[u8]) {
    if params.len() > MAX_BODY_BYTES
        || !matches!(
            method,
            "Runtime.consoleAPICalled"
                | "Network.requestWillBeSent"
                | "Network.responseReceived"
                | "Network.loadingFailed"
        )
    {
        return;
    }
    STATE.with_borrow_mut(|state| {
        if state.agent_tab != Some(tab) {
            return;
        }
        let Some(diagnostics) = state
            .tabs
            .get_mut(&tab)
            .map(|tab| &mut tab.diagnostics)
            .filter(|diag| diag.enabled)
        else {
            return;
        };
        let Ok(value) = serde_json::from_slice::<Json>(params) else {
            return;
        };
        if method != "Runtime.consoleAPICalled" {
            diagnostics.record_network(method, &value);
            return;
        }
        let level = value["type"].as_str().unwrap_or("log");
        let mut line = format!("[{}]", clip(level, 24));
        for arg in value["args"].as_array().into_iter().flatten() {
            if line.len() >= MAX_CONSOLE_BYTES {
                break;
            }
            let displayed = arg
                .get("value")
                .filter(|value| !value.is_null())
                .or_else(|| arg.get("description"))
                .unwrap_or(&arg["type"]);
            let encoded;
            let text = if let Some(text) = displayed.as_str() {
                text
            } else {
                encoded = displayed.to_string();
                &encoded
            };
            line.push(' ');
            line.push_str(clip(text, MAX_CONSOLE_BYTES - line.len()));
        }
        if diagnostics.console.len() == MAX_CONSOLE {
            diagnostics.console.pop_front();
        }
        diagnostics.console.push_back((severity(level), line));
    });
}

fn generation(tab_id: i32) -> Option<u64> {
    STATE.with_borrow(|state| {
        (state.agent_tab == Some(tab_id))
            .then(|| {
                state
                    .tabs
                    .get(&tab_id)
                    .map(|tab| tab.diagnostics.generation)
            })
            .flatten()
    })
}

pub(super) fn start(tab_id: i32, done: Reply) {
    let Some(lease) = generation(tab_id) else {
        done(Err("The agent no longer owns the Browser tab".into()));
        return;
    };
    // Runtime may replay console messages from before it was enabled. Start retaining after both domains acknowledge.
    cdp(
        tab_id,
        "Runtime.enable",
        json!({}),
        Box::new(move |runtime| {
            if generation(tab_id) != Some(lease) {
                done(Err("The agent no longer owns the Browser tab".into()));
                return;
            }
            cdp(
                tab_id,
                "Network.enable",
                json!({"maxTotalBufferSize":MAX_NETWORK_BYTES,"maxResourceBufferSize":MAX_BODY_BYTES,"maxPostDataSize":8192}),
                Box::new(move |network| {
                    if generation(tab_id) != Some(lease) {
                        done(Err("The agent no longer owns the Browser tab".into()));
                        return;
                    }
                    STATE.with_borrow_mut(|state| {
                        if let Some(tab) = state.tabs.get_mut(&tab_id) {
                            tab.diagnostics.enabled = runtime.is_ok() && network.is_ok();
                        }
                    });
                    done(Ok(Json::Null));
                }),
            );
        }),
    );
}

pub(super) fn stop(tab_id: i32) {
    cdp(tab_id, "Network.disable", json!({}), Box::new(|_| {}));
    cdp(tab_id, "Runtime.disable", json!({}), Box::new(|_| {}));
}

pub(super) fn read_page_metrics(tab_id: i32, done: Reply) {
    const CHANGED: &str = "The assigned Browser document is unavailable or changed";
    let (Some(lease), Ok(page)) = (generation(tab_id), upload::page(tab_id)) else {
        done(Err(CHANGED.into()));
        return;
    };
    frame::main_document(tab_id, page, Box::new(move |result| {
        let document = match result {
            Ok(document) if generation(tab_id) == Some(lease) && document.current() => document,
            _ => {
                done(Err(CHANGED.into()));
                return;
            }
        };
        let current = document.clone();
        document.call(json!({"functionDeclaration": PAGE_METRICS, "returnByValue": true}), Box::new(move |reply| {
            if generation(tab_id) != Some(lease) || !current.current() {
                done(Err(CHANGED.into()));
                return;
            }
            done(reply.and_then(|reply| {
                let metrics = &reply["result"]["value"];
                if !metrics.is_object() || reply.get("exceptionDetails").is_some() {
                    return Err("The Browser could not read page metrics".into());
                }
                Ok(json!({"tabId": tab_id, "metrics": metrics}))
            }));
        }));
    }));
}

fn message(success: bool, text: &str) -> Json {
    let text = if text.len() <= MAX_BODY_BYTES {
        text.to_owned()
    } else {
        format!(
            "{}\n(Output truncated at the diagnostic retention limit.)",
            clip(text, MAX_BODY_BYTES - 64)
        )
    };
    json!({"success":success,"message":text})
}

fn lines(items: impl Iterator<Item = String>, empty: &str) -> Json {
    let mut text = String::new();
    for item in items {
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str(&item);
        if text.len() > MAX_BODY_BYTES {
            break;
        }
    }
    message(true, if text.is_empty() { empty } else { &text })
}

fn read_console(tab: i32, args: &Json) -> Result<Json, String> {
    STATE.with_borrow(|state| {
        let diag = state
            .tabs
            .get(&tab)
            .map(|tab| &tab.diagnostics)
            .filter(|diag| diag.enabled && state.agent_tab == Some(tab))
            .ok_or("CEF diagnostics are unavailable for this tab")?;
        let level = args["level"]
            .as_str()
            .filter(|level| matches!(*level, "error" | "warning" | "info" | "debug"))
            .ok_or("Invalid console level")?;
        Ok(lines(
            diag.console
                .iter()
                .filter(|(severity_value, _)| *severity_value <= severity(level))
                .map(|(_, line)| line.clone()),
            "No retained console messages.",
        ))
    })
}

fn read_network(tab: i32, args: &Json, done: Reply) {
    let filter = args
        .get("filter")
        .map(|filter| filter.as_str().unwrap_or(""));
    if let Some(filter) = filter
        && let Err(error) = regex_matcher::validate(filter)
    {
        done(Err(error));
        return;
    }
    let include_static = args["includeStatic"] == true;
    let records = STATE.with_borrow(|state| {
        let diag = state
            .tabs
            .get(&tab)
            .map(|tab| &tab.diagnostics)
            .filter(|diag| diag.enabled && state.agent_tab == Some(tab))
            .ok_or("CEF diagnostics are unavailable for this tab")?;
        Ok::<_, &str>(
            diag.requests
                .iter()
                .filter_map(|entry| {
                    let url = entry.request["url"].as_str()?;
                    let status = entry
                        .response
                        .as_ref()
                        .and_then(|response| response["status"].as_u64());
                    if !include_static
                        && !entry.failed
                        && !matches!(entry.resource_type.as_str(), "Fetch" | "XHR" | "Document")
                        && status.is_some_and(|status| status < 400)
                    {
                        return None;
                    }
                    let outcome = if entry.failed {
                        "failed".into()
                    } else {
                        status.map_or_else(|| "pending".into(), |status| status.to_string())
                    };
                    let verb = entry.request["method"].as_str().unwrap_or("GET");
                    let line = format!("[{}] {} {} {outcome}", entry.index, verb, url);
                    Some((filter.map(|_| url.to_owned()), line))
                })
                .collect::<Vec<_>>(),
        )
    });
    let records = match records {
        Ok(records) => records,
        Err(error) => {
            done(Err(error.into()));
            return;
        }
    };
    let (subjects, records): (Vec<_>, Vec<_>) = records.into_iter().unzip();
    if let Some(pattern) = filter {
        regex_matcher::evaluate(
            tab,
            pattern,
            subjects.into_iter().flatten().collect(),
            Box::new(move |result| {
                done(result.map(|matches| {
                    lines(
                        matches.into_iter().map(|index| records[index].clone()),
                        "No retained network requests.",
                    )
                }));
            }),
        );
    } else {
        done(Ok(lines(
            records.into_iter(),
            "No retained network requests.",
        )));
    }
}

enum RequestPart {
    Data(Json),
    Body {
        method: &'static str,
        id: String,
        lease: u64,
    },
    Missing,
}

fn read_request(tab: i32, args: &Json, done: Reply) {
    let Some(index) = args["index"].as_u64().filter(|index| *index > 0) else {
        done(Err("Expected a positive request index".into()));
        return;
    };
    let part = args["part"].as_str();
    let result = STATE.with_borrow(|state| {
        let diag = state
            .tabs
            .get(&tab)
            .map(|tab| &tab.diagnostics)
            .filter(|diag| diag.enabled && state.agent_tab == Some(tab))
            .ok_or("CEF diagnostics are unavailable for this tab")?;
        let Some(entry) = diag.entry(index) else {
            return Ok(RequestPart::Missing);
        };
        let body = |method| RequestPart::Body {
            method,
            id: entry.request_id.clone(),
            lease: diag.generation,
        };
        Ok(match part {
            None if args["part"].is_null() => {
                let mut request = entry.request.clone();
                if let Some(fields) = request.as_object_mut() {
                    fields.remove("postData");
                }
                RequestPart::Data(json!({"request":request,"response":entry.response}))
            }
            Some("request-headers") => RequestPart::Data(entry.request["headers"].clone()),
            Some("response-headers") => RequestPart::Data(
                entry
                    .response
                    .as_ref()
                    .map_or_else(|| json!({}), |response| response["headers"].clone()),
            ),
            Some("request-body") => match entry.request.get("postData") {
                Some(data) => RequestPart::Data(data.clone()),
                None if !entry.redirected && entry.request["hasPostData"] == true => {
                    body("Network.getRequestPostData")
                }
                None => RequestPart::Missing,
            },
            Some("response-body") if !entry.redirected && entry.response.is_some() => {
                body("Network.getResponseBody")
            }
            Some("response-body") => RequestPart::Missing,
            _ => return Err("Invalid network request part"),
        })
    });
    match result {
        Ok(RequestPart::Data(value)) => done(Ok(message(true, &value.to_string()))),
        Ok(RequestPart::Missing) => done(Ok(message(
            false,
            "Request or requested body is unavailable or expired. Read browser_network_requests for current indexes.",
        ))),
        Err(error) => done(Err(error.into())),
        Ok(RequestPart::Body { method, id, lease }) => {
            cdp(
                tab,
                method,
                json!({"requestId":id}),
                Box::new(move |result| {
                    let retained = STATE.with_borrow(|state| {
                        state.agent_tab == Some(tab)
                            && state.tabs.get(&tab).is_some_and(|tab| {
                                tab.diagnostics.generation == lease
                                    && tab.diagnostics.entry(index).is_some_and(|entry| {
                                        entry.request_id == id && !entry.redirected
                                    })
                            })
                    });
                    if !retained {
                        done(Ok(message(
                            false,
                            "Request expired before its body could be read.",
                        )));
                        return;
                    }
                    let value = result.map_or_else(
                        |_| message(false, "The body is unavailable or expired in Chromium."),
                        |value| {
                            let value = if method == "Network.getRequestPostData" {
                                &value["postData"]
                            } else {
                                &value
                            };
                            message(true, &value.to_string())
                        },
                    );
                    done(Ok(value));
                }),
            );
        }
    }
}

pub(super) fn read(tab_id: i32, method: &str, args: &Json, done: Reply) {
    match method {
        "network_request" => read_request(tab_id, args, done),
        "network_requests" => read_network(tab_id, args, done),
        _ => done(read_console(tab_id, args)),
    }
}

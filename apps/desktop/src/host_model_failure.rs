//! Redacted, typed provider failure facts used by durable recovery policy.

use reqwest::{header::HeaderMap, StatusCode};
use serde_json::{json, Value};
use std::{fmt, io, time::SystemTime};

#[derive(Debug)]
struct Failure(Value);
impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0["message"].as_str().unwrap())
    }
}
impl std::error::Error for Failure {}

pub(super) fn new(code: &str, message: impl Into<String>) -> io::Error {
    io::Error::other(Failure(json!({"code":code,"message":message.into()})))
}
pub(super) fn image_offload(count: usize, transport: &str) -> io::Error {
    io::Error::other(Failure(json!({
        "code": super::image_offload::REQUIRED,
        "message": format!("{transport} image budget exceeded; {count} more oldest occurrence(s) must be offloaded."),
        "offloadImages": count,
    })))
}
pub(super) fn facts(error: &io::Error) -> Value {
    if let Some(failure) = error
        .get_ref()
        .and_then(|error| error.downcast_ref::<Failure>())
    {
        return failure.0.clone();
    }
    json!({"code":match error.kind(){io::ErrorKind::TimedOut=>"TIMEOUT",io::ErrorKind::Interrupted=>"ABORTED",io::ErrorKind::InvalidData=>"PROTOCOL",_=>"UNKNOWN"},"message":error.to_string()})
}

pub(super) fn with_public_message(error: &io::Error, message: String) -> io::Error {
    let mut failure = facts(error);
    failure["message"] = json!(message);
    io::Error::other(Failure(failure))
}
pub(super) fn with_code(error: &io::Error, code: &str) -> io::Error {
    let mut failure = facts(error);
    failure["code"] = json!(code);
    io::Error::other(Failure(failure))
}

pub(super) fn protocol(error: io::Error) -> io::Error {
    if error.get_ref().is_some_and(|error| error.is::<Failure>()) {
        error
    } else {
        new("PROTOCOL", error.to_string())
    }
}
pub(super) fn transport(error: reqwest::Error) -> io::Error {
    new(
        if error.is_timeout() {
            "TIMEOUT"
        } else if error.is_builder() {
            "INVALID_REQUEST"
        } else {
            "TRANSPORT"
        },
        if error.is_timeout() {
            "model request timed out"
        } else {
            "model request failed"
        },
    )
}

fn code(body: &Value, status: Option<u16>) -> &'static str {
    if matches!(status, Some(401 | 403)) {
        return "AUTH";
    }
    let details = [
        body["error"]["code"].as_str(),
        body["error"]["type"].as_str(),
        body["code"].as_str(),
        body["type"].as_str(),
        body["response"]["error"]["code"].as_str(),
    ];
    for value in details.into_iter().flatten() {
        match value {
            "insufficient_quota"
            | "quota_exceeded"
            | "usage_limit_reached"
            | "usage_not_included"
            | "insufficient_balance"
            | "credit_balance_too_low" => return "QUOTA",
            "context_length_exceeded" | "context_window_exceeded" | "prompt_too_long" => {
                return "CONTEXT_WINDOW_EXCEEDED"
            }
            "rate_limit_exceeded" | "rate_limit_error" => return "RATE_LIMIT",
            "authentication_error" | "invalid_api_key" | "permission_error" => return "AUTH",
            "overloaded_error" | "server_error" | "internal_server_error" | "api_error" => {
                return "SERVER"
            }
            "invalid_request_error" | "invalid_request" => return "INVALID_REQUEST",
            _ => {}
        }
    }
    match status {
        Some(401 | 403) => "AUTH",
        Some(429) => "RATE_LIMIT",
        Some(408) => "TIMEOUT",
        Some(500..=599) => "SERVER",
        Some(300..=499) => "INVALID_REQUEST",
        _ => "PI_AI_ERROR",
    }
}

pub(super) fn event(body: &Value) -> io::Error {
    new(code(body, None), "model reported a streaming error")
}

pub(super) fn http_parts(status: StatusCode, headers: &HeaderMap, body: &Value) -> io::Error {
    let mut facts = json!({"code":code(body,Some(status.as_u16())),"message":format!("model returned HTTP {}",status.as_u16()),"status":status.as_u16()});
    let finite = |n: f64| (n.is_finite() && n > 0.0).then_some(n);
    let delay = headers
        .get("retry-after-ms")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse().ok())
        .and_then(finite)
        .or_else(|| {
            headers
                .get("retry-after")
                .and_then(|value| value.to_str().ok())
                .and_then(|value| {
                    value.parse::<f64>().ok().map(|n| n * 1000.0).or_else(|| {
                        httpdate::parse_http_date(value)
                            .ok()
                            .and_then(|date| date.duration_since(SystemTime::now()).ok())
                            .map(|duration| duration.as_secs_f64() * 1000.0)
                    })
                })
                .and_then(finite)
        });
    if let Some(delay) = delay {
        facts["providerRetryAfterMs"] = json!(delay);
    }
    io::Error::other(Failure(facts))
}

pub(super) async fn http(response: reqwest::Response) -> io::Error {
    http_body(response, None).await.0
}

pub(super) async fn deepseek_http(
    response: reqwest::Response,
    idle: std::time::Duration,
) -> io::Error {
    deepseek_http_with_detail(response, idle).await.0
}

pub(super) async fn deepseek_http_with_detail(
    response: reqwest::Response,
    idle: std::time::Duration,
) -> (io::Error, String) {
    http_body(response, Some(idle)).await
}

async fn http_body(
    mut response: reqwest::Response,
    deepseek: Option<std::time::Duration>,
) -> (io::Error, String) {
    let status = response.status();
    let headers = response.headers().clone();
    let mut bytes = Vec::new();
    loop {
        let read = if let Some(idle) = deepseek {
            match tokio::time::timeout(idle, response.chunk()).await {
                Ok(result) => result,
                Err(_) => {
                    return (
                        new("TIMEOUT", "DeepSeek provider read timed out"),
                        String::new(),
                    )
                }
            }
        } else {
            response.chunk().await
        };
        let Ok(Some(part)) = read else { break };
        if bytes.len() + part.len() > 65536 {
            bytes.clear();
            break;
        }
        bytes.extend_from_slice(&part);
    }
    let body = serde_json::from_slice::<Value>(&bytes).unwrap_or(Value::Null);
    if deepseek.is_some() {
        let mut adjusted = headers.clone();
        adjusted.remove("retry-after-ms");
        let mut failure = facts(&http_parts(status, &adjusted, &body));
        let detail = ["code", "type", "message"]
            .into_iter()
            .filter_map(|field| body["error"][field].as_str())
            .collect::<Vec<_>>()
            .join(" ");
        let normalized = ecmascript_detail(&detail);
        failure["code"] = json!(match status.as_u16() {
            401 | 403 => "AUTH".into(),
            413 => "INVALID_REQUEST".into(),
            _ if quota_regex().is_match(&normalized) => "QUOTA".into(),
            429 => "RATE_LIMIT".into(),
            400 if context_regex().is_match(&normalized) => "CONTEXT_WINDOW_EXCEEDED".into(),
            400 => "INVALID_REQUEST".into(),
            500.. => "SERVER".into(),
            other => format!("HTTP_{other}"),
        });
        failure
            .as_object_mut()
            .unwrap()
            .remove("providerRetryAfterMs");
        if let Some(value) = headers
            .get("retry-after")
            .and_then(|value| value.to_str().ok())
        {
            let delay = if !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit()) {
                value.parse::<f64>().ok().map(|seconds| seconds * 1000.0)
            } else {
                httpdate::parse_http_date(value)
                    .ok()
                    .and_then(|date| date.duration_since(SystemTime::now()).ok())
                    .map(|delay| delay.as_secs_f64() * 1000.0)
            };
            if let Some(delay) = delay.filter(|delay| delay.is_finite() && *delay > 0.0) {
                failure["providerRetryAfterMs"] = json!(delay);
            }
        }
        if let Some(id) = headers
            .get("x-request-id")
            .or_else(|| headers.get("x-deepseek-request-id"))
            .and_then(|value| value.to_str().ok())
            .filter(|value| !value.is_empty())
        {
            failure["providerRequestId"] = json!(id);
        }
        (io::Error::other(Failure(failure)), detail)
    } else {
        (http_parts(status, &headers, &body), String::new())
    }
}

// ASCII provider phrases use ECMAScript whitespace, word boundaries and UTF-16 spans.
fn ecmascript_detail(detail: &str) -> String {
    let mut text = String::with_capacity(detail.len());
    for ch in detail.chars() {
        match ch {
            '\r' | '\n' | '\u{2028}' | '\u{2029}' => text.push('\n'),
            '\t'
            | '\u{b}'
            | '\u{c}'
            | ' '
            | '\u{a0}'
            | '\u{1680}'
            | '\u{2000}'..='\u{200a}'
            | '\u{202f}'
            | '\u{205f}'
            | '\u{3000}'
            | '\u{feff}' => text.push(' '),
            ch if ch.is_ascii() => text.push(ch),
            ch => {
                for _ in 0..ch.len_utf16() {
                    text.push('¤');
                }
            }
        }
    }
    text
}

fn quota_regex() -> &'static regex::RegexSet {
    static MATCH: std::sync::OnceLock<regex::RegexSet> = std::sync::OnceLock::new();
    MATCH.get_or_init(|| {
        regex::RegexSet::new([
            r"(?i)\binsufficient[\s_-]+(?:quota|balance|credits?)\b",
            r"(?i)\b(?:quota|usage[\s_-]+limit)[\s_-]+(?:exceeded|exhausted|reached)\b",
            r"(?i)\bexceed(?:ed|s)?[\s_-]+(?:(?:your|the)[\s_-]+)?(?:current[\s_-]+)?quota\b",
            r"(?i)\b(?:balance|credits?)[\s_-]+(?:exhausted|depleted)\b",
            r"(?i)\bout[\s_-]+of[\s_-]+(?:credits?|budget)\b",
        ])
        .expect("constant DeepSeek quota patterns")
    })
}

fn context_regex() -> &'static regex::RegexSet {
    static MATCH: std::sync::OnceLock<regex::RegexSet> = std::sync::OnceLock::new();
    MATCH.get_or_init(||regex::RegexSet::new([
        r"(?i)(?:^|[^a-z0-9])context[\s_-](?:length|window)[\s_-](?:exceed(?:ed|s)?|overflow(?:ed)?|limit[\s_-]exceeded)(?:$|[^a-z0-9])",
        r"(?i)\b(?:maximum|max)(?:\s+(?:allowed|supported))?\s+context\s+(?:length|window)\b",
        r"(?i)\b(?:request|prompt|input|messages?)\s+(?:is\s+|are\s+)?too\s+(?:large|long)\s+for\s+(?:(?:this|the)\s+)?(?:model(?:'s)?\s+)?context(?:\s+window)?\b",
        r"(?i)\b(?:input|prompt|request)\s+(?:is\s+)?too\s+(?:long|large)\s+for\s+(?:this|the)\s+model\b",
        r"(?i)\b(?:input|prompt|request|messages?)\b.{0,40}\b(?:exceed(?:s|ed)?|overflows?|is\s+larger\s+than)\b.{0,40}\b(?:the\s+)?(?:model(?:'s)?\s+)?context(?:\s+(?:length|window))?\b",
    ]).expect("constant DeepSeek context patterns"))
}

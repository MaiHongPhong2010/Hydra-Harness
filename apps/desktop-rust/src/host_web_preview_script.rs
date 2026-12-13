//! Retrieve exact public HTTPS script bytes and summarize literal patterns for Agent review.

use super::{cancelled, fetch, http, Error};
use hydra_desktop_rust::preview_assets;
use regex::Regex;
use reqwest::{header, Response, Url};
use serde_json::{json, Value};
use std::{
    io,
    sync::LazyLock,
    time::{Duration, Instant},
};
use tokio::sync::watch;

/// Return complete UTF-8 JavaScript bytes with bounded heuristic evidence, without executing them.
/// DNS addresses must all be public. Redirects, credentials and compressed bodies are refused.
/// Evidence contains fixed categories and counts, never source text or a safety verdict.
pub async fn inspect_preview_script(
    url: &Url,
    max_bytes: usize,
    timeout: Duration,
    cancel: &watch::Receiver<bool>,
) -> io::Result<(Vec<u8>, Value)> {
    if !preview_assets::script_candidate(url) || max_bytes == 0 || timeout.is_zero() {
        return Err(invalid(
            "Script inspection requires a public HTTPS URL and positive limits.",
        ));
    }
    canceled(cancel)?;
    let deadline = Instant::now()
        .checked_add(timeout)
        .ok_or_else(|| invalid("Script inspection timeout exceeds the platform clock range."))?;
    let client = fetch::client(url, &[], deadline, cancel)
        .await
        .map_err(fetch_error)?;
    let mut signal = cancel.clone();
    let request = client
        .get(url.clone())
        .header(
            header::ACCEPT,
            "text/javascript,application/javascript,application/ecmascript,text/ecmascript",
        )
        .header(header::ACCEPT_ENCODING, "identity")
        .timeout(deadline.saturating_duration_since(Instant::now()))
        .send();
    let response = tokio::select! {
        biased;
        _ = cancelled(&mut signal) => return Err(interrupted()),
        result = request => result.map_err(|error| if error.is_timeout() { timed_out() } else {
            io::Error::other("Script inspection request failed.")
        })?,
    };
    let mime = response_mime(&response, max_bytes)?;
    let body = tokio::time::timeout(
        deadline.saturating_duration_since(Instant::now()),
        http::read(response, max_bytes, false, cancel),
    )
    .await
    .map_err(|_| timed_out())?
    .map_err(fetch_error)?;
    canceled(cancel)?;
    let source = std::str::from_utf8(&body.bytes)
        .map_err(|_| invalid("The script is not UTF-8 JavaScript."))?;
    if source.trim_start_matches('\u{feff}').trim().is_empty() {
        return Err(invalid("The script response is empty."));
    }
    let evidence = evidence(source, mime);
    Ok((body.bytes, evidence))
}

fn response_mime(response: &Response, max_bytes: usize) -> io::Result<&'static str> {
    validate_headers(response.status().as_u16(), response.headers(), max_bytes)
}

fn validate_headers(
    status: u16,
    headers: &header::HeaderMap,
    max_bytes: usize,
) -> io::Result<&'static str> {
    if (300..400).contains(&status) {
        return Err(invalid(
            "Script redirects require inspection of the destination URL separately.",
        ));
    }
    if !(200..300).contains(&status) {
        return Err(io::Error::other(
            "The script server returned an unsuccessful status.",
        ));
    }
    if headers.get(header::CONTENT_ENCODING).is_some_and(|value| {
        value
            .to_str()
            .ok()
            .is_none_or(|value| !value.trim().eq_ignore_ascii_case("identity"))
    }) {
        return Err(invalid(
            "The script server must return an uncompressed response.",
        ));
    }
    if headers.get(header::CONTENT_LENGTH).is_some_and(|value| {
        value
            .to_str()
            .ok()
            .and_then(|value| value.parse::<u64>().ok())
            .is_none_or(|length| length > max_bytes as u64)
    }) {
        return Err(invalid(
            "The script response exceeds its configured byte limit.",
        ));
    }
    let content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .ok_or_else(|| invalid("The script response needs a JavaScript content type."))?;
    let mut fields = content_type.split(';');
    let mime = match fields
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase()
        .as_str()
    {
        "application/javascript" => "application/javascript",
        "text/javascript" => "text/javascript",
        "application/ecmascript" => "application/ecmascript",
        "text/ecmascript" => "text/ecmascript",
        "application/x-javascript" => "application/x-javascript",
        "text/x-javascript" => "text/x-javascript",
        _ => {
            return Err(invalid(
                "The script response needs a JavaScript content type.",
            ))
        }
    };
    for parameter in fields {
        if let Some((name, value)) = parameter.split_once('=') {
            if name.trim().eq_ignore_ascii_case("charset")
                && !["utf-8", "utf8"].iter().any(|encoding| {
                    value
                        .trim()
                        .trim_matches('"')
                        .eq_ignore_ascii_case(encoding)
                })
            {
                return Err(invalid("The script response must use UTF-8."));
            }
        }
    }
    Ok(mime)
}

fn evidence(source: &str, mime: &'static str) -> Value {
    // Literal matches intentionally include comments and strings. A missing match cannot establish safety.
    static PATTERNS: LazyLock<Vec<(&str, Regex)>> = LazyLock::new(|| {
        [
        ("dynamicCode", r"\b(?:eval\s*\(|(?:new\s+)?Function\s*\(|(?:setTimeout|setInterval)\s*\(\s*[\x22\x27])"),
        ("network", r"\b(?:fetch\s*\(|XMLHttpRequest\b|WebSocket\b|EventSource\b|sendBeacon\s*\()"),
        ("storage", r"\b(?:localStorage|sessionStorage|indexedDB|caches)\b"),
        ("cookies", r"\bcookie\b"),
        ("encodedText", r"\b(?:atob|btoa|fromCharCode|fromCodePoint)\s*\(|(?:\\x[0-9A-Fa-f]{2}){4}|(?:\\u[0-9A-Fa-f]{4}){3}"),
        ("workers", r"\b(?:Worker|SharedWorker|serviceWorker|importScripts)\b"),
        ("moduleImports", r"\bimport\s*(?:\(|[\x22\x27{*]|[A-Za-z_$])|\bexport\s+[^;\r\n]*\bfrom\s*[\x22\x27]"),
        ("scriptInjection", r"\b(?:createElement\s*\(\s*[\x22\x27]script|document\s*\.\s*write\s*\()"),
        ("literalUrls", r"https?://"),
    ].into_iter().map(|(name, expression)| (name, Regex::new(expression).expect("fixed script evidence pattern"))).collect()
    });
    let signals = PATTERNS
        .iter()
        .map(|(name, expression)| {
            (
                (*name).to_owned(),
                json!(expression.find_iter(source).count()),
            )
        })
        .collect::<serde_json::Map<_, _>>();
    json!({
        "bytes": source.len(), "lines": source.lines().count(), "contentType": mime,
        "inspection": "literal-patterns-only", "safetyVerdict": "not-assessed",
        "limitations": "Counts can include comments and strings. Computed or obfuscated behavior may be missed. Review publisher, exact version, provenance and expected behavior before deciding.",
        "signals": signals,
    })
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}
fn interrupted() -> io::Error {
    io::Error::new(io::ErrorKind::Interrupted, "Script inspection canceled.")
}
fn timed_out() -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, "Script inspection timed out.")
}
fn canceled(cancel: &watch::Receiver<bool>) -> io::Result<()> {
    if *cancel.borrow() {
        Err(interrupted())
    } else {
        Ok(())
    }
}
fn fetch_error(error: Error) -> io::Error {
    match error.code {
        "WEB_ABORTED" => interrupted(),
        "WEB_FETCH_TIMEOUT" => timed_out(),
        "WEB_BLOCKED_URL" => io::Error::new(
            io::ErrorKind::PermissionDenied,
            "Script destinations must resolve exclusively to public addresses.",
        ),
        "WEB_FETCH_TOO_LARGE" => invalid("The script response exceeds its configured byte limit."),
        _ => io::Error::other("Script inspection could not retrieve complete script bytes."),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn review_evidence_reports_patterns_without_repeating_script_content() {
        let evidence = evidence("/* private URL https://secret.invalid/?key=PRIVATE */\nimport x from './other.js';\nfetch('PRIVATE'); document.cookie; localStorage.x; eval(atob('PRIVATE'));", "text/javascript");
        let signals = &evidence["signals"];
        for name in [
            "network",
            "cookies",
            "storage",
            "dynamicCode",
            "encodedText",
            "moduleImports",
            "literalUrls",
        ] {
            assert_eq!(signals[name], 1, "{name}");
        }
        assert_eq!(signals["workers"], 0);
        assert!(!evidence.to_string().contains("PRIVATE"));
        assert!(!evidence.to_string().contains("secret.invalid"));
        assert_eq!(evidence["safetyVerdict"], "not-assessed");
    }

    #[test]
    fn script_review_requires_complete_unredirected_javascript_responses() {
        let mut headers = header::HeaderMap::new();
        headers.insert(
            header::CONTENT_TYPE,
            header::HeaderValue::from_static("text/javascript; charset=UTF-8"),
        );
        assert_eq!(
            validate_headers(200, &headers, 12).unwrap(),
            "text/javascript"
        );
        for status in [302, 401, 404, 500] {
            assert!(validate_headers(status, &headers, 12).is_err());
        }
        headers.insert(
            header::CONTENT_LENGTH,
            header::HeaderValue::from_static("13"),
        );
        assert!(validate_headers(200, &headers, 12).is_err());
        headers.remove(header::CONTENT_LENGTH);
        headers.insert(
            header::CONTENT_ENCODING,
            header::HeaderValue::from_static("gzip"),
        );
        assert!(validate_headers(200, &headers, 12).is_err());
        headers.remove(header::CONTENT_ENCODING);
        for mime in [
            "text/html",
            "application/json",
            "text/javascript; charset=windows-1252",
        ] {
            headers.insert(
                header::CONTENT_TYPE,
                header::HeaderValue::from_str(mime).unwrap(),
            );
            assert!(validate_headers(200, &headers, 12).is_err());
        }
    }

    #[tokio::test]
    async fn canceled_script_inspection_never_starts_network_work() {
        let (_, signal) = watch::channel(true);
        let url = Url::parse("https://example.com/library.js").unwrap();
        let error = inspect_preview_script(&url, 4096, Duration::from_secs(2), &signal)
            .await
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::Interrupted);
    }
}

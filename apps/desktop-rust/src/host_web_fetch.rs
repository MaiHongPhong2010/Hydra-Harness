//! Anonymous HTTP(S) retrieval with pinned destination validation and canonical output caps.

use super::{aborted, cancelled, check_cancel, config, formatter, http, trimmed, Error, Output};
use reqwest::{Client, Url};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    net::{IpAddr, SocketAddr},
    time::{Duration, Instant},
};
use tokio::sync::watch;

fn invalid() -> Error {
    Error::new(
        "WEB_INVALID_URL",
        "Web fetch requires a bounded HTTP(S) URL.",
    )
}
fn blocked() -> Error {
    Error::new(
        "WEB_BLOCKED_URL",
        "web fetch destination is not a public IP address",
    )
}
fn timeout() -> Error {
    Error::new("WEB_FETCH_TIMEOUT", "web fetch timed out")
}
fn network() -> Error {
    Error::new("WEB_PROVIDER_ERROR", "web fetch request failed")
}

fn url(input: &str, max: f64) -> Result<Url, Error> {
    if input.encode_utf16().count() as f64 > max {
        return Err(invalid());
    }
    let parsed = Url::parse(input).map_err(|_| invalid())?;
    if !["http", "https"].contains(&parsed.scheme()) || parsed.host_str().is_none() {
        return Err(invalid());
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(Error::new(
            "WEB_BLOCKED_URL",
            "credentials in URLs are not allowed",
        ));
    }
    Ok(parsed)
}

pub fn public_address(address: IpAddr) -> bool {
    match address {
        IpAddr::V4(address) => {
            let address = u32::from(address);
            ![
                ([0, 0, 0, 0], 8),
                ([10, 0, 0, 0], 8),
                ([100, 64, 0, 0], 10),
                ([127, 0, 0, 0], 8),
                ([169, 254, 0, 0], 16),
                ([172, 16, 0, 0], 12),
                ([192, 0, 0, 0], 24),
                ([192, 0, 2, 0], 24),
                ([192, 88, 99, 0], 24),
                ([192, 168, 0, 0], 16),
                ([198, 18, 0, 0], 15),
                ([198, 51, 100, 0], 24),
                ([203, 0, 113, 0], 24),
                ([224, 0, 0, 0], 4),
                ([240, 0, 0, 0], 4),
            ]
            .into_iter()
            .any(|(network, bits)| {
                address >> (32 - bits) == u32::from_be_bytes(network) >> (32 - bits)
            })
        }
        IpAddr::V6(address) => {
            let address = u128::from(address);
            address >> 125 == 1
                && ![
                    (0x2001u128 << 112, 23),
                    (0x20010db8u128 << 96, 32),
                    (0x2002u128 << 112, 16),
                    (0x3fffu128 << 112, 20),
                ]
                .into_iter()
                .any(|(network, bits)| address >> (128 - bits) == network >> (128 - bits))
        }
    }
}

pub(super) async fn client(
    url: &Url,
    origins: &[String],
    deadline: Instant,
    signal: &watch::Receiver<bool>,
) -> Result<Client, Error> {
    check_cancel(signal)?;
    let host = url.host_str().ok_or_else(invalid)?.trim_matches(['[', ']']);
    let port = url.port_or_known_default().ok_or_else(invalid)?;
    let addresses = if let Ok(ip) = host.parse::<IpAddr>() {
        vec![SocketAddr::new(ip, port)]
    } else {
        let mut cancel = signal.clone();
        tokio::select! {
            biased;
            _=cancelled(&mut cancel)=>return Err(aborted()),
            result=tokio::time::timeout(deadline.saturating_duration_since(Instant::now()),tokio::net::lookup_host((host,port)))=>
                result.map_err(|_|timeout())?.map_err(|_|network())?.collect(),
        }
    };
    if addresses.is_empty() {
        return Err(network());
    }
    if !origins.contains(&url.origin().ascii_serialization())
        && addresses
            .iter()
            .any(|address| !public_address(address.ip()))
    {
        return Err(blocked());
    }
    check_cancel(signal)?;
    Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .resolve_to_addrs(host, &addresses)
        .build()
        .map_err(|_| network())
}

fn content_kind(value: &str) -> Option<&'static str> {
    let mime = trimmed(value.split(';').next().unwrap_or("")).to_ascii_lowercase();
    if ["text/html", "application/xhtml+xml"].contains(&mime.as_str()) {
        Some("html")
    } else if mime.starts_with("text/")
        || ["application/json", "application/xml"].contains(&mime.as_str())
        || mime.ends_with("+json")
        || mime.ends_with("+xml")
    {
        Some("text")
    } else {
        None
    }
}
fn charset(value: &str) -> Result<&'static encoding_rs::Encoding, Error> {
    const SPACE: &str = r"[\x{0009}-\x{000d}\x{0020}\x{00a0}\x{1680}\x{2000}-\x{200a}\x{2028}\x{2029}\x{202f}\x{205f}\x{3000}\x{feff}]";
    let expression = regex::Regex::new(&format!(
        r#";{SPACE}*(?i-u:charset){SPACE}*={SPACE}*"?([^";]+)"?"#
    ))
    .expect("fixed charset expression");
    let Some(capture) = expression.captures(value) else {
        return Ok(encoding_rs::UTF_8);
    };
    let label = trimmed(&capture[1]).to_ascii_lowercase();
    encoding_rs::Encoding::for_label_no_replacement(label.as_bytes()).ok_or_else(|| {
        Error::new(
            "WEB_UNSUPPORTED_CONTENT_TYPE",
            "Unsupported response charset.",
        )
    })
}

struct Retrieved {
    url: String,
    status: u16,
    kind: &'static str,
    content: String,
    truncated: bool,
}
async fn retrieve(
    input: &str,
    limits: &config::Fetch,
    signal: &watch::Receiver<bool>,
) -> Result<Retrieved, Error> {
    let mut current = url(input, limits.max_url_length)?;
    let origins = limits
        .allowed_origins
        .iter()
        .map(|value| config::exact_origin(value))
        .collect::<Result<Vec<_>, _>>()?;
    let deadline = Instant::now()
        .checked_add(Duration::from_secs_f64(limits.timeout_ms / 1000.0))
        .ok_or_else(|| Error::config("Web fetch deadline exceeds the platform clock range."))?;
    let mut redirects = 0;
    loop {
        check_cancel(signal)?;
        if Instant::now() >= deadline {
            return Err(timeout());
        }
        let client = client(&current, &origins, deadline, signal).await?;
        let request = client
            .get(current.clone())
            .header("user-agent", &limits.user_agent)
            .header(
                "accept",
                "text/html,application/xhtml+xml,text/*;q=0.9,application/json;q=0.8",
            )
            .timeout(deadline.saturating_duration_since(Instant::now()))
            .send();
        let mut cancel = signal.clone();
        let response = tokio::select! {biased;_=cancelled(&mut cancel)=>return Err(aborted()),result=request=>result.map_err(|error|if error.is_timeout(){timeout()}else{network()})?};
        let status = response.status().as_u16();
        if [301, 302, 303, 307, 308].contains(&status) {
            if redirects >= limits.max_redirects {
                return Err(Error::new(
                    "WEB_REDIRECT_BLOCKED",
                    "Exceeded the configured redirect limit.",
                ));
            }
            let location = response
                .headers()
                .get("location")
                .and_then(|value| value.to_str().ok())
                .ok_or_else(|| {
                    Error::new(
                        "WEB_PROVIDER_ERROR",
                        "Redirect response has no valid Location header.",
                    )
                })?;
            let target = current
                .join(location)
                .map_err(|_| Error::new("WEB_PROVIDER_ERROR", "Invalid redirect Location."))?;
            let target = url(target.as_str(), limits.max_url_length)?;
            if target.origin() != current.origin() {
                return Err(Error::new("WEB_REDIRECT_BLOCKED",format!("cross-origin redirect to {} is not followed automatically; retry against that URL directly",target.origin().ascii_serialization())));
            }
            drop(response);
            current = target;
            redirects += 1;
            continue;
        }
        let content_type = response
            .headers()
            .get("content-type")
            .and_then(|value| value.to_str().ok())
            .unwrap_or("");
        let kind = content_kind(content_type).ok_or_else(|| {
            Error::new(
                "WEB_UNSUPPORTED_CONTENT_TYPE",
                "Unsupported response content type.",
            )
        })?;
        let decoder = charset(content_type)?;
        if response
            .headers()
            .get("content-length")
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.parse::<f64>().ok())
            .is_some_and(|length| length.is_finite() && length > limits.max_response_bytes)
        {
            return Err(Error::new(
                "WEB_FETCH_TOO_LARGE",
                format!(
                    "response exceeds the maximum of {} bytes",
                    limits.max_response_bytes
                ),
            ));
        }
        let body = http::read(
            response,
            limits.max_response_bytes.floor() as usize,
            true,
            signal,
        )
        .await?;
        let (decoded, _) = decoder.decode_with_bom_removal(&body.bytes);
        let truncated =
            body.truncated || decoded.encode_utf16().count() as f64 > limits.max_body_chars;
        let content = formatter::prefix(&decoded, limits.max_body_chars.floor() as usize);
        return Ok(Retrieved {
            url: current.into(),
            status,
            kind,
            content,
            truncated,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn special_use_addresses_are_rejected_and_public_unicast_is_allowed() {
        for address in [
            "0.0.0.0",
            "10.0.0.1",
            "100.64.1.1",
            "127.0.0.1",
            "169.254.1.1",
            "172.16.1.1",
            "192.0.0.1",
            "192.0.2.1",
            "192.88.99.1",
            "192.168.1.1",
            "198.18.1.1",
            "198.51.100.1",
            "203.0.113.1",
            "224.1.1.1",
            "255.255.255.255",
            "::1",
            "::ffff:8.8.8.8",
            "fc00::1",
            "2001::1",
            "2001:db8::1",
            "2002::1",
            "3fff::1",
        ] {
            assert!(!public_address(address.parse().unwrap()), "{address}");
        }
        for address in [
            "8.8.8.8",
            "1.1.1.1",
            "172.15.1.1",
            "172.32.1.1",
            "2001:4860:4860::8888",
            "2606:4700:4700::1111",
        ] {
            assert!(public_address(address.parse().unwrap()), "{address}");
        }
    }

    #[test]
    fn charset_parameter_uses_ecmascript_spaces_and_ascii_casefold() {
        assert_eq!(
            charset("text/plain;\u{feff}CHARSET\u{feff}=\u{feff}utf-16le").unwrap(),
            encoding_rs::UTF_16LE
        );
        assert_eq!(
            charset("text/plain;\u{0085}charset=utf-16le").unwrap(),
            encoding_rs::UTF_8
        );
        assert!(charset("text/plain;charset=\u{0085}utf-16le").is_err());
        assert_eq!(
            charset("text/plain;charſet=utf-16le").unwrap(),
            encoding_rs::UTF_8
        );
        assert_eq!(
            charset("text/plain;ChArSeT=utf-16le").unwrap(),
            encoding_rs::UTF_16LE
        );
    }

    #[test]
    fn mime_and_charset_trim_follow_ecmascript_bom_nel_rules() {
        assert_eq!(content_kind("\u{feff}text/plain\u{feff}"), Some("text"));
        assert_eq!(content_kind("\u{0085}text/plain\u{0085}"), None);
        assert_eq!(
            charset("text/plain;charset=\u{feff}utf-8\u{feff}").unwrap(),
            encoding_rs::UTF_8
        );
        assert!(charset("text/plain;charset=\u{0085}utf-8\u{0085}").is_err());
    }

    #[test]
    fn fetch_url_and_content_decoders_preserve_security_and_charset_rules() {
        assert_eq!(
            url("https://user:password@example.com", 2048.0)
                .err()
                .unwrap()
                .code,
            "WEB_BLOCKED_URL"
        );
        assert!(url("file:///secret", 2048.0).is_err());
        assert!(url("https://example.com/😀", 21.0).is_err());
        assert_eq!(
            content_kind("Application/XHTML+XML; charset=utf-8"),
            Some("html")
        );
        assert_eq!(content_kind("application/problem+json"), Some("text"));
        assert_eq!(content_kind("image/png"), None);
        assert!(charset("text/plain;charset=unrecognized").is_err());
        assert_eq!(
            charset("text/plain;charset=iso-8859-1")
                .unwrap()
                .decode_with_bom_removal(&[0x80])
                .0,
            "€"
        );
        assert_eq!(
            charset("text/plain")
                .unwrap()
                .decode_with_bom_removal(&[0xff, 0xfe, 0x41, 0x00])
                .0,
            "��A\0"
        );
    }
}

pub async fn execute(
    input: &str,
    limits: &config::Fetch,
    cap: usize,
    resources: &config::Formatter,
    formatter_runtime: &formatter::FormatterRuntime,
    signal: &watch::Receiver<bool>,
    deadline: Instant,
) -> Result<Output, Error> {
    let retrieved = retrieve(input, limits, signal).await?;
    let rendered = if retrieved.kind == "html" {
        formatter::convert(
            "html",
            retrieved.content.clone(),
            cap,
            resources,
            formatter_runtime,
            signal,
            deadline,
        )
        .await?
    } else {
        formatter::Converted {
            text: formatter::prefix(&retrieved.content, cap),
            source_truncated: retrieved.content.encode_utf16().count() > cap,
        }
    };
    check_cancel(signal)?;
    let body = formatter::prefix(&rendered.text, cap);
    let value_truncated =
        retrieved.truncated || rendered.source_truncated || body.len() != rendered.text.len();
    let source_id = Sha256::digest(
        serde_json::to_vec(&json!([retrieved.url, body])).expect("plain fetch source identity"),
    )
    .iter()
    .map(|byte| format!("{byte:02x}"))
    .collect::<String>();
    let value = json!({"url":retrieved.url,"statusCode":retrieved.status,"body":{"kind":"text","content":body},"truncated":value_truncated,"sourceId":source_id});
    let prefix = format!(
        "Fetched {} (HTTP {})\nSource: {}\n\n{}",
        retrieved.url, retrieved.status, source_id, body
    );
    let truncated = value_truncated || prefix.encode_utf16().count() > cap;
    const FOOTER: &str =
        "\n\n(Content truncated. Fetch a more specific URL or section for the full text.)";
    let full = format!("{prefix}{}", if truncated { FOOTER } else { "" });
    let text = if full.encode_utf16().count() <= cap {
        full
    } else if cap < FOOTER.len() {
        formatter::prefix(&full, cap)
    } else {
        format!(
            "{}{}",
            formatter::prefix(&prefix, cap - FOOTER.len()),
            FOOTER
        )
    };
    Ok(Output {
        text,
        value,
        meta: json!({"url":retrieved.url,"statusCode":retrieved.status,"truncated":truncated}),
    })
}

//! Explicit cookie import for the independent Gemini Web account grant.

use reqwest::Url;
use serde_json::{json, Value};
use tokio::sync::watch;

use super::media_gemini_web;

pub(super) const KEY: &str = "llm-account-auth/gemini-web";

pub(super) fn accounts(record: Option<&Value>) -> Result<Value, ()> {
    let Some(record) = record else {
        return Ok(json!([]));
    };
    media_gemini_web::parse_grant(record).map_err(|_| ())?;
    let payload = &record["payload"];
    if record["kind"] != "grant"
        || payload["version"] != 1
        || !payload["accountId"].as_str().is_some_and(|id| {
            id.len() == 64
                && id
                    .bytes()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        })
        || !payload["label"]
            .as_str()
            .is_some_and(|label| !label.is_empty() && label.len() <= 320)
    {
        return Err(());
    }
    Ok(json!([{"id":payload["accountId"],"label":payload["label"]}]))
}

/// Import Chrome/Edge exports or Playwright storage state and verify over the configured HTTP origin.
pub(super) async fn import(
    config: &Value,
    text: &str,
    cancel: &mut watch::Receiver<bool>,
) -> Result<Value, String> {
    let jar = import_jar(text)?;
    media_gemini_web::verify_cookies(config, jar, cancel).await
}

fn import_jar(text: &str) -> Result<Value, String> {
    let invalid = || {
        "Import a Google cookie JSON array or Playwright storage state, up to 64 KiB.".to_owned()
    };
    if text.len() > 65_536 {
        return Err(invalid());
    }
    let input: Value = serde_json::from_str(text).map_err(|_| invalid())?;
    let rows = input
        .as_array()
        .or_else(|| input["cookies"].as_array())
        .ok_or_else(invalid)?;
    let mut cookies: Vec<Value> = Vec::new();
    for row in rows {
        let key = row["name"]
            .as_str()
            .filter(|text| media_gemini_web::cookie_name(text))
            .ok_or_else(invalid)?;
        let value = row["value"]
            .as_str()
            .filter(|text| media_gemini_web::cookie_value(text))
            .ok_or_else(invalid)?;
        let domain = row["domain"]
            .as_str()
            .map(str::to_lowercase)
            .ok_or_else(invalid)?;
        let bare = domain.trim_start_matches('.');
        if !(bare == "google.com" || bare.ends_with(".google.com"))
            || !bare
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-'))
        {
            return Err(invalid());
        }
        let path = row["path"]
            .as_str()
            .filter(|text| {
                text.starts_with('/') && !text.contains(';') && !text.chars().any(char::is_control)
            })
            .ok_or_else(invalid)?;
        let secure = row["secure"].as_bool().ok_or_else(invalid)?;
        let http_only = row["httpOnly"].as_bool().ok_or_else(invalid)?;
        let host_only = row
            .get("hostOnly")
            .map(|value| value.as_bool().ok_or_else(invalid))
            .transpose()?
            .unwrap_or(!domain.starts_with('.'));
        if row
            .get("partitionKey")
            .is_some_and(|value| !value.is_null())
        {
            return Err(
                "Partitioned cookies are unsupported. Import unpartitioned Google session cookies."
                    .into(),
            );
        }
        if key.starts_with("__Secure-") && !secure
            || key.starts_with("__Host-") && (!secure || !host_only || path != "/")
        {
            return Err(invalid());
        }
        let mut cookie = json!({"key":key,"value":value,"domain":bare,"path":path,"secure":secure,"httpOnly":http_only,"hostOnly":host_only});
        if row.get("session").is_some_and(|value| !value.is_boolean()) {
            return Err(invalid());
        }
        if row["session"] != true {
            if let Some(seconds) = row.get("expirationDate").or_else(|| row.get("expires")) {
                let seconds = seconds
                    .as_f64()
                    .filter(|value| value.is_finite() && *value >= -1.0)
                    .ok_or_else(invalid)?;
                if seconds != -1.0 {
                    let instant = time::OffsetDateTime::from_unix_timestamp_nanos(
                        (seconds * 1_000_000_000.0) as i128,
                    )
                    .map_err(|_| invalid())?;
                    cookie["expires"] = json!(instant
                        .format(&time::format_description::well_known::Rfc3339)
                        .map_err(|_| invalid())?);
                }
            }
        }
        if let Some(same_site) = row.get("sameSite").filter(|value| !value.is_null()) {
            let value = same_site.as_str().ok_or_else(invalid)?;
            let site = match value {
                "Strict" | "strict" => Some("strict"),
                "Lax" | "lax" => Some("lax"),
                "None" | "no_restriction" => Some("none"),
                "unspecified" => None,
                _ => return Err(invalid()),
            };
            if let Some(site) = site {
                cookie["sameSite"] = json!(site);
            }
        }
        if let Some(existing) = cookies.iter_mut().find(|existing| {
            existing["key"] == cookie["key"]
                && existing["domain"] == cookie["domain"]
                && existing["path"] == cookie["path"]
        }) {
            *existing = cookie;
        } else {
            cookies.push(cookie);
        }
    }
    let mut jar = json!({"version":"tough-cookie@6.0.0","storeType":"MemoryCookieStore","rejectPublicSuffixes":true,
        "enableLooseMode":false,"allowSpecialUseDomain":true,"prefixSecurity":"strict","cookies":cookies});
    let header = media_gemini_web::cookie_header(
        &mut jar,
        &Url::parse("https://gemini.google.com/app").unwrap(),
    )?;
    if !header
        .split("; ")
        .any(|cookie| cookie.starts_with("__Secure-1PSID="))
    {
        return Err("The export needs an unexpired __Secure-1PSID cookie for Gemini.".into());
    }
    Ok(jar)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn imports_only_explicit_unexpired_google_session_cookies() {
        let cookie = json!({"name":"__Secure-1PSID","value":"private-cookie","domain":".google.com","path":"/","secure":true,"httpOnly":true});
        assert!(import_jar(&json!([cookie]).to_string()).is_ok());
        for field in ["partitionKey", "domain", "secure", "expires"] {
            let mut row = cookie.clone();
            row[field] = match field {
                "partitionKey" => json!({"topLevelSite":"https://gemini.google.com"}),
                "domain" => json!("external.test"),
                "secure" => json!(false),
                _ => json!(0),
            };
            let reason = import_jar(&json!([row]).to_string()).unwrap_err();
            assert!(!reason.contains("private-cookie"));
        }
    }
}

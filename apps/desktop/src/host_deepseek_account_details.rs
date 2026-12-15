//! Origin-bound Platform details and localized account notifications without raw response exposure.

use reqwest::{
    header::{HeaderMap, HeaderValue},
    Url,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{fmt, sync::OnceLock, time::Duration};

use super::{checked_headers, grant, Config, Metadata};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AccountError {
    Rejected,
    Expired,
}

impl fmt::Display for AccountError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Rejected => "DeepSeek account request was rejected",
            Self::Expired => "DeepSeek account session expired",
        })
    }
}
impl std::error::Error for AccountError {}

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum NotificationEvent {
    Displayed,
    CtaClicked,
    Dismissed,
}

impl NotificationEvent {
    fn wire(self) -> &'static str {
        match self {
            Self::Displayed => "displayed",
            Self::CtaClicked => "cta_clicked",
            Self::Dismissed => "dismissed",
        }
    }
}

pub(crate) enum AccountOperation {
    Profile,
    Balance,
    Notifications,
    NotificationContent(String),
    NotificationEvent(String, NotificationEvent),
}

impl Config {
    /// The caller owns credential revocation and discards results after its captured grant changes.
    pub(in super::super) async fn read_account(
        &self,
        record: &Value,
        metadata: &Metadata,
        operation: AccountOperation,
    ) -> Result<Value, AccountError> {
        let (token, issuer) = grant(record).map_err(|_| AccountError::Rejected)?;
        if issuer != self.platform_origin {
            return Err(AccountError::Rejected);
        }
        let (origin, path) = match &operation {
            AccountOperation::Profile => (&self.platform_origin, "/auth-api/v0/users/current"),
            AccountOperation::Balance => (&self.platform_origin, "/api/v0/users/get_user_summary"),
            AccountOperation::Notifications => {
                (&self.harness_origin, "/api/v0/users/notifications/list")
            }
            AccountOperation::NotificationContent(_) => {
                (&self.harness_origin, "/api/v0/users/notifications/content")
            }
            AccountOperation::NotificationEvent(_, _) => {
                (&self.harness_origin, "/api/v0/users/notifications/events")
            }
        };
        let mut url = Url::parse(origin).map_err(|_| AccountError::Rejected)?;
        url.set_path(path);
        if let AccountOperation::NotificationContent(id) = &operation {
            url.set_query(Some(&format!("id={}", encode_component(id))));
        }
        let client = self.client().map_err(|_| AccountError::Rejected)?;
        let headers = self.detail_headers(metadata, token)?;
        let request = if let AccountOperation::NotificationEvent(id, event) = &operation {
            client
                .post(url)
                .json(&json!({"notification_id":id,"type":event.wire()}))
        } else {
            client.get(url)
        };
        let timeout = if matches!(operation, AccountOperation::Balance) {
            self.balance_timeout_ms
        } else {
            self.request_timeout_ms
        };
        let mut response = request
            .headers(headers)
            .timeout(Duration::from_millis(timeout))
            .send()
            .await
            .map_err(|_| AccountError::Rejected)?;
        if response.status() == reqwest::StatusCode::UNAUTHORIZED {
            return Err(AccountError::Expired);
        }
        if !response.status().is_success() {
            return Err(AccountError::Rejected);
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| AccountError::Rejected)? {
            if chunk.len() > 65_536usize.saturating_sub(bytes.len()) {
                return Err(AccountError::Rejected);
            }
            bytes.extend_from_slice(&chunk);
        }
        let mut payload: Value =
            serde_json::from_slice(&bytes).map_err(|_| AccountError::Rejected)?;
        if payload["code"].as_f64() == Some(40003.0) {
            return Err(AccountError::Expired);
        }
        if payload["code"].as_f64() != Some(0.0)
            || payload["data"]["biz_code"].as_f64() != Some(0.0)
            || payload["data"].get("biz_data").is_none()
        {
            return Err(AccountError::Rejected);
        }
        let value = payload["data"]["biz_data"].take();
        match operation {
            AccountOperation::Profile => Ok(json!({"status":"ready","value":profile(&value)?})),
            AccountOperation::Balance => Ok(
                json!({"status":"ready","value":wallets(&value["normal_wallets"])? ,"bonusWallets":wallets(&value["bonus_wallets"])?}),
            ),
            AccountOperation::Notifications => notifications(&value),
            AccountOperation::NotificationContent(id) => {
                let value = notification(&value)?;
                if value["id"] != id {
                    return Err(AccountError::Rejected);
                }
                Ok(value)
            }
            AccountOperation::NotificationEvent(_, _) => value["acked"]
                .as_bool()
                .map(|_| json!(true))
                .ok_or(AccountError::Rejected),
        }
    }

    pub(super) fn detail_headers(
        &self,
        metadata: &Metadata,
        token: &str,
    ) -> Result<HeaderMap, AccountError> {
        let mut merged =
            checked_headers(&self.request_headers).map_err(|_| AccountError::Rejected)?;
        let overrides =
            checked_headers(&self.account_request_headers).map_err(|_| AccountError::Rejected)?;
        let cookie = overrides.get("cookie").map(|value| {
            merge_cookies(
                merged
                    .get("cookie")
                    .and_then(|value| value.to_str().ok())
                    .unwrap_or(""),
                value.to_str().unwrap_or(""),
            )
        });
        merged.extend(overrides);
        if let Some(cookie) = cookie {
            let mut value = HeaderValue::from_str(&cookie).map_err(|_| AccountError::Rejected)?;
            value.set_sensitive(true);
            merged.insert("cookie", value);
        }
        // Metadata is inserted last so deployment headers cannot impersonate the requesting client.
        let identity = self.headers(metadata).map_err(|_| AccountError::Rejected)?;
        for name in [
            "x-client-bundle-id",
            "x-client-platform",
            "x-client-version",
            "x-client-locale",
            "x-client-timezone-offset",
        ] {
            merged.insert(name, identity[name].clone());
        }
        let mut token = HeaderValue::from_str(token).map_err(|_| AccountError::Rejected)?;
        token.set_sensitive(true);
        merged.insert("x-dsh-auth-token", token);
        Ok(merged)
    }
}

fn merge_cookies(base: &str, overrides: &str) -> String {
    let mut pairs: Vec<(&str, &str)> = Vec::new();
    for header in [base, overrides] {
        for pair in header.split(';') {
            let Some((name, value)) = pair.split_once('=') else {
                continue;
            };
            if name.is_empty() {
                continue;
            }
            let name = name.trim();
            let value = value.trim();
            if let Some(pair) = pairs.iter_mut().find(|pair| pair.0 == name) {
                pair.1 = value;
            } else {
                pairs.push((name, value));
            }
        }
    }
    pairs
        .into_iter()
        .map(|(name, value)| format!("{name}={value}"))
        .collect::<Vec<_>>()
        .join("; ")
}

fn encode_component(value: &str) -> String {
    let mut encoded = String::new();
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&byte) {
            encoded.push(byte as char);
        } else {
            use std::fmt::Write;
            write!(&mut encoded, "%{byte:02X}").unwrap();
        }
    }
    encoded
}

fn string(value: &Value) -> Result<&str, AccountError> {
    value.as_str().ok_or(AccountError::Rejected)
}

fn nullish_string(value: Option<&Value>) -> Result<Value, AccountError> {
    match value {
        None | Some(Value::Null) => Ok(Value::Null),
        Some(value) => Ok(json!(string(value)?)),
    }
}

pub(super) fn initial_profile(value: &Value) -> Option<Value> {
    profile(value)
        .ok()
        .map(|value| json!({"status":"ready","value":value}))
}

fn profile(value: &Value) -> Result<Value, AccountError> {
    let email = string(&value["email"])?;
    let mobile = value.get("mobile").map(string).transpose()?;
    let mobile_number = value.get("mobile_number").map(string).transpose()?;
    let identity = value.get("id_profile").filter(|value| !value.is_null());
    let (name, avatar) = if let Some(identity) = identity {
        let name = identity.get("name").ok_or(AccountError::Rejected)?;
        (
            nullish_string(Some(name))?,
            nullish_string(identity.get("picture"))?,
        )
    } else {
        (Value::Null, Value::Null)
    };
    let nonempty = |value: Value| {
        if value.as_str() == Some("") {
            Value::Null
        } else {
            value
        }
    };
    if let Some(avatar) = avatar.as_str().filter(|avatar| !avatar.is_empty()) {
        let url = Url::parse(avatar).map_err(|_| AccountError::Rejected)?;
        if !matches!(url.scheme(), "http" | "https")
            || url.host_str().is_none()
            || !url.username().is_empty()
            || url.password().is_some()
        {
            return Err(AccountError::Rejected);
        }
    }
    let contact = mobile
        .into_iter()
        .chain(mobile_number)
        .chain(Some(email))
        .find(|value| !value.is_empty());
    Ok(
        json!({"id":nullish_string(value.get("id"))?,"name":nonempty(name),"avatarUrl":nonempty(avatar),"contact":contact}),
    )
}

fn wallets(value: &Value) -> Result<Vec<Value>, AccountError> {
    static DECIMAL: OnceLock<regex::Regex> = OnceLock::new();
    let decimal = DECIMAL.get_or_init(|| {
        regex::Regex::new(r"(?i)^-?(?:[0-9]+(?:\.[0-9]*)?|\.[0-9]+)(?:e[+-]?[0-9]+)?$").unwrap()
    });
    value
        .as_array()
        .ok_or(AccountError::Rejected)?
        .iter()
        .map(|wallet| {
            let currency = string(&wallet["currency"])?;
            let balance = string(&wallet["balance"])?;
            if !matches!(currency, "CNY" | "USD") || !decimal.is_match(balance) {
                return Err(AccountError::Rejected);
            }
            Ok(json!({"currency":currency,"balance":balance}))
        })
        .collect()
}

fn datetime(value: &Value) -> Result<&str, AccountError> {
    static DATETIME: OnceLock<regex::Regex> = OnceLock::new();
    let text = string(value)?;
    let format = DATETIME.get_or_init(|| regex::Regex::new(r"^[0-9]{4}-[0-9]{2}-[0-9]{2}T(?:[01][0-9]|2[0-3]):[0-5][0-9](?::[0-5][0-9](?:\.[0-9]+)?)?(?:Z|[+-](?:[01][0-9]|2[0-3]):[0-5][0-9])$").unwrap());
    if !format.is_match(text) || chrono::NaiveDate::parse_from_str(&text[..10], "%Y-%m-%d").is_err()
    {
        return Err(AccountError::Rejected);
    }
    Ok(text)
}

fn notification(value: &Value) -> Result<Value, AccountError> {
    let actions = value["actions"]
        .as_array()
        .ok_or(AccountError::Rejected)?
        .iter()
        .map(|action| {
            let label = string(&action["label"])?;
            let style = string(&action["style"])?;
            if !matches!(style, "primary" | "secondary") {
                return Err(AccountError::Rejected);
            }
            let target = match action["target"]["type"].as_str() {
                Some("dismiss") => json!({"type":"dismiss"}),
                Some("app_route") if action["target"]["name"] == "account" => {
                    json!({"type":"app_route","name":"account"})
                }
                _ => return Err(AccountError::Rejected),
            };
            Ok(json!({"label":label,"style":style,"target":target}))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let display = value.get("display_until").ok_or(AccountError::Rejected)?;
    let display = if display.is_null() {
        Value::Null
    } else {
        json!(datetime(display)?)
    };
    let mut projected = json!({"id":string(&value["id"])? ,"createdAt":datetime(&value["created_at"])? ,"displayUntil":display,"title":string(&value["title"])? ,"body":string(&value["body"])? ,"actions":actions});
    if let Some(data) = value.get("data") {
        projected["data"] = data.clone();
    }
    Ok(projected)
}

fn notifications(value: &Value) -> Result<Value, AccountError> {
    let delay = value["next_poll_after"]
        .as_f64()
        .filter(|value| value.is_finite() && *value > 0.0 && *value <= 2_147_483.647)
        .ok_or(AccountError::Rejected)?;
    let list = value["notifications"]
        .as_array()
        .ok_or(AccountError::Rejected)?;
    let accepted = list
        .iter()
        .filter_map(|value| notification(value).ok())
        .collect::<Vec<_>>();
    Ok(json!({"nextPollAfterSeconds":delay,"notifications":accepted}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
    };

    fn notice(id: &str) -> Value {
        json!({"id":id,"created_at":"2026-12-11T09:05:00+07:00","display_until":null,
            "title":"Account notice","body":"Plain text","actions":[{"label":"Account","style":"primary","target":{"type":"app_route","name":"account"}}],"data":{"campaign":"one"},"private":"discard"})
    }

    #[test]
    fn account_projections_discard_raw_fields_and_preserve_masked_identity_and_decimal_precision() {
        assert_eq!(profile(&json!({"id":"user-1","email":"email@example.test","mobile":"","mobile_number":"12***34","id_profile":{"name":"Display","picture":"https://example.test/avatar.png","private":"discard"},"token":"do-not-expose"})).unwrap(),
            json!({"id":"user-1","name":"Display","contact":"12***34","avatarUrl":"https://example.test/avatar.png"}));
        assert_eq!(
            profile(&json!({"email":""})).unwrap(),
            json!({"id":null,"name":null,"contact":null,"avatarUrl":null})
        );
        for balance in ["0E-16", "1e+3", ".5", "1.", "-0.00000000000000001"] {
            assert_eq!(
                wallets(&json!([{"currency":"CNY","balance":balance,"private":"discard"}]))
                    .unwrap(),
                vec![json!({"currency":"CNY","balance":balance})]
            );
        }
        for balance in ["NaN", "+1", " 1", "١", "1e", "Infinity"] {
            assert!(wallets(&json!([{"currency":"USD","balance":balance}])).is_err());
        }
        assert!(profile(
            &json!({"email":"x","id_profile":{"name":null,"picture":"javascript:alert(1)"}})
        )
        .is_err());
        assert!(profile(&json!({"email":"x","mobile":null})).is_err());
        assert!(initial_profile(&Value::Null).is_none());
        assert!(initial_profile(&json!({"email":42})).is_none());
        assert_eq!(
            initial_profile(&json!({"email":"masked@example.test"})).unwrap()["status"],
            "ready"
        );
    }

    #[test]
    fn notification_batches_skip_unsupported_entries_and_reject_bad_envelopes_or_actions() {
        assert!(datetime(&json!("2026-12-11T09:05+07:00")).is_ok());
        assert!(datetime(&json!("2026-12-11T24:05:00Z")).is_err());
        assert!(datetime(&json!("2026-12-11T09:05:60Z")).is_err());
        let valid = notice("first");
        let mut unsafe_action = notice("unsafe");
        unsafe_action["actions"][0]["target"] = json!({"type":"url","url":"javascript:bad"});
        let mut invalid_date = notice("date");
        invalid_date["created_at"] = json!("2026-02-30T09:05:00Z");
        let batch = notifications(&json!({"next_poll_after":0.25,"notifications":[valid,unsafe_action,invalid_date,notice("last")]})).unwrap();
        assert_eq!(
            batch["notifications"]
                .as_array()
                .unwrap()
                .iter()
                .map(|item| item["id"].as_str().unwrap())
                .collect::<Vec<_>>(),
            ["first", "last"]
        );
        assert!(batch["notifications"][0].get("private").is_none());
        assert_eq!(batch["notifications"][0]["data"], json!({"campaign":"one"}));
        for delay in [0.0, -1.0, 2_147_483.648] {
            assert!(notifications(&json!({"next_poll_after":delay,"notifications":[]})).is_err());
        }
        assert_eq!(
            merge_cookies("one=a; shared=old; bad", "shared=new; two=b"),
            "one=a; shared=new; two=b"
        );
        assert_eq!(
            encode_component("id /?&你好"),
            "id%20%2F%3F%26%E4%BD%A0%E5%A5%BD"
        );
    }

    async fn server(status: u16, body: Value) -> (String, tokio::task::JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let task = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut bytes = Vec::new();
            let mut chunk = [0; 1024];
            loop {
                let count = stream.read(&mut chunk).await.unwrap();
                if count == 0 {
                    break;
                }
                bytes.extend_from_slice(&chunk[..count]);
                if let Some(end) = bytes.windows(4).position(|part| part == b"\r\n\r\n") {
                    let text = String::from_utf8_lossy(&bytes[..end]);
                    let length = text
                        .lines()
                        .find_map(|line| {
                            line.to_ascii_lowercase()
                                .strip_prefix("content-length:")
                                .and_then(|value| value.trim().parse::<usize>().ok())
                        })
                        .unwrap_or(0);
                    if bytes.len() >= end + 4 + length {
                        break;
                    }
                }
                assert!(bytes.len() <= 65_536);
            }
            let body = body.to_string();
            stream.write_all(format!("HTTP/1.1 {status} Fixture\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len()).as_bytes()).await.unwrap();
            String::from_utf8(bytes).unwrap()
        });
        (origin, task)
    }

    fn config(origin: &str) -> Config {
        Config::parse(json!({"platformOrigin":origin,"harnessOrigin":origin,"allowLoopbackHttp":true,
            "requestHeaders":{"cookie":"base=a; shared=old","x-deployment":"base","x-client-version":"spoof"},
            "accountRequestHeaders":{"Cookie":"shared=new; extra=b","x-deployment":"override","x-client-version":"spoof-again"}})).unwrap()
    }

    fn record(origin: &str) -> Value {
        json!({"kind":"grant","payload":{"version":1,"token":"account-test-token","issuer":origin}})
    }

    #[tokio::test]
    async fn account_http_uses_bound_token_merged_headers_fixed_paths_and_safe_response() {
        let payload = json!({"code":0,"data":{"biz_code":0,"biz_data":{"email":"masked@example.test","token":"never-return"}}});
        let (origin, captured) = server(200, payload).await;
        let settings = config(&origin);
        let value = settings
            .read_account(
                &record(&origin),
                &Metadata::default(),
                AccountOperation::Profile,
            )
            .await
            .unwrap();
        assert_eq!(value["status"], "ready");
        assert!(value["value"].get("token").is_none());
        let wire = captured.await.unwrap().to_ascii_lowercase();
        assert!(wire.starts_with("get /auth-api/v0/users/current http/1.1"));
        assert!(wire.contains("x-dsh-auth-token: account-test-token"));
        assert!(wire.contains("cookie: base=a; shared=new; extra=b"));
        assert!(wire.contains("x-deployment: override"));
        assert!(!wire.contains("spoof"));

        let (origin, captured) = server(
            200,
            json!({"code":0,"data":{"biz_code":0,"biz_data":{"acked":false,"private":"discard"}}}),
        )
        .await;
        assert_eq!(
            config(&origin)
                .read_account(
                    &record(&origin),
                    &Metadata::default(),
                    AccountOperation::NotificationEvent("id".into(), NotificationEvent::Displayed)
                )
                .await
                .unwrap(),
            true
        );
        let wire = captured.await.unwrap();
        assert!(wire.starts_with("POST /api/v0/users/notifications/events HTTP/1.1"));
        assert!(wire.ends_with("{\"notification_id\":\"id\",\"type\":\"displayed\"}"));
    }

    #[tokio::test]
    async fn account_http_classifies_expiry_and_rejects_foreign_issuers_without_requests() {
        for (status, body, expected) in [
            (401, json!({"private":"discard"}), AccountError::Expired),
            (
                200,
                json!({"code":40003,"private":"discard"}),
                AccountError::Expired,
            ),
            (403, json!({"code":40003}), AccountError::Rejected),
            (
                200,
                json!({"code":0,"data":{"biz_code":1,"biz_data":{"private":"discard"}}}),
                AccountError::Rejected,
            ),
        ] {
            let (origin, captured) = server(status, body).await;
            assert_eq!(
                config(&origin)
                    .read_account(
                        &record(&origin),
                        &Metadata::default(),
                        AccountOperation::Balance
                    )
                    .await
                    .unwrap_err(),
                expected
            );
            captured.await.unwrap();
        }
        let config = Config::default();
        assert_eq!(
            config
                .read_account(
                    &record("https://foreign.test"),
                    &Metadata::default(),
                    AccountOperation::Notifications
                )
                .await
                .unwrap_err(),
            AccountError::Rejected
        );
    }

    #[tokio::test]
    async fn localized_notification_content_uses_only_configured_harness_and_checks_identity() {
        let id = "id /?&你好";
        let (harness, captured) = server(
            200,
            json!({"code":0.0,"data":{"biz_code":0.0,"biz_data":notice(id)}}),
        )
        .await;
        let settings =
            Config::parse(json!({"harnessOrigin":harness,"allowLoopbackHttp":true})).unwrap();
        let value = settings
            .read_account(
                &record(&settings.platform_origin),
                &Metadata::default(),
                AccountOperation::NotificationContent(id.into()),
            )
            .await
            .unwrap();
        assert_eq!(value["id"], id);
        let request = captured.await.unwrap();
        assert!(request.starts_with(
            "GET /api/v0/users/notifications/content?id=id%20%2F%3F%26%E4%BD%A0%E5%A5%BD HTTP/1.1"
        ));
        let (harness, captured) = server(
            200,
            json!({"code":0,"data":{"biz_code":0,"biz_data":notice("other")}}),
        )
        .await;
        let settings =
            Config::parse(json!({"harnessOrigin":harness,"allowLoopbackHttp":true})).unwrap();
        assert_eq!(
            settings
                .read_account(
                    &record(&settings.platform_origin),
                    &Metadata::default(),
                    AccountOperation::NotificationContent(id.into())
                )
                .await
                .unwrap_err(),
            AccountError::Rejected
        );
        captured.await.unwrap();
    }
}

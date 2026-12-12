//! ChatGPT device authorization and refresh; remote diagnostics never cross the public API.

use reqwest::{Client, Response, Url};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::{
    io,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use super::{accounts, documents::invalid};

#[derive(Clone, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub(super) struct Config {
    #[serde(rename = "issuerURL")]
    issuer: String,
    #[serde(rename = "usageURL")]
    usage: String,
    client_id: String,
    pub login_timeout_ms: u64,
    request_timeout_ms: u64,
    pub usage_timeout_ms: u64,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            issuer: "https://auth.openai.com".into(),
            usage: "https://chatgpt.com/backend-api/wham".into(),
            client_id: "app_EMoamEEZ73f0CkXaXp7hrann".into(),
            login_timeout_ms: 900_000,
            request_timeout_ms: 15_000,
            usage_timeout_ms: 15_000,
        }
    }
}

pub(super) fn resolve(raw: &Map<String, Value>) -> io::Result<Value> {
    if raw.keys().any(|key| key != "chatgpt") {
        return Err(invalid("unknown authorization settings"));
    }
    let config = Config::parse(raw.get("chatgpt").cloned().unwrap_or_else(|| json!({})))?;
    Ok(json!({"chatgpt":config}))
}

pub(super) fn schema() -> Value {
    json!({"chatgpt":{"type":"object","dict":{
        "issuerURL":{"type":"string"},"usageURL":{"type":"string"},"clientId":{"type":"string"},
        "loginTimeoutMs":{"type":"number"},"requestTimeoutMs":{"type":"number"},"usageTimeoutMs":{"type":"number"}}}})
}

impl Config {
    pub fn parse(value: Value) -> io::Result<Self> {
        let config: Self = serde_json::from_value(value)
            .map_err(|_| invalid("invalid ChatGPT authorization settings"))?;
        if !endpoint(&config.issuer)
            || !endpoint(&config.usage)
            || config.client_id.trim().is_empty()
            || config.client_id.len() > 512
            || !(1..=2_147_483_647).contains(&config.login_timeout_ms)
            || !(1..=30_000).contains(&config.request_timeout_ms)
            || !(1..=2_147_483_647).contains(&config.usage_timeout_ms)
        {
            return Err(invalid(
                "invalid ChatGPT authorization endpoint, client or deadline",
            ));
        }
        Ok(config)
    }

    pub fn client(&self) -> io::Result<Client> {
        Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .user_agent(concat!("hydra-harness/", env!("CARGO_PKG_VERSION")))
            .timeout(Duration::from_millis(self.request_timeout_ms))
            .build()
            .map_err(|_| invalid("OAuth HTTP client unavailable"))
    }

    pub async fn start(&self, client: &Client) -> io::Result<Device> {
        let (_, body) = response(
            client
                .post(format!(
                    "{}/api/accounts/deviceauth/usercode",
                    self.issuer.trim_end_matches('/')
                ))
                .json(&json!({"client_id":self.client_id}))
                .send()
                .await,
        )
        .await?;
        let id = nonempty(&body["device_auth_id"])?;
        let code = nonempty(&body["user_code"])?;
        if code.len() > 1024 {
            return Err(invalid("invalid device response"));
        }
        let seconds = body["interval"]
            .as_f64()
            .or_else(|| body["interval"].as_str()?.trim().parse().ok())
            .ok_or_else(|| invalid("invalid device interval"))?;
        if !seconds.is_finite() || !(0.0..=2_147_483.0).contains(&seconds) {
            return Err(invalid("invalid device interval"));
        }
        Ok(Device {
            id: id.into(),
            code: code.into(),
            interval: Duration::from_millis((seconds * 1000.0).floor().max(1000.0) as u64),
        })
    }

    pub fn notice(&self, device: &Device) -> Value {
        json!({"message":"Enter this code on the verification page to finish signing in.",
            "url":format!("{}/codex/device",self.issuer.trim_end_matches('/')),"code":device.code})
    }

    pub async fn poll(&self, client: &Client, device: &Device) -> io::Result<Poll> {
        let response = client
            .post(format!(
                "{}/api/accounts/deviceauth/token",
                self.issuer.trim_end_matches('/')
            ))
            .json(&json!({"device_auth_id":device.id,"user_code":device.code}))
            .send()
            .await
            .map_err(|_| invalid("device authorization request failed"))?;
        // This provider uses these statuses while consent is pending, without requiring a JSON body.
        if matches!(response.status().as_u16(), 403 | 404) {
            return Ok(Poll::Pending);
        }
        let (status, body) = response_any(Ok(response)).await?;
        if status.is_success() {
            return Ok(Poll::Complete(
                self.exchange(
                    client,
                    &[
                        ("grant_type", "authorization_code"),
                        ("code", nonempty(&body["authorization_code"])?),
                        ("code_verifier", nonempty(&body["code_verifier"])?),
                        (
                            "redirect_uri",
                            &format!("{}/deviceauth/callback", self.issuer.trim_end_matches('/')),
                        ),
                    ],
                )
                .await?,
            ));
        }
        let error = body["error"]
            .as_str()
            .or_else(|| body["error"]["code"].as_str());
        if error == Some("slow_down") {
            return Ok(Poll::SlowDown);
        }
        if matches!(
            error,
            Some("deviceauth_authorization_pending" | "authorization_pending")
        ) {
            return Ok(Poll::Pending);
        }
        Err(invalid("device authorization failed"))
    }

    pub async fn refresh(&self, client: &Client, credential: &Value) -> io::Result<Value> {
        self.check_scope(credential)?;
        let next = self
            .exchange(
                client,
                &[
                    ("grant_type", "refresh_token"),
                    ("refresh_token", nonempty(&credential["refresh"])?),
                ],
            )
            .await?;
        if next["accountId"] != credential["accountId"]
            || accounts::identity(&next) != accounts::identity(credential)
        {
            return Err(invalid("refresh changed the connected account"));
        }
        let mut merged = credential
            .as_object()
            .ok_or_else(|| invalid("invalid account credential"))?
            .clone();
        merged.extend(next.as_object().unwrap().clone());
        Ok(json!(merged))
    }

    async fn exchange(&self, client: &Client, fields: &[(&str, &str)]) -> io::Result<Value> {
        let mut form = Url::parse("http://localhost").unwrap();
        form.query_pairs_mut()
            .extend_pairs(fields)
            .append_pair("client_id", &self.client_id);
        let (_, body) = response(
            client
                .post(format!("{}/oauth/token", self.issuer.trim_end_matches('/')))
                .header("content-type", "application/x-www-form-urlencoded")
                .body(form.query().unwrap().to_owned())
                .send()
                .await,
        )
        .await?;
        let access = nonempty(&body["access_token"])?;
        let refresh = nonempty(&body["refresh_token"])?;
        let expires = body["expires_in"]
            .as_f64()
            .filter(|value| value.is_finite() && *value > 0.0)
            .map(|seconds| now() + seconds * 1000.0)
            .filter(|value| *value <= 9_007_199_254_740_991.0)
            .ok_or_else(|| invalid("invalid token expiration"))?;
        let claims = accounts::claims(access);
        let account = nonempty(&claims["https://api.openai.com/auth"]["chatgpt_account_id"])?;
        Ok(
            json!({"type":"oauth","access":access,"refresh":refresh,"expires":expires,"accountId":account,"hydraNativeAuth":self.scope()}),
        )
    }

    pub async fn usage(&self, client: &Client, credential: &Value) -> io::Result<Value> {
        self.check_scope(credential)?;
        let url = format!("{}/usage", self.usage.trim_end_matches('/'));
        let (_, body) = response(
            client
                .get(url)
                .header("cache-control", "no-store")
                .header("accept", "application/json")
                .bearer_auth(nonempty(&credential["access"])?)
                .header("chatgpt-account-id", nonempty(&credential["accountId"])?)
                .send()
                .await,
        )
        .await?;
        if body.get("rate_limit").is_none() && body.get("plan_type").is_none() {
            return Err(invalid("invalid usage response"));
        }
        let mut limits = Vec::new();
        windows("Codex", &body["rate_limit"], &mut limits)?;
        windows("Code review", &body["code_review_rate_limit"], &mut limits)?;
        if let Some(additional) = body.get("additional_rate_limits") {
            if !additional.is_null() {
                for row in additional
                    .as_array()
                    .ok_or_else(|| invalid("invalid usage response"))?
                {
                    let name = label(&row["limit_name"])
                        .or_else(|| label(&row["metered_feature"]))
                        .ok_or_else(|| invalid("invalid usage response"))?;
                    windows(&name, &row["rate_limit"], &mut limits)?;
                }
            }
        }
        if limits.len() > 256 {
            return Err(invalid("invalid usage response"));
        }
        let mut result = json!({"limits":limits,"fetchedAt":now()/1000.0});
        if let Some(plan) = label(&body["plan_type"]) {
            result["planType"] = json!(plan)
        }
        let mut credits = body["rate_limit_reset_credits"].clone();
        if reset_count(&credits).is_none() {
            if let Ok((_, extra)) = response(
                client
                    .get(format!(
                        "{}/rate-limit-reset-credits",
                        self.usage.trim_end_matches('/')
                    ))
                    .header("cache-control", "no-store")
                    .header("accept", "application/json")
                    .bearer_auth(nonempty(&credential["access"])?)
                    .header("chatgpt-account-id", nonempty(&credential["accountId"])?)
                    .send()
                    .await,
            )
            .await
            {
                credits = extra
            }
        }
        if let Some(count) = reset_count(&credits) {
            result["bankedResetCount"] = json!(count)
        }
        Ok(result)
    }

    pub fn check_scope(&self, credential: &Value) -> io::Result<()> {
        match credential.get("hydraNativeAuth") {
            Some(scope) if *scope == self.scope() => Ok(()),
            None if self.scope() == Self::default().scope() => Ok(()),
            _ => Err(invalid(
                "account authorization settings changed; sign in again",
            )),
        }
    }

    fn scope(&self) -> Value {
        let canonical = |url: &str| {
            Url::parse(url)
                .expect("validated OAuth URL")
                .as_str()
                .trim_end_matches('/')
                .to_owned()
        };
        json!({"issuerURL":canonical(&self.issuer),"usageURL":canonical(&self.usage),"clientId":self.client_id})
    }
}

fn reset_count(body: &Value) -> Option<u64> {
    body["available_count"]
        .as_u64()
        .filter(|value| *value <= 9_007_199_254_740_991)
        .or_else(|| body["credits"].as_array().map(|rows| rows.len() as u64))
}

pub(super) struct Device {
    id: String,
    code: String,
    pub interval: Duration,
}
pub(super) enum Poll {
    Pending,
    SlowDown,
    Complete(Value),
}

pub(super) fn now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64()
        * 1000.0
}

fn endpoint(value: &str) -> bool {
    Url::parse(value).is_ok_and(|url| {
        url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none()
            && url.host_str().is_some()
            && (url.scheme() == "https"
                || url.scheme() == "http"
                    && url.host_str().is_some_and(|host| {
                        host == "localhost"
                            || host
                                .parse::<std::net::IpAddr>()
                                .is_ok_and(|ip| ip.is_loopback())
                    }))
    })
}

async fn response(
    result: Result<Response, reqwest::Error>,
) -> io::Result<(reqwest::StatusCode, Value)> {
    let (status, body) = response_any(result).await?;
    if !status.is_success() {
        return Err(invalid("OAuth request failed"));
    }
    Ok((status, body))
}

async fn response_any(
    result: Result<Response, reqwest::Error>,
) -> io::Result<(reqwest::StatusCode, Value)> {
    let mut response = result.map_err(|_| invalid("OAuth request failed"))?;
    let status = response.status();
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| invalid("OAuth response failed"))?
    {
        if bytes.len() + chunk.len() > 1024 * 1024 {
            return Err(invalid("OAuth response too large"));
        }
        bytes.extend_from_slice(&chunk);
    }
    let body =
        serde_json::from_slice::<Value>(&bytes).map_err(|_| invalid("invalid OAuth response"))?;
    if !body.is_object() {
        return Err(invalid("invalid OAuth response"));
    }
    Ok((status, body))
}

fn nonempty(value: &Value) -> io::Result<&str> {
    value
        .as_str()
        .filter(|value| !value.is_empty())
        .ok_or_else(|| invalid("invalid OAuth response"))
}
fn label(value: &Value) -> Option<String> {
    value
        .as_str()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(|value| value.chars().take(128).collect())
}

fn windows(name: &str, value: &Value, output: &mut Vec<Value>) -> io::Result<()> {
    if value.is_null() {
        return Ok(());
    }
    if !value.is_object() {
        return Err(invalid("invalid usage response"));
    }
    for key in ["primary_window", "secondary_window"] {
        let row = &value[key];
        if row.is_null() {
            continue;
        }
        let percent = row["used_percent"]
            .as_f64()
            .filter(|value| value.is_finite() && (0.0..=100.0).contains(value))
            .ok_or_else(|| invalid("invalid usage response"))?;
        let mut result = json!({"name":name,"usedPercent":percent});
        if let Some(seconds) = row.get("limit_window_seconds") {
            let seconds = seconds
                .as_u64()
                .filter(|value| *value > 0 && *value <= 9_007_199_254_740_991)
                .ok_or_else(|| invalid("invalid usage window"))?;
            result["windowMinutes"] = json!(seconds.div_ceil(60));
        }
        if let Some(reset) = row.get("reset_at").filter(|value| !value.is_null()) {
            let seconds = reset
                .as_f64()
                .or_else(|| {
                    reset
                        .as_str()
                        .and_then(|value| {
                            time::OffsetDateTime::parse(
                                value,
                                &time::format_description::well_known::Rfc3339,
                            )
                            .ok()
                        })
                        .map(|value| value.unix_timestamp() as f64)
                })
                .filter(|value| value.is_finite() && (0.0..=8_640_000_000_000.0).contains(value))
                .ok_or_else(|| invalid("invalid usage reset"))?;
            result["resetsAt"] = json!(seconds.floor());
        }
        output.push(result);
    }
    Ok(())
}

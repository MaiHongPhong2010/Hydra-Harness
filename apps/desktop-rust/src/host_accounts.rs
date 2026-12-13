//! Canonical account-pool records; credential payloads stay behind their owning flow.

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{collections::HashSet, io};
use uuid::Uuid;

use super::{credentials::Credentials, documents::invalid};

pub(super) const CHATGPT: &str = "llm-account-auth/chatgpt";

pub(super) fn read(credentials: &Credentials, key: &str) -> io::Result<Vec<Value>> {
    let (scope, id) = key
        .split_once('/')
        .ok_or_else(|| invalid("invalid account pool key"))?;
    parse(credentials.snapshot().record(scope, id))
}

pub(super) fn parse(record: Option<&Value>) -> io::Result<Vec<Value>> {
    let Some(record) = record else {
        return Ok(Vec::new());
    };
    if record["kind"] != "grant" || record["payload"]["version"] != 1 {
        return Err(invalid("invalid account pool"));
    }
    let rows = record["payload"]["accounts"]
        .as_array()
        .ok_or_else(|| invalid("invalid account pool"))?;
    let mut ids = HashSet::new();
    for row in rows {
        if text(&row["id"], 256).is_none()
            || text(&row["label"], 512).is_none()
            || !ids.insert(row["id"].as_str().unwrap())
            || !valid_credential(&row["credential"])
        {
            return Err(invalid("invalid account entry"));
        }
    }
    Ok(rows.clone())
}

pub(super) fn view(rows: &[Value]) -> io::Result<Value> {
    if rows.len() > 256 {
        return Err(invalid("account inventory exceeds the wire limit"));
    }
    Ok(json!(rows
        .iter()
        .map(|row| json!({"id":row["id"],"label":row["label"]}))
        .collect::<Vec<_>>()))
}

pub(super) fn record(rows: Vec<Value>) -> Value {
    json!({"kind":"grant","payload":{"version":1,"accounts":rows}})
}

pub(super) fn remove(credentials: &Credentials, key: &str, id: &str) -> io::Result<bool> {
    credentials.modify_record(key, |current| {
        let mut rows = parse(current)?;
        let index = rows
            .iter()
            .position(|row| row["id"] == id)
            .ok_or_else(|| invalid("account unavailable"))?;
        rows.remove(index);
        Ok(Some(record(rows)))
    })
}

pub(super) fn add(current: Option<&Value>, credential: Value) -> io::Result<Value> {
    if !valid_credential(&credential) {
        return Err(invalid("invalid account credential"));
    }
    let mut rows = parse(current)?;
    let id = identity(&credential).unwrap_or_else(|| Uuid::new_v4().to_string());
    let claims = claims(credential["access"].as_str().unwrap_or(""));
    let auth = &claims["https://api.openai.com/auth"];
    let index = rows
        .iter()
        .position(|row| row["id"] == id)
        .unwrap_or(rows.len());
    if index == rows.len() && rows.len() >= 256 {
        return Err(invalid("account inventory limit reached"));
    }
    let profile = &claims["https://api.openai.com/profile"];
    let label = [&credential, profile, &claims, auth]
        .into_iter()
        .find_map(|source| {
            ["email", "emailAddress", "name", "preferred_username"]
                .iter()
                .find_map(|field| text(&source[*field], 512))
        })
        .or_else(|| text(&credential["accountId"], 512))
        .or_else(|| text(&credential["userId"], 512))
        .or_else(|| {
            ["accountId", "userId", "sub"]
                .iter()
                .find_map(|field| text(&claims[*field], 512))
        })
        .or_else(|| {
            [
                "accountId",
                "userId",
                "chatgpt_account_id",
                "chatgpt_user_id",
                "sub",
            ]
            .iter()
            .find_map(|field| text(&auth[*field], 512))
        })
        .map(str::to_owned)
        .unwrap_or_else(|| format!("ChatGPT account {}", index + 1));
    let row = json!({"id":id,"label":label,"credential":credential});
    if index == rows.len() {
        rows.push(row)
    } else {
        rows[index] = row
    }
    Ok(record(rows))
}

pub(super) fn identity(credential: &Value) -> Option<String> {
    let claims = claims(credential["access"].as_str().unwrap_or(""));
    let auth = &claims["https://api.openai.com/auth"];
    let first = |values: &[&Value], max| {
        values
            .iter()
            .find_map(|value| text(value, max))
            .map(str::to_owned)
    };
    let account = first(
        &[
            &credential["accountId"],
            &credential["account_id"],
            &credential["chatgptAccountId"],
            &credential["chatgpt_account_id"],
            &auth["chatgpt_account_id"],
            &claims["chatgpt_account_id"],
        ],
        256,
    );
    let workspace = first(
        &[
            &credential["workspaceId"],
            &credential["workspace_id"],
            &credential["organizationId"],
            &credential["organization_id"],
            &credential["orgId"],
            &credential["org_id"],
            &auth["workspace_id"],
            &auth["organization_id"],
            &claims["workspace_id"],
            &claims["organization_id"],
        ],
        256,
    );
    let user = first(
        &[
            &credential["userId"],
            &credential["user_id"],
            &credential["chatgptUserId"],
            &credential["chatgpt_user_id"],
            &auth["chatgpt_user_id"],
            &claims["user_id"],
            &claims["sub"],
        ],
        256,
    );
    let principal = account.or(workspace);
    let id = match (principal, user) {
        (Some(principal), Some(user)) => {
            let combined = format!("{principal}:{user}");
            if combined.encode_utf16().count() <= 256 {
                combined
            } else {
                Sha256::digest(json!([principal, user]).to_string().as_bytes())
                    .iter()
                    .map(|byte| format!("{byte:02x}"))
                    .collect()
            }
        }
        (Some(id), None) | (None, Some(id)) => id,
        (None, None) => first(
            &[
                &credential["email"],
                &credential["emailAddress"],
                &credential["id"],
            ],
            256,
        )?,
    };
    Some(id)
}

pub(super) fn claims(access: &str) -> Value {
    access
        .split('.')
        .nth(1)
        .and_then(|payload| URL_SAFE_NO_PAD.decode(payload.trim_end_matches('=')).ok())
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        .filter(Value::is_object)
        .unwrap_or(Value::Null)
}

fn text(value: &Value, max: usize) -> Option<&str> {
    value
        .as_str()
        .filter(|value| !value.is_empty() && value.encode_utf16().count() <= max)
}

fn valid_credential(value: &Value) -> bool {
    if !value.is_object() {
        return false;
    }
    match value["type"].as_str() {
        Some("oauth") => {
            text(&value["access"], usize::MAX).is_some()
                && text(&value["refresh"], usize::MAX).is_some()
                && value["expires"].as_f64().is_some_and(f64::is_finite)
        }
        Some("api_key") => {
            value
                .get("key")
                .is_none_or(|key| text(key, usize::MAX).is_some())
                && value.get("env").is_none_or(|env| {
                    env.as_object()
                        .is_some_and(|map| map.values().all(Value::is_string))
                })
        }
        _ => false,
    }
}

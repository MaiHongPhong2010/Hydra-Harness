//! Stream a configured Chat Completions model without a Node provider process.

use reqwest::{header, Client, Url};
use serde_json::{json, Value};
use std::{env, io, time::Duration};

pub(super) const PROVIDER: &str = "rust-chat-completions";
const MAX_SSE_BYTES: usize = 1024 * 1024;

pub(super) struct Model {
    client: Client,
    endpoint: Url,
    key: Option<String>,
    pub id: String,
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Part {
    Text,
    Reasoning,
}

pub(super) enum Update {
    Text(Part, String),
    Tool {
        index: u64,
        id: Option<String>,
        name: Option<String>,
        arguments: String,
    },
}

impl Part {
    pub fn name(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Reasoning => "reasoning",
        }
    }
}

impl Model {
    pub fn configured() -> io::Result<Option<Self>> {
        let Some(endpoint) = env::var_os("HYDRA_RUST_CHAT_ENDPOINT") else {
            return Ok(None);
        };
        let endpoint = endpoint
            .to_str()
            .and_then(|value| Url::parse(value).ok())
            .filter(|url| {
                url.scheme() == "https"
                    || (url.scheme() == "http" && url.host_str() == Some("127.0.0.1"))
            })
            .filter(|url| {
                url.username().is_empty() && url.password().is_none() && url.fragment().is_none()
            })
            .ok_or_else(|| {
                io::Error::other(
                    "Rust chat needs an HTTPS or IPv4 loopback Chat Completions endpoint",
                )
            })?;
        let id = env::var("HYDRA_RUST_CHAT_MODEL")
            .ok()
            .filter(|id| !id.trim().is_empty())
            .ok_or_else(|| io::Error::other("Rust chat requires HYDRA_RUST_CHAT_MODEL"))?;
        let key = env::var("HYDRA_RUST_CHAT_API_KEY")
            .ok()
            .filter(|key| !key.is_empty());
        let client = Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(10))
            .read_timeout(Duration::from_secs(60))
            .timeout(Duration::from_secs(300))
            .build()
            .map_err(io::Error::other)?;
        Ok(Some(Self {
            client,
            endpoint,
            key,
            id,
        }))
    }

    pub async fn stream(
        &self,
        messages: &[Value],
        deltas: tokio::sync::mpsc::Sender<Update>,
    ) -> io::Result<&'static str> {
        let mut request = self
            .client
            .post(self.endpoint.clone())
            .header(header::ACCEPT, "text/event-stream")
            .json(&json!({"model":self.id,"messages":messages,"stream":true,
                "tools":[{"type":"function","function":super::todo::schema()}]}));
        if let Some(key) = &self.key {
            request = request.bearer_auth(key);
        }
        let mut response = request
            .send()
            .await
            .map_err(|_| io::Error::other("model request failed"))?;
        if !response.status().is_success() {
            return Err(io::Error::other(format!(
                "model returned HTTP {}",
                response.status().as_u16()
            )));
        }
        if !response
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .is_some_and(|value| value.split(';').next() == Some("text/event-stream"))
        {
            return Err(io::Error::other("model did not open an event stream"));
        }
        let mut line = Vec::new();
        let mut data = Vec::new();
        let mut finish = None;
        while let Some(bytes) = response
            .chunk()
            .await
            .map_err(|_| io::Error::other("model stream was interrupted"))?
        {
            for part in bytes.split_inclusive(|&byte| byte == b'\n') {
                if line.len() + data.len() + part.len() > MAX_SSE_BYTES {
                    return Err(io::Error::other("model event is too large"));
                }
                line.extend_from_slice(part);
                if line.last() != Some(&b'\n') {
                    continue;
                }
                line.pop();
                if line.last() == Some(&b'\r') {
                    line.pop();
                }
                if line.is_empty() && !data.is_empty() {
                    data.pop();
                    if data == b"[DONE]" {
                        return finish.ok_or_else(|| {
                            io::Error::other("model stream omitted the finish reason")
                        });
                    }
                    let value: Value = serde_json::from_slice(&data)
                        .map_err(|_| io::Error::other("invalid model event"))?;
                    if value.get("error").is_some() {
                        return Err(io::Error::other("model reported a streaming error"));
                    }
                    let choice = &value["choices"][0];
                    if !choice.is_null() && finish.is_some() {
                        return Err(io::Error::other(
                            "model sent a choice after its finish reason",
                        ));
                    }
                    if let Some(calls) = choice["delta"]["tool_calls"].as_array() {
                        for call in calls {
                            let index = call["index"]
                                .as_u64()
                                .filter(|index| *index < 8)
                                .ok_or_else(|| io::Error::other("invalid model tool call index"))?;
                            deltas
                                .send(Update::Tool {
                                    index,
                                    id: call["id"].as_str().map(str::to_owned),
                                    name: call["function"]["name"].as_str().map(str::to_owned),
                                    arguments: call["function"]["arguments"]
                                        .as_str()
                                        .unwrap_or_default()
                                        .to_owned(),
                                })
                                .await
                                .map_err(|_| io::Error::other("model turn closed"))?;
                        }
                    }
                    for (field, kind) in [
                        ("reasoning_content", Part::Reasoning),
                        ("content", Part::Text),
                    ] {
                        if let Some(text) = choice["delta"][field]
                            .as_str()
                            .filter(|text| !text.is_empty())
                        {
                            deltas
                                .send(Update::Text(kind, text.to_owned()))
                                .await
                                .map_err(|_| io::Error::other("model turn closed"))?;
                        }
                    }
                    if let Some(reason) = choice["finish_reason"].as_str() {
                        finish = Some(match reason {
                            "stop" => "stop",
                            "length" => "max-tokens",
                            "tool_calls" => "tool-calls",
                            _ => {
                                return Err(io::Error::other(
                                    "model returned an unsupported finish reason",
                                ))
                            }
                        });
                    }
                    data.clear();
                } else if let Some(value) = line.strip_prefix(b"data:") {
                    data.extend_from_slice(value.strip_prefix(b" ").unwrap_or(value));
                    data.push(b'\n');
                }
                line.clear();
            }
        }
        Err(io::Error::other(
            "model stream ended without a complete terminal event",
        ))
    }
}

//! Declared ChatGPT image models using the Host's existing OAuth account leases.

use reqwest::{Client, Response, Url};
use serde_json::{json, Value};
use std::{sync::Arc, time::Duration};
use tokio::sync::watch;

use super::super::{account_pool::Pool, chatgpt};
use super::{cancelled, check_cancel, rejection, Endpoint, MISSING_CREDENTIAL};

const DEFAULTS: [(&str, &str); 2] = [
    ("gpt-image-1.5", "GPT Image 1.5"),
    ("gpt-image-2", "GPT Image 2"),
];

pub(super) fn builtin_image(id: &str) -> bool {
    DEFAULTS.iter().any(|(candidate, _)| *candidate == id)
}

/// Image defaults are independent of the installed conversation catalog and assert no entitlement.
pub(super) fn models(spec: &Value) -> Result<Vec<Value>, &'static str> {
    chatgpt::Config::parse(spec)?;
    Ok(model_rows(spec))
}

fn model_rows(spec: &Value) -> Vec<Value> {
    let defaults: Vec<Value> = DEFAULTS
        .iter()
        .map(|(id, name)| json!({"id":id,"name":name,"endpoints":["images/generations"]}))
        .collect();
    let Some(rows) = spec.get("models").and_then(Value::as_array) else {
        return defaults;
    };
    rows.iter().filter_map(|row| {
        let id=row["id"].as_str().expect("validated ChatGPT model");
        let explicit=row["endpoints"].as_array().filter(|items| !items.is_empty()).map(|items|items.iter().map(|item|item.as_str().expect("validated ChatGPT endpoint").into()).collect::<Vec<String>>());
        let endpoints=super::model_endpoints(id,"openai-responses",explicit.as_deref());
        if !endpoints.iter().any(|path| path == "images/generations") { return None; }
        let fallback=DEFAULTS.iter().find(|(candidate,_)|*candidate==id).map_or(id,|(_,name)|*name);
        let mut model=json!({"id":id,"name":row["name"].as_str().unwrap_or(fallback),"endpoints":["images/generations"]});
        if let Some(input)=row.get("inputModalities") { model["inputModalities"]=input.clone(); }
        Some(model)
    }).collect()
}

pub(super) struct Runtime {
    models: Vec<Value>,
    endpoint: Url,
    timeout: Duration,
    client: Client,
    pool: Arc<Pool>,
}

impl Runtime {
    pub fn resolve(spec: &Value, pool: Arc<Pool>) -> Result<Self, &'static str> {
        let config = chatgpt::Config::parse(spec)?;
        let mut endpoint = config.endpoint.clone();
        let path = endpoint
            .path()
            .strip_suffix("/responses")
            .ok_or("invalid ChatGPT image endpoint")?
            .to_owned();
        endpoint.set_path(&format!("{path}/images/generations"));
        let client = config
            .client()
            .map_err(|_| "ChatGPT image HTTP client is unavailable")?;
        Ok(Self {
            models: model_rows(spec),
            endpoint,
            timeout: config.options.timeout,
            client,
            pool,
        })
    }

    pub fn models(&self) -> &[Value] {
        &self.models
    }

    /// Admission precedes account selection; rejected or accepted requests are never resubmitted on transport loss.
    pub async fn request(
        &self,
        endpoint: Endpoint,
        body: &Value,
        model: &str,
        cancel: &mut watch::Receiver<bool>,
    ) -> Result<Response, String> {
        check_cancel(cancel)?;
        if endpoint != Endpoint::Images
            || !body.is_object()
            || !self.models.iter().any(|entry| entry["id"] == model)
        {
            return Err(
                "ChatGPT supports declared image generation models only; video is unavailable."
                    .into(),
            );
        }
        let deadline = tokio::time::Instant::now()
            .checked_add(self.timeout)
            .ok_or("ChatGPT image deadline exceeds the platform range.")?;
        if self.pool.stopped() {
            return Err("ChatGPT image account service stopped.".into());
        }
        let pool = Arc::clone(&self.pool);
        let ordered = tokio::task::spawn_blocking(move || pool.ordered());
        let ids = tokio::select! {
            biased;
            _=cancelled(cancel)=>return Err("Media generation cancelled.".into()),
            result=tokio::time::timeout_at(deadline,ordered)=>match result {
                Ok(Ok(Ok(ids)))=>ids,
                Ok(Ok(Err(error))) if error.to_string()=="chatgpt has no connected account"=>return Err(MISSING_CREDENTIAL.into()),
                Ok(Ok(Err(_)))=>return Err("ChatGPT image account inventory is invalid or unavailable.".into()),
                Ok(Err(_))=>return Err("ChatGPT image account selection failed.".into()),
                Err(_)=>return Err("ChatGPT image authorization deadline exceeded.".into()),
            }
        };
        let mut last_failure = "ChatGPT image account credential is unavailable.";
        for (index, id) in ids.iter().enumerate() {
            check_cancel(cancel)?;
            if self.pool.stopped() {
                return Err("ChatGPT image account service stopped.".into());
            }
            let lease = tokio::select! {
                biased;
                _=cancelled(cancel)=>return Err("Media generation cancelled.".into()),
                result=self.pool.lease(id.clone(),deadline)=>match result {
                    Ok(lease)=>lease,
                    Err(error) if matches!(error.to_string().as_str(),"selected account is unavailable"|"selected account has no OAuth credential")=>{last_failure="ChatGPT image account credential is invalid or retired.";continue;}
                    Err(_)=>return Err("ChatGPT image account authorization failed.".into()),
                }
            };
            let mut fields = body.clone();
            fields["model"] = json!(model);
            let builder = lease.headers(
                self.client
                    .post(self.endpoint.clone())
                    .header("content-type", "application/json")
                    .header("accept", "application/json")
                    .json(&fields),
            );
            let response = tokio::select! {
                biased;
                _=cancelled(cancel)=>return Err("Media generation cancelled.".into()),
                result=tokio::time::timeout_at(deadline,builder.send())=>match result {
                    Ok(Ok(response))=>response,
                    Ok(Err(_))=>return Err("ChatGPT image transport failed.".into()),
                    Err(_)=>return Err("ChatGPT image request deadline exceeded.".into()),
                }
            };
            if response.status().is_redirection() {
                return Err("ChatGPT image redirects are refused.".into());
            }
            if !rejection(response.status().as_u16()) || index + 1 == ids.len() {
                return Ok(response);
            }
            drop(response);
        }
        Err(last_failure.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        credentials::Credentials,
        profile::{Selection, Settings},
    };
    use std::{fs, path::Path};
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
        sync::{broadcast, mpsc},
    };

    fn write(home: &Path, name: &str, value: &Value) {
        let path = home.join(name);
        fs::write(&path, value.to_string()).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
        }
    }
    fn pool(home: &Path, settings: &Value, connected: bool) -> Arc<Pool> {
        write(home, "settings.yaml", settings);
        let accounts = if connected {
            vec![
                json!({"id":"fixture-account","label":"Fixture","credential":{"type":"oauth","access":"private-fixture-access","refresh":"private-fixture-refresh","expires":9000000000000u64,"accountId":"fixture-workspace"}}),
            ]
        } else {
            vec![]
        };
        write(
            home,
            ".credentials.yaml",
            &json!({"version":1,"refs":{},"records":{"llm-account-auth/chatgpt":{"kind":"grant","payload":{"version":1,"accounts":accounts}}}}),
        );
        let settings = Arc::new(
            Settings::open(home, Selection::new("__unselected__", "__unselected__")).unwrap(),
        );
        Pool::new(
            Arc::new(Credentials::open(home).unwrap()),
            settings,
            broadcast::channel(8).0,
            watch::channel(false).0,
        )
    }

    #[test]
    fn image_defaults_and_explicit_replacements_never_include_conversation_or_video() {
        assert_eq!(
            models(&json!({})).unwrap(),
            vec![
                json!({"id":"gpt-image-1.5","name":"GPT Image 1.5","endpoints":["images/generations"]}),
                json!({"id":"gpt-image-2","name":"GPT Image 2","endpoints":["images/generations"]})
            ]
        );
        assert_eq!(models(&json!({"models":[{"id":"gpt-image-2","name":"Chosen Image"},{"id":"ordinary-chat"}]})).unwrap(),vec![json!({"id":"gpt-image-2","name":"Chosen Image","endpoints":["images/generations"]})]);
    }

    #[tokio::test]
    async fn captured_endpoint_uses_owned_oauth_headers_and_unsupported_video_has_no_http() {
        let home = tempfile::tempdir().unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let spec = json!({"endpoint":base,"timeoutMs":5000});
        let settings = json!({"llm-account-auth":{"providers":{"chatgpt":spec}}});
        let pool = pool(home.path(), &settings, true);
        let runtime = Runtime::resolve(&spec, Arc::clone(&pool)).unwrap();
        let changed =
            json!({"llm-account-auth":{"providers":{"chatgpt":{"endpoint":"http://127.0.0.1:1"}}}});
        write(home.path(), "settings.yaml", &changed);
        let (tx, mut rx) = mpsc::unbounded_channel();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut bytes = Vec::new();
            let end = loop {
                let mut buf = [0; 2048];
                let n = socket.read(&mut buf).await.unwrap();
                assert!(n > 0);
                bytes.extend_from_slice(&buf[..n]);
                if let Some(i) = bytes.windows(4).position(|bytes| bytes == b"\r\n\r\n") {
                    break i + 4;
                }
            };
            let header = String::from_utf8(bytes[..end].to_vec()).unwrap();
            let length = header
                .lines()
                .find_map(|line| {
                    line.split_once(':')
                        .filter(|(key, _)| key.eq_ignore_ascii_case("content-length"))
                        .map(|(_, value)| value.trim().parse::<usize>().unwrap())
                })
                .unwrap();
            while bytes.len() < end + length {
                let mut buf = [0; 2048];
                let n = socket.read(&mut buf).await.unwrap();
                assert!(n > 0);
                bytes.extend_from_slice(&buf[..n]);
            }
            let field = |key: &str| {
                header.lines().find_map(|line| {
                    line.split_once(':')
                        .filter(|(name, _)| name.eq_ignore_ascii_case(key))
                        .map(|(_, value)| value.trim().to_owned())
                })
            };
            tx.send(json!({"path":header.lines().next().unwrap().split_whitespace().nth(1).unwrap(),"authorization":field("authorization"),"account":field("chatgpt-account-id"),"originator":field("originator"),"accept":field("accept"),"agent":field("user-agent"),"body":serde_json::from_slice::<Value>(&bytes[end..end+length]).unwrap()})).unwrap();
            socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}").await.unwrap();
        });
        let (_tx, mut cancel) = watch::channel(false);
        assert!(runtime
            .request(
                Endpoint::Videos,
                &json!({"prompt":"fixture"}),
                "gpt-image-1.5",
                &mut cancel
            )
            .await
            .unwrap_err()
            .contains("video"));
        assert!(rx.try_recv().is_err());
        let response = runtime
            .request(
                Endpoint::Images,
                &json!({"prompt":"exact fixture","n":1,"size":"1024x1024","model":"ignored"}),
                "gpt-image-1.5",
                &mut cancel,
            )
            .await
            .unwrap();
        assert_eq!(response.status(), 200);
        let call = rx.recv().await.unwrap();
        assert_eq!(call["path"], "/codex/images/generations");
        assert_eq!(call["authorization"], "Bearer private-fixture-access");
        assert_eq!(call["account"], "fixture-workspace");
        assert_eq!(call["originator"], "pi");
        assert_eq!(call["accept"], "application/json");
        assert!(call["agent"].as_str().unwrap().contains("hydra"));
        assert_eq!(
            call["body"],
            json!({"prompt":"exact fixture","n":1,"size":"1024x1024","model":"gpt-image-1.5"})
        );
        server.await.unwrap();
        pool.shutdown().await;
    }

    #[tokio::test]
    async fn missing_pool_and_invalid_endpoint_roles_remain_distinct() {
        let home = tempfile::tempdir().unwrap();
        let pool = pool(home.path(), &json!({}), false);
        let runtime =
            Runtime::resolve(&json!({"endpoint":"http://127.0.0.1:1"}), Arc::clone(&pool)).unwrap();
        let (_tx, mut cancel) = watch::channel(false);
        assert!(runtime
            .request(Endpoint::Videos, &json!({}), "gpt-image-1.5", &mut cancel)
            .await
            .unwrap_err()
            .contains("video"));
        assert_eq!(
            runtime
                .request(Endpoint::Images, &json!({}), "gpt-image-1.5", &mut cancel)
                .await
                .unwrap_err(),
            MISSING_CREDENTIAL
        );
        pool.shutdown().await;
    }
}

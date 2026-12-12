//! Complete accepted video jobs on their captured route without resubmission.

use reqwest::{header::HeaderMap, Client, Response, Url};
use serde_json::Value;
use std::time::Duration;
use tokio::sync::watch;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Protocol {
    OpenAi,
    Google,
    Xai,
}

/// The client must disable automatic redirects and carry no credential default headers.
pub(super) struct Route {
    pub protocol: Protocol,
    pub base_url: Url,
    pub headers: HeaderMap,
    pub client: Client,
}

pub(super) struct Limits {
    pub max_response_bytes: usize,
    pub poll_interval_ms: u64,
}

/// Return the completed response; the attachment owner bounds, cancels and persists its body.
pub(super) async fn complete(
    response: Response,
    route: Route,
    limits: Limits,
    cancel: &mut watch::Receiver<bool>,
) -> Result<Response, String> {
    check_cancel(cancel)?;
    if limits.max_response_bytes == 0
        || limits.poll_interval_ms == 0
        || limits.poll_interval_ms > 2_147_483_647
    {
        return Err("Invalid video polling limits.".into());
    }
    if response
        .headers()
        .get("content-type")
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.starts_with("video/"))
    {
        return media_response(response);
    }
    let base = normalized_base(&route.base_url)?;
    let mut job = parse(response, limits.max_response_bytes, cancel).await?;
    let path = job
        .path(route.protocol)
        .ok_or("Video provider returned an invalid job identifier.")?;
    let status_url = base
        .join(&path)
        .map_err(|_| "Video provider returned an invalid job identifier.")?;
    let mut download = loop {
        check_cancel(cancel)?;
        if let Some(download) = job.download(route.protocol, &path, &base)? {
            break download;
        }
        tokio::select! {
            biased;
            _ = cancelled(cancel) => return Err(aborted()),
            _ = tokio::time::sleep(Duration::from_millis(limits.poll_interval_ms)) => {}
        }
        let response = read(&route, status_url.clone(), true, cancel).await?;
        job = parse(response, limits.max_response_bytes, cancel).await?;
        if !job.matches(route.protocol, &path) {
            return Err("Video provider returned status for an unexpected job.".into());
        }
    };
    for _ in 0..=5 {
        let authenticated = download_auth(&base, &download, route.protocol)?;
        let response = read(&route, download.clone(), authenticated, cancel).await?;
        if matches!(response.status().as_u16(), 301 | 302 | 303 | 307 | 308) {
            let location = response
                .headers()
                .get("location")
                .and_then(|value| value.to_str().ok())
                .ok_or("Video download redirect has no location.")?;
            download = download
                .join(location)
                .map_err(|_| "Video provider returned an unsupported download URL.")?;
            continue;
        }
        if !response.status().is_success() {
            return Err(format!(
                "Video download failed (HTTP {}); the accepted job was not resubmitted.",
                response.status().as_u16()
            ));
        }
        check_cancel(cancel)?;
        return media_response(response);
    }
    Err("Video download exceeded the redirect limit.".into())
}

fn media_response(response: Response) -> Result<Response, String> {
    let media_type = response
        .headers()
        .get("content-type")
        .and_then(|value| value.to_str().ok())
        .unwrap_or("")
        .split(';')
        .next()
        .unwrap_or("")
        .trim();
    if !matches!(media_type, "video/mp4" | "video/webm") {
        return Err("Video provider did not return a completed MP4 or WebM video.".into());
    }
    Ok(response)
}

fn normalized_base(base: &Url) -> Result<Url, String> {
    let loopback = matches!(base.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
    if !base.username().is_empty()
        || base.password().is_some()
        || base.query().is_some()
        || base.fragment().is_some()
        || !(base.scheme() == "https" || base.scheme() == "http" && loopback)
    {
        return Err("Generation baseURL must use HTTPS or loopback HTTP without credentials, query, or fragment.".into());
    }
    Url::parse(&format!("{}/", base.as_str().trim_end_matches('/')))
        .map_err(|_| "Invalid video generation baseURL.".into())
}

fn download_auth(base: &Url, download: &Url, protocol: Protocol) -> Result<bool, String> {
    let same_origin = download.origin() == base.origin();
    let host = download.host_str().unwrap_or("");
    let delivery_host = match protocol {
        Protocol::Google => {
            host == "storage.googleapis.com" || host.ends_with(".googleusercontent.com")
        }
        Protocol::Xai => host.ends_with(".x.ai"),
        Protocol::OpenAi => false,
    };
    if !download.username().is_empty()
        || download.password().is_some()
        || download.fragment().is_some()
        || !(same_origin || download.scheme() == "https" && delivery_host)
    {
        return Err("Video provider returned an unsupported download URL.".into());
    }
    Ok(same_origin)
}

async fn read(
    route: &Route,
    url: Url,
    authenticated: bool,
    cancel: &mut watch::Receiver<bool>,
) -> Result<Response, String> {
    check_cancel(cancel)?;
    let mut request = route.client.get(url);
    if authenticated {
        request = request.headers(route.headers.clone());
    }
    tokio::select! {
        biased;
        _ = cancelled(cancel) => Err(aborted()),
        response = request.send() => response.map_err(|_| "Video provider request failed; the accepted job was not resubmitted.".into())
    }
}

async fn parse(
    mut response: Response,
    cap: usize,
    cancel: &mut watch::Receiver<bool>,
) -> Result<Job, String> {
    if !response.status().is_success() {
        return Err(format!(
            "Video job request failed (HTTP {}); the accepted job was not resubmitted.",
            response.status().as_u16()
        ));
    }
    let mut bytes = Vec::new();
    loop {
        let chunk = tokio::select! {
            biased;
            _ = cancelled(cancel) => return Err(aborted()),
            chunk = response.chunk() => chunk.map_err(|_| "Video job response stream failed; the accepted job was not resubmitted.")?
        };
        let Some(chunk) = chunk else { break };
        if chunk.len() > cap.saturating_sub(bytes.len()) {
            return Err("Video job response exceeds maxResponseBytes.".into());
        }
        bytes.extend_from_slice(&chunk);
    }
    let value: Value = serde_json::from_slice(&bytes)
        .map_err(|_| "Video provider returned an invalid job response.")?;
    Job::parse(&value).ok_or_else(|| "Video provider returned an invalid job response.".into())
}

#[derive(Debug)]
enum Job {
    Google {
        name: String,
        done: bool,
        error: bool,
        uri: Option<Url>,
    },
    OpenAi {
        id: String,
        status: String,
    },
    Xai {
        request_id: Option<String>,
        status: Option<String>,
        url: Option<Url>,
    },
}

impl Job {
    fn parse(value: &Value) -> Option<Self> {
        Self::google(value)
            .or_else(|| Self::openai(value))
            .or_else(|| Self::xai(value))
    }

    fn google(value: &Value) -> Option<Self> {
        let name = value.get("name")?.as_str()?;
        let parts: Vec<_> = name.split('/').collect();
        if parts.len() != 4
            || parts[0] != "models"
            || !identifier(parts[1], true)
            || parts[2] != "operations"
            || !identifier(parts[3], false)
        {
            return None;
        }
        let done = value
            .get("done")
            .map(Value::as_bool)
            .transpose_option()?
            .unwrap_or(false);
        let uri = match value.get("response") {
            None => None,
            Some(response) => {
                let samples = response
                    .get("generateVideoResponse")?
                    .get("generatedSamples")?
                    .as_array()?;
                if samples.len() != 1 {
                    return None;
                }
                Some(Url::parse(samples[0].get("video")?.get("uri")?.as_str()?).ok()?)
            }
        };
        Some(Self::Google {
            name: name.into(),
            done,
            error: value.get("error").is_some(),
            uri,
        })
    }

    fn openai(value: &Value) -> Option<Self> {
        let id = value.get("id")?.as_str()?;
        let status = value.get("status")?.as_str()?;
        if !identifier(id, false)
            || !matches!(status, "queued" | "in_progress" | "completed" | "failed")
        {
            return None;
        }
        Some(Self::OpenAi {
            id: id.into(),
            status: status.into(),
        })
    }

    fn xai(value: &Value) -> Option<Self> {
        let request_id = value
            .get("request_id")
            .map(Value::as_str)
            .transpose_option()?;
        let status = value.get("status").map(Value::as_str).transpose_option()?;
        if request_id.is_none() && status.is_none()
            || request_id.is_some_and(|id| !identifier(id, false))
            || status.is_some_and(|status| !matches!(status, "pending" | "done" | "expired"))
        {
            return None;
        }
        let url = value
            .get("video")
            .map(|video| Url::parse(video.get("url")?.as_str()?).ok())
            .transpose_option()?;
        Some(Self::Xai {
            request_id: request_id.map(str::to_owned),
            status: status.map(str::to_owned),
            url,
        })
    }

    fn path(&self, protocol: Protocol) -> Option<String> {
        match (protocol, self) {
            (Protocol::Google, Self::Google { name, .. }) => Some(name.clone()),
            (Protocol::OpenAi, Self::OpenAi { id, .. }) => Some(format!("videos/{id}")),
            (
                Protocol::Xai,
                Self::Xai {
                    request_id: Some(id),
                    ..
                },
            ) => Some(format!("videos/{id}")),
            _ => None,
        }
    }

    fn matches(&self, protocol: Protocol, path: &str) -> bool {
        match (protocol, self) {
            (Protocol::Google, Self::Google { name, .. }) => name == path,
            (Protocol::OpenAi, Self::OpenAi { id, .. }) => format!("videos/{id}") == path,
            (
                Protocol::Xai,
                Self::Xai {
                    request_id,
                    status: Some(_),
                    ..
                },
            ) => request_id
                .as_ref()
                .is_none_or(|id| format!("videos/{id}") == path),
            _ => false,
        }
    }

    fn download(&self, protocol: Protocol, path: &str, base: &Url) -> Result<Option<Url>, String> {
        let failed = match self {
            Self::Google { error, .. } => *error,
            Self::OpenAi { status, .. } => status == "failed",
            Self::Xai { status, .. } => status.as_deref() == Some("expired"),
        };
        if failed {
            return Err("Video generation failed; the accepted job was not resubmitted.".into());
        }
        match (protocol, self) {
            (
                Protocol::Google,
                Self::Google {
                    done: true, uri, ..
                },
            ) => uri
                .clone()
                .map(Some)
                .ok_or_else(|| "Video provider completed without a video.".into()),
            (Protocol::OpenAi, Self::OpenAi { status, .. }) if status == "completed" => base
                .join(&format!("{path}/content"))
                .map(Some)
                .map_err(|_| "Video provider returned an unsupported download URL.".into()),
            (
                Protocol::Xai,
                Self::Xai {
                    status: Some(status),
                    url,
                    ..
                },
            ) if status == "done" => url
                .clone()
                .map(Some)
                .ok_or_else(|| "Video provider completed without a video.".into()),
            _ => Ok(None),
        }
    }
}

fn identifier(value: &str, dot: bool) -> bool {
    !value.is_empty()
        && value.bytes().all(|byte| {
            byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-' || dot && byte == b'.'
        })
}

trait TransposeOption<T> {
    fn transpose_option(self) -> Option<Option<T>>;
}

impl<T> TransposeOption<T> for Option<Option<T>> {
    fn transpose_option(self) -> Option<Option<T>> {
        match self {
            None => Some(None),
            Some(value) => value.map(Some),
        }
    }
}

fn aborted() -> String {
    "Video operation aborted; the accepted job was not resubmitted.".into()
}

fn check_cancel(cancel: &watch::Receiver<bool>) -> Result<(), String> {
    if *cancel.borrow() {
        Err(aborted())
    } else {
        Ok(())
    }
}

async fn cancelled(cancel: &mut watch::Receiver<bool>) {
    loop {
        if *cancel.borrow() {
            return;
        }
        if cancel.changed().await.is_err() {
            std::future::pending::<()>().await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
        task::JoinHandle,
    };

    fn base() -> Url {
        Url::parse("https://provider.example/v1/").unwrap()
    }

    #[test]
    fn provider_jobs_keep_identity_and_reject_incomplete_metadata() {
        let google = Job::parse(&json!({"name":"models/veo-3.1/operations/job_1","done":true,
            "response":{"generateVideoResponse":{"generatedSamples":[{"video":{"uri":"https://storage.googleapis.com/complete.mp4?signature=private"}}]}}})).unwrap();
        assert_eq!(
            google.path(Protocol::Google).as_deref(),
            Some("models/veo-3.1/operations/job_1")
        );
        assert!(google
            .download(Protocol::Google, "", &base())
            .unwrap()
            .is_some());
        let openai = Job::parse(&json!({"id":"job-1","status":"completed"})).unwrap();
        assert_eq!(
            openai
                .download(Protocol::OpenAi, "videos/job-1", &base())
                .unwrap()
                .unwrap()
                .as_str(),
            "https://provider.example/v1/videos/job-1/content"
        );
        let xai =
            Job::parse(&json!({"status":"done","video":{"url":"https://cdn.x.ai/a.mp4"}})).unwrap();
        assert!(xai.matches(Protocol::Xai, "videos/job-1"));
        assert!(xai.path(Protocol::Xai).is_none());
        assert!(!openai.matches(Protocol::OpenAi, "videos/another"));
        assert!(!google.matches(Protocol::Google, "models/veo-3.1/operations/another"));
        assert!(
            !Job::parse(&json!({"request_id":"another","status":"pending"}))
                .unwrap()
                .matches(Protocol::Xai, "videos/job-1")
        );
        for invalid in [
            json!({"name":"models/../operations/job","done":null}),
            json!({"name":"models/veo/operations/a/b"}),
            json!({"name":"models/veo/operations/a","response":{}}),
            json!({"id":"../job","status":"queued"}),
            json!({"id":"job","status":"unknown"}),
            json!({"request_id":null,"status":"pending"}),
            json!({"request_id":"job","status":null}),
            json!({"request_id":"job","video":{"url":"not-a-url"}}),
            json!({}),
        ] {
            assert!(Job::parse(&invalid).is_none(), "{invalid}");
        }
    }

    #[test]
    fn accepted_job_failures_and_empty_completion_never_propose_another_job() {
        for value in [
            json!({"name":"models/veo/operations/a","error":null}),
            json!({"id":"job","status":"failed"}),
            json!({"request_id":"job","status":"expired"}),
        ] {
            assert_eq!(
                Job::parse(&value)
                    .unwrap()
                    .download(Protocol::OpenAi, "videos/job", &base())
                    .unwrap_err(),
                "Video generation failed; the accepted job was not resubmitted."
            );
        }
        for (value, protocol) in [
            (
                json!({"name":"models/veo/operations/a","done":true}),
                Protocol::Google,
            ),
            (json!({"status":"done"}), Protocol::Xai),
        ] {
            assert_eq!(
                Job::parse(&value)
                    .unwrap()
                    .download(protocol, "videos/job", &base())
                    .unwrap_err(),
                "Video provider completed without a video."
            );
        }
    }

    #[test]
    fn delivery_urls_only_receive_route_auth_on_the_original_origin() {
        assert!(download_auth(
            &base(),
            &Url::parse("https://provider.example/content?signature=private").unwrap(),
            Protocol::OpenAi
        )
        .unwrap());
        for (url, protocol) in [
            (
                "https://storage.googleapis.com/content?signature=private",
                Protocol::Google,
            ),
            (
                "https://delivery.googleusercontent.com/content",
                Protocol::Google,
            ),
            ("https://video.x.ai/content", Protocol::Xai),
        ] {
            assert!(!download_auth(&base(), &Url::parse(url).unwrap(), protocol).unwrap());
        }
        for url in [
            "https://other.example/content",
            "https://storage.googleapis.com.evil.example/content",
            "https://googleusercontent.com/content",
            "https://user:secret@provider.example/content",
            "https://provider.example/content#private",
            "http://storage.googleapis.com/content",
            "file:///private/video.mp4",
        ] {
            assert!(download_auth(&base(), &Url::parse(url).unwrap(), Protocol::Google).is_err());
        }
        for url in [
            "http://127.0.0.1:1234/v1",
            "http://[::1]:1234/v1",
            "http://localhost:1234/v1",
            "https://provider.example/v1///",
        ] {
            assert!(normalized_base(&Url::parse(url).unwrap()).is_ok());
        }
        for url in [
            "http://other.example/v1",
            "https://provider.example/v1?private",
            "https://user:private@provider.example/v1",
            "https://provider.example/v1#private",
        ] {
            assert!(normalized_base(&Url::parse(url).unwrap()).is_err());
        }
    }

    async fn server(
        replies: Vec<(&'static str, &'static str, &'static str)>,
    ) -> (Url, JoinHandle<Vec<String>>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = Url::parse(&format!("http://{}/v1/", listener.local_addr().unwrap())).unwrap();
        let task = tokio::spawn(async move {
            let mut requests = Vec::new();
            for (status, content_type, body) in replies {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut request = Vec::new();
                let mut piece = [0u8; 512];
                while !request.windows(4).any(|part| part == b"\r\n\r\n") {
                    let count = stream.read(&mut piece).await.unwrap();
                    assert!(count != 0 && request.len() + count <= 8192);
                    request.extend_from_slice(&piece[..count]);
                }
                requests.push(String::from_utf8(request).unwrap());
                stream.write_all(format!("HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).as_bytes()).await.unwrap();
                stream.shutdown().await.unwrap();
            }
            requests
        });
        (base, task)
    }

    fn route(base_url: Url) -> Route {
        let mut headers = HeaderMap::new();
        headers.insert("authorization", "Bearer private-fixture".parse().unwrap());
        Route {
            protocol: Protocol::OpenAi,
            base_url,
            headers,
            client: Client::builder()
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .unwrap(),
        }
    }

    fn limits() -> Limits {
        Limits {
            max_response_bytes: 4096,
            poll_interval_ms: 1,
        }
    }

    #[tokio::test]
    async fn accepted_job_polls_only_its_saved_path_and_returns_the_video_stream() {
        let (base, server) = server(vec![
            (
                "200 OK",
                "application/json",
                r#"{"id":"job_1","status":"queued"}"#,
            ),
            (
                "200 OK",
                "application/json",
                r#"{"id":"job_1","status":"in_progress"}"#,
            ),
            (
                "200 OK",
                "application/json",
                r#"{"id":"job_1","status":"completed"}"#,
            ),
            ("200 OK", "video/mp4; charset=binary", "video bytes"),
        ])
        .await;
        let route = route(base);
        let response = route
            .client
            .get(route.base_url.join("submitted").unwrap())
            .send()
            .await
            .unwrap();
        let (_sender, mut cancel) = watch::channel(false);
        let response = complete(response, route, limits(), &mut cancel)
            .await
            .unwrap();
        assert_eq!(response.bytes().await.unwrap().as_ref(), b"video bytes");
        let requests = server.await.unwrap();
        assert!(requests[0].starts_with("GET /v1/submitted HTTP/1.1"));
        for request in &requests[1..3] {
            assert!(request.starts_with("GET /v1/videos/job_1 HTTP/1.1"));
            assert!(request
                .to_ascii_lowercase()
                .contains("authorization: bearer private-fixture\r\n"));
        }
        assert!(requests[3].starts_with("GET /v1/videos/job_1/content HTTP/1.1"));
        assert!(requests.iter().all(|request| !request.starts_with("POST ")));
    }

    #[tokio::test]
    async fn unexpected_status_identity_and_oversized_metadata_stop_without_download() {
        for (second, cap, expected) in [
            (
                r#"{"id":"other","status":"completed"}"#,
                4096,
                "Video provider returned status for an unexpected job.",
            ),
            (
                r#"{"id":"job_1","status":"completed","extra":"too long"}"#,
                40,
                "Video job response exceeds maxResponseBytes.",
            ),
        ] {
            let (base, server) = server(vec![
                (
                    "200 OK",
                    "application/json",
                    r#"{"id":"job_1","status":"queued"}"#,
                ),
                ("200 OK", "application/json", second),
            ])
            .await;
            let route = route(base);
            let response = route
                .client
                .get(route.base_url.join("submitted").unwrap())
                .send()
                .await
                .unwrap();
            let (_sender, mut cancel) = watch::channel(false);
            let mut limits = limits();
            limits.max_response_bytes = cap;
            assert_eq!(
                complete(response, route, limits, &mut cancel)
                    .await
                    .unwrap_err(),
                expected
            );
            assert_eq!(server.await.unwrap().len(), 2);
        }
    }

    #[tokio::test]
    async fn cancellation_before_polling_drops_the_accepted_response_without_http_followup() {
        let (base, server) = server(vec![(
            "200 OK",
            "application/json",
            r#"{"id":"job_1","status":"queued"}"#,
        )])
        .await;
        let route = route(base);
        let response = route
            .client
            .get(route.base_url.join("submitted").unwrap())
            .send()
            .await
            .unwrap();
        let (_sender, mut cancel) = watch::channel(true);
        assert_eq!(
            complete(response, route, limits(), &mut cancel)
                .await
                .unwrap_err(),
            aborted()
        );
        assert_eq!(server.await.unwrap().len(), 1);
    }
}

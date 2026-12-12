//! Canonical Obsidian graph tools over authenticated, identity-verified MCP operations.

#[path = "rust_host_knowledge_graph.rs"]
mod graph;

use reqwest::{header, redirect, Url};
use rmcp::{
    model::{CallToolRequestParams, ClientConfig, Implementation},
    service::RunningService,
    transport::{
        streamable_http_client::StreamableHttpClientTransportConfig, StreamableHttpClientTransport,
    },
    RoleClient, ServiceExt,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{fmt, future::Future, io, time::Duration};
use tokio::{sync::watch, time::timeout};

pub(super) const NAMESPACE: &str = "obsidian-knowledge";
const API_KEY_REF: &str = "OBSIDIAN_API_KEY";
const DEFAULT_URL: &str = "http://127.0.0.1:27123/mcp/";
const TIMEOUT: Duration = Duration::from_millis(5000);
const MAX_RESPONSE: usize = 1024 * 1024;
type Client = RunningService<RoleClient, ClientConfig>;

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Config {
    #[serde(default = "default_url")]
    mcp_url: String,
}
fn default_url() -> String {
    DEFAULT_URL.into()
}

impl Config {
    pub fn defaults() -> Value {
        json!({"mcpUrl":DEFAULT_URL})
    }
    pub fn schema() -> Value {
        json!({"mcpUrl":{"type":"string"}})
    }
    pub fn parse(raw: &Value) -> io::Result<Self> {
        let mut config: Self = serde_json::from_value(raw.clone()).map_err(|_| invalid_config())?;
        let url = Url::parse(&config.mcp_url).map_err(|_| invalid_config())?;
        if !matches!(url.scheme(), "http" | "https")
            || url.host_str() != Some("127.0.0.1")
            || !url.username().is_empty()
            || url.password().is_some_and(|value| !value.is_empty())
            || url.query().is_some_and(|value| !value.is_empty())
            || url.fragment().is_some_and(|value| !value.is_empty())
            || url.path() != "/mcp/"
        {
            return Err(invalid_config());
        }
        config.mcp_url = url.to_string();
        Ok(config)
    }
}
fn invalid_config() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        "obsidian-knowledge mcpUrl must be a loopback http(s)://127.0.0.1:<port>/mcp/ endpoint",
    )
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Tool {
    Read,
    Recall,
    SaveApproved,
}
impl Tool {
    pub const ALL: [Self; 3] = [Self::Read, Self::Recall, Self::SaveApproved];
    pub fn name(self) -> &'static str {
        match self {
            Self::Read => "obsidian_knowledge_read",
            Self::Recall => "obsidian_knowledge_recall",
            Self::SaveApproved => "obsidian_knowledge_save_approved",
        }
    }
    pub fn schema(self) -> Value {
        let (description, fields, required) = match self {
            Self::Read => ("Read 1 to 32 complete Obsidian notes by exact extensionless paths returned from recall. The whole batch fails rather than returning partial or truncated evidence.", json!({"paths":{"type":"array","items":{"type":"string"},"description":"Exact paths returned by obsidian_knowledge_recall, without .md extensions."}}), vec!["paths"]),
            Self::Recall => ("Recall concise Obsidian context and exact related paths by following wikilinks from the strongest matches. Call once per intent, then batch the needed paths through obsidian_knowledge_read. An empty result is not proof that a feature is absent.", json!({"query":{"type":"string","description":"Focused feature, UI, or test-case terms (2 to 160 characters)."}}), vec!["query"]),
            Self::SaveApproved => ("Save approved test knowledge to the configured Obsidian vault. Call only after the user explicitly approves the exact proposal; approval must be the literal approved-by-user.", json!({"approval":{"type":"string","const":"approved-by-user","description":"Literal confirmation after explicit user approval."},"title":{"type":"string","description":"Short title for the approved proposal."},"content":{"type":"string","description":"Approved test cases or knowledge, including uncertainty where applicable."},"evidence":{"type":"string","description":"User context and source-note paths that justify the proposal."}}), vec!["approval","title","content","evidence"]),
        };
        json!({"name":self.name(),"description":description,"parameters":{"type":"object","additionalProperties":false,"properties":fields,"required":required}})
    }
}

pub(super) fn instruction() -> &'static str {
    "Use Obsidian tools for requests that need evidence from the user's vault. Use obsidian_knowledge_recall once per distinct intent. It returns short ranked context plus exact related paths from Obsidian wikilinks; choose the needed paths, then call obsidian_knowledge_read once with up to 32 paths before relying on source fields. An excerpt or graph edge locates evidence but does not prove a blank field or absent feature. Do not call raw Obsidian MCP tools or search the vault through glob, grep, or filesystem tools. If MCP or a required complete note is unavailable, report the vault evidence as Unresolved and continue any work that can proceed independently. Coverage requires a complete individual UAT case with matching context, action, and expected result; feature and index notes only identify candidates. In an approved proposal evidence field, list the user context and source-note paths that justify the proposal."
}

pub(super) fn api_key<'a>(
    credentials: &'a super::credentials::CredentialSnapshot<'_>,
) -> Option<&'a str> {
    credentials.key(API_KEY_REF).filter(|key| !key.is_empty())
}

#[derive(Clone, Copy)]
pub(super) struct Error {
    pub code: &'static str,
    pub message: &'static str,
}
impl fmt::Display for Error {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str(self.message)
    }
}
impl fmt::Debug for Error {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.debug_struct("KnowledgeError")
            .field("code", &self.code)
            .finish()
    }
}
impl std::error::Error for Error {}
impl Error {
    pub fn details(&self) -> Value {
        json!({"name":"KnowledgeError","code":self.code,"message":self.message})
    }
}
fn failure() -> Error {
    Error {
        code: "OBSIDIAN_MCP_FAILED",
        message: "Obsidian MCP failed or returned invalid knowledge; report Unresolved",
    }
}
fn unavailable() -> Error {
    Error { code:"OBSIDIAN_MCP_UNAVAILABLE", message:"Obsidian MCP is unavailable; enable the local Obsidian MCP server and configure OBSIDIAN_API_KEY" }
}
fn invalid() -> Error {
    Error {
        code: "OBSIDIAN_INVALID_REQUEST",
        message: "Invalid Obsidian knowledge query, exact paths, or approved proposal",
    }
}
fn aborted() -> Error {
    Error {
        code: "OBSIDIAN_ABORTED",
        message: "Obsidian knowledge operation was canceled",
    }
}

pub(super) struct Output {
    pub text: String,
    pub value: Value,
}
#[derive(Clone)]
pub(super) struct Runtime {
    config: Config,
    key: String,
}
pub(super) enum Prepared {
    Read(Operation),
    Save(PreparedSave),
}
pub(super) struct Operation {
    runtime: Runtime,
    action: ReadAction,
}
enum ReadAction {
    Notes(Vec<String>),
    Recall(String),
}
/// Exact validated proposal. Only the Host's durably approved branch may call `commit`.
pub(super) struct PreparedSave {
    runtime: Runtime,
    title: String,
    content: String,
    evidence: String,
}
impl PreparedSave {
    pub fn approval_reason(&self) -> &'static str {
        "Saving or replacing Obsidian knowledge requires explicit user approval for this exact proposal."
    }
    pub async fn commit(self, cancel: &watch::Receiver<bool>) -> Result<Output, Error> {
        let note = graph::approved(&self.title, &self.content, &self.evidence)?;
        let mut client = self.runtime.connect(cancel).await?;
        let result = async {
            self.runtime.verify(&client, cancel).await?;
            let ack = call(
                &client,
                "vault_write",
                json!({"path":format!("{}.md",note.path),"content":note.markdown}),
                cancel,
            )
            .await?;
            if ack["message"] != "OK" {
                return Err(failure());
            }
            let readback = read_note(&client, &note.path, cancel).await?;
            if readback.markdown != note.markdown {
                return Err(failure());
            }
            Ok(Output {
                text: format!("Saved approved Obsidian knowledge: {}", note.path),
                value: json!({"path":note.path}),
            })
        }
        .await;
        let closed = client.close().await;
        result.and_then(|output| closed.map(|_| output).map_err(|_| failure()))
    }
}

impl Runtime {
    pub fn resolve(
        config: Config,
        credentials: &super::credentials::CredentialSnapshot<'_>,
    ) -> Result<Self, Error> {
        Ok(Self {
            config,
            key: api_key(credentials).ok_or_else(unavailable)?.to_owned(),
        })
    }
    pub fn prepare(&self, tool: Tool, arguments: &str) -> Result<Prepared, Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Read {
            paths: Vec<String>,
        }
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Recall {
            query: String,
        }
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Save {
            approval: String,
            title: String,
            content: String,
            evidence: String,
        }
        match tool {
            Tool::Read => {
                let args: Read = serde_json::from_str(arguments).map_err(|_| invalid())?;
                Ok(Prepared::Read(Operation {
                    runtime: self.clone(),
                    action: ReadAction::Notes(graph::paths(&args.paths)?),
                }))
            }
            Tool::Recall => {
                let args: Recall = serde_json::from_str(arguments).map_err(|_| invalid())?;
                graph::terms(&args.query)?;
                Ok(Prepared::Read(Operation {
                    runtime: self.clone(),
                    action: ReadAction::Recall(args.query),
                }))
            }
            Tool::SaveApproved => {
                let args: Save = serde_json::from_str(arguments).map_err(|_| invalid())?;
                if args.approval != "approved-by-user" {
                    return Err(invalid());
                }
                graph::validate_approved(&args.title, &args.content, &args.evidence)?;
                Ok(Prepared::Save(PreparedSave {
                    runtime: self.clone(),
                    title: args.title,
                    content: args.content,
                    evidence: args.evidence,
                }))
            }
        }
    }
    async fn connect(&self, cancel: &watch::Receiver<bool>) -> Result<Client, Error> {
        let mut config =
            StreamableHttpClientTransportConfig::with_uri(self.config.mcp_url.as_str());
        let mut auth = header::HeaderValue::from_str(&format!("Bearer {}", self.key))
            .map_err(|_| unavailable())?;
        auth.set_sensitive(true);
        config.custom_headers.insert(header::AUTHORIZATION, auth);
        config.max_json_response_size = MAX_RESPONSE;
        config.max_sse_event_size = MAX_RESPONSE;
        config.reinit_on_expired_session = false;
        let http = reqwest::Client::builder()
            .redirect(redirect::Policy::none())
            .no_proxy()
            .connect_timeout(TIMEOUT)
            .build()
            .map_err(|_| failure())?;
        let transport = StreamableHttpClientTransport::with_client(http, config);
        let mut client = ClientConfig::default();
        client.client_info = Implementation::new("hydra-obsidian-knowledge", "0.1.0");
        bounded(cancel, client.serve(transport))
            .await?
            .map_err(|_| unavailable())
    }
    async fn verify(&self, client: &Client, cancel: &watch::Receiver<bool>) -> Result<(), Error> {
        let marker = read_note(client, graph::MARKER, cancel).await?;
        if graph::trim(&marker.markdown).is_empty() {
            return Err(failure());
        }
        Ok(())
    }
    async fn notes(
        &self,
        paths: &[String],
        cancel: &watch::Receiver<bool>,
    ) -> Result<Vec<graph::Note>, Error> {
        let mut client = self.connect(cancel).await?;
        let result = async {
            self.verify(&client, cancel).await?;
            let mut notes = Vec::new();
            let mut bytes = 0usize;
            for path in paths {
                let note = read_note(&client, path, cancel).await?;
                bytes = bytes.checked_add(note.markdown.len()).ok_or_else(failure)?;
                if bytes > graph::MAX_BYTES {
                    return Err(failure());
                }
                notes.push(note);
            }
            Ok(notes)
        }
        .await;
        let closed = client.close().await;
        result.and_then(|notes| closed.map(|_| notes).map_err(|_| failure()))
    }
    async fn search(
        &self,
        query: &str,
        cancel: &watch::Receiver<bool>,
    ) -> Result<Vec<graph::Match>, Error> {
        let mut client = self.connect(cancel).await?;
        let result = async {
            self.verify(&client, cancel).await?;
            let payload = call(
                &client,
                "search_simple",
                json!({"query":query,"contextLength":180}),
                cancel,
            )
            .await?;
            graph::rank(payload, query)
        }
        .await;
        let closed = client.close().await;
        result.and_then(|matches| closed.map(|_| matches).map_err(|_| failure()))
    }
}

impl Operation {
    pub async fn run(self, cancel: &watch::Receiver<bool>) -> Result<Output, Error> {
        match self.action {
            ReadAction::Notes(paths) => {
                let notes = self.runtime.notes(&paths, cancel).await?;
                let text = format!(
                    "Obsidian knowledge notes via obsidian-mcp:\n\n{}",
                    notes
                        .iter()
                        .map(|note| format!(
                            "Obsidian knowledge note: {}\n\n{}",
                            note.path, note.markdown
                        ))
                        .collect::<Vec<_>>()
                        .join("\n\n---\n\n")
                );
                Ok(Output {
                    text,
                    value: json!({"backend":"obsidian-mcp","notes":notes}),
                })
            }
            ReadAction::Recall(query) => {
                let matches = self.runtime.search(&query, cancel).await?;
                let seeds = if matches.is_empty() {
                    Vec::new()
                } else {
                    self.runtime
                        .notes(
                            &matches
                                .iter()
                                .take(3)
                                .map(|note| note.path.clone())
                                .collect::<Vec<_>>(),
                            cancel,
                        )
                        .await?
                };
                let (matches, related) = graph::recall(matches, &seeds, &query)?;
                let text = if matches.is_empty() {
                    format!("No Obsidian knowledge matched via obsidian-mcp: {query}")
                } else {
                    format!("Obsidian knowledge recall via obsidian-mcp for {query}:\n\nMatches:\n{}\n\nRelated exact paths:\n{}",matches.iter().map(|note|format!("- {}: {}",note.path,note.excerpt)).collect::<Vec<_>>().join("\n"),if related.is_empty(){"- None".into()}else{related.iter().map(|note|format!("- {} (from {})",note.path,note.source_path)).collect::<Vec<_>>().join("\n")})
                };
                Ok(Output {
                    text,
                    value: json!({"query":query,"backend":"obsidian-mcp","matches":matches,"related":related}),
                })
            }
        }
    }
}

async fn read_note(
    client: &Client,
    path: &str,
    cancel: &watch::Receiver<bool>,
) -> Result<graph::Note, Error> {
    let expected = format!("{path}.md");
    let payload = call(client, "vault_read", json!({"path":expected}), cancel).await?;
    let markdown = payload["content"].as_str().ok_or_else(failure)?;
    if payload["path"] != expected || markdown.len() > graph::MAX_BYTES {
        return Err(failure());
    }
    Ok(graph::Note {
        path: path.into(),
        markdown: markdown.into(),
    })
}
async fn call(
    client: &Client,
    name: &str,
    arguments: Value,
    cancel: &watch::Receiver<bool>,
) -> Result<Value, Error> {
    let request = CallToolRequestParams::new(name.to_owned()).with_arguments(
        arguments
            .as_object()
            .expect("owned MCP arguments are an object")
            .clone(),
    );
    let response = bounded(cancel, client.call_tool(request))
        .await?
        .map_err(|_| failure())?;
    let response = serde_json::to_value(response).map_err(|_| failure())?;
    if response["isError"] == true {
        return Err(failure());
    }
    let content = response["content"]
        .as_array()
        .filter(|content| content.len() == 1)
        .ok_or_else(failure)?;
    if content[0]["type"] != "text" {
        return Err(failure());
    }
    serde_json::from_str(content[0]["text"].as_str().ok_or_else(failure)?).map_err(|_| failure())
}
async fn bounded<T>(
    cancel: &watch::Receiver<bool>,
    future: impl Future<Output = T>,
) -> Result<T, Error> {
    if *cancel.borrow() {
        return Err(aborted());
    }
    tokio::select! { biased; _ = cancelled(cancel) => Err(aborted()), result = timeout(TIMEOUT,future) => result.map_err(|_|unavailable()) }
}
async fn cancelled(cancel: &watch::Receiver<bool>) {
    let mut cancel = cancel.clone();
    let _changed = cancel.wait_for(|cancelled| *cancelled).await;
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn endpoint_and_arguments_reject_untrusted_locations_and_claimed_approval() {
        assert!(Config::parse(&Config::defaults()).is_ok());
        for url in [
            "http://localhost:27123/mcp/",
            "http://127.0.0.1:27123/mcp/?token=private",
            "https://user:private@127.0.0.1/mcp/",
            "http://127.0.0.1/other",
        ] {
            assert!(Config::parse(&json!({"mcpUrl":url})).is_err());
        }
        let runtime = Runtime {
            config: Config::parse(&Config::defaults()).unwrap(),
            key: "fixture".into(),
        };
        assert!(runtime
            .prepare(
                Tool::SaveApproved,
                r#"{"approval":true,"title":"Title","content":"Content","evidence":"User"}"#
            )
            .is_err());
        assert!(matches!(runtime.prepare(Tool::SaveApproved,r#"{"approval":"approved-by-user","title":"Title","content":"Content","evidence":"User"}"#).unwrap(),Prepared::Save(_)));
    }
}

//! Authenticated coordinates address persisted deliverables; native handoffs never accept a request path.

use super::{fs_tools, host_actions::HostActions};
use hydra_desktop_rust::files::WorkspaceFiles;
use serde_json::{json, Value};
use std::{io, path::PathBuf};

pub(super) const OPEN_PATH: &str = "/api/present.open";
pub(super) const HOST_PATH: &str = "/api/present.host";
const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Action {
    Open,
    Reveal,
}
#[derive(Debug)]
pub(super) struct Request {
    pub session_id: String,
    pub seq: u64,
    pub index: usize,
    pub action: Action,
    pub application: Option<String>,
}
#[derive(Debug)]
pub(super) struct Reply {
    pub status: u16,
    pub body: Option<Value>,
    pub text: Option<&'static str>,
}
impl Reply {
    pub fn error(status: u16, text: &'static str) -> Self {
        Self {
            status,
            body: None,
            text: Some(text),
        }
    }
    fn json(body: Value) -> Self {
        Self {
            status: 200,
            body: Some(body),
            text: None,
        }
    }
}
impl Request {
    pub fn parse(query: Option<&str>) -> Result<Self, Reply> {
        let invalid = || Reply::error(400, "Invalid Presented file coordinates.");
        let url = reqwest::Url::parse(&format!("http://localhost/?{}", query.ok_or_else(invalid)?))
            .map_err(|_| invalid())?;
        let fields: Vec<_> = url.query_pairs().into_owned().collect();
        let field = |name: &str| {
            fields
                .iter()
                .find(|(key, _)| key == name)
                .map(|(_, value)| value.clone())
        };
        let action = match field("action").as_deref() {
            None | Some("open") => Action::Open,
            Some("reveal") => Action::Reveal,
            _ => return Err(Reply::error(400, "Invalid file action.")),
        };
        let session_id = field("sessionId")
            .filter(|id| !id.is_empty())
            .ok_or_else(invalid)?;
        let coordinate = |name: &str| -> Result<u64, Reply> {
            let value = field(name).ok_or_else(invalid)?;
            if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
                return Err(invalid());
            }
            value
                .parse::<u64>()
                .ok()
                .filter(|value| *value <= MAX_SAFE_INTEGER)
                .ok_or_else(invalid)
        };
        let seq = coordinate("seq")?;
        let index = usize::try_from(coordinate("index")?).map_err(|_| invalid())?;
        Ok(Self {
            session_id,
            seq,
            index,
            action,
            application: field("application"),
        })
    }
}

/// Created only after an authorized caller supplies the exact durable event and its Session root.
pub(super) struct Verified {
    workspace: WorkspaceFiles,
    path: PathBuf,
    _file: cap_std::fs::File,
}

pub(super) fn verify(request: &Request, event: &Value, root: PathBuf) -> Result<Verified, Reply> {
    let missing = || Reply::error(404, "Presented file not found in this Session result.");
    if event["seq"].as_u64() != Some(request.seq) || event["type"] != "deliverables/presented" {
        return Err(missing());
    }
    if event
        .get("sessionId")
        .is_some_and(|id| id.as_str() != Some(request.session_id.as_str()))
    {
        return Err(missing());
    }
    let data = &event["data"];
    if !data["turn"]
        .as_u64()
        .is_some_and(|turn| (1..=MAX_SAFE_INTEGER).contains(&turn))
        || !data["callId"].as_str().is_some_and(|id| !id.is_empty())
    {
        return Err(missing());
    }
    let file = data["files"]
        .as_array()
        .and_then(|files| files.get(request.index))
        .ok_or_else(missing)?;
    let path = file["path"]
        .as_str()
        .filter(|path| !path.trim().is_empty())
        .ok_or_else(missing)?;
    if file
        .get("description")
        .is_some_and(|description| !description.is_string())
    {
        return Err(missing());
    }
    let workspace = WorkspaceFiles::open(root).map_err(file_error)?;
    let path = fs_tools::target(&workspace, path).map_err(file_error)?;
    let file = workspace.open_confined(&path).map_err(file_error)?;
    Ok(Verified {
        workspace,
        path,
        _file: file,
    })
}

/// Application discovery returns an empty list until a native association provider is composed.
pub(super) async fn respond(
    actions: &HostActions,
    method: &str,
    request: &Request,
    verified: Verified,
) -> Reply {
    if !actions.can_open_path() {
        return Reply::error(409, "Host desktop unavailable.");
    }
    if !matches!(method, "GET" | "POST") {
        return Reply::error(405, "Unsupported file action method.");
    }
    let _current = match verified.workspace.open_confined(&verified.path) {
        Ok(file) => file,
        Err(error) => return file_error(error),
    };
    if method == "GET" {
        return Reply::json(json!([]));
    }
    if request.action == Action::Open && request.application.is_some() {
        return Reply::error(422, "Native application selection is unavailable.");
    }
    let Some(path) = verified.path.to_str() else {
        return Reply::error(422, "Path has no verified Host path.");
    };
    let method = match request.action {
        Action::Open => "host.openPath",
        Action::Reveal => "host.revealPath",
    };
    let result = actions.rpc(method, &json!({"path":path})).await;
    if result["ok"] == true {
        Reply {
            status: 204,
            body: None,
            text: None,
        }
    } else if result["error"]["code"] == "cancelled" {
        Reply::error(409, "Presented file action was cancelled.")
    } else {
        Reply::error(500, "Presented file unavailable.")
    }
}

pub(super) fn host(actions: &HostActions) -> Reply {
    let available = actions.can_open_path();
    let name = std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .ok()
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| std::env::consts::OS.into());
    let manager = if cfg!(windows) {
        Some("explorer")
    } else if cfg!(target_os = "macos") {
        Some("finder")
    } else if cfg!(target_os = "linux") {
        Some("directory")
    } else {
        None
    };
    Reply::json(json!({"name":name,"available":available&&manager.is_some(),"fileManager":manager}))
}

fn file_error(error: io::Error) -> Reply {
    match error.kind() {
        io::ErrorKind::NotFound
        | io::ErrorKind::NotADirectory
        | io::ErrorKind::IsADirectory
        | io::ErrorKind::InvalidInput => Reply::error(404, "Presented file unavailable."),
        io::ErrorKind::PermissionDenied => Reply::error(403, "Presented file access denied."),
        _ => Reply::error(500, "Presented file unavailable."),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn request() -> Request {
        Request::parse(Some("sessionId=owner&seq=7&index=0")).unwrap()
    }
    fn event(path: &str) -> Value {
        json!({"seq":7,"type":"deliverables/presented","data":{"turn":1,"callId":"present-1","files":[{"path":path}]}})
    }
    #[test]
    fn coordinates_match_browser_urls_without_accepting_a_native_path() {
        let parsed = Request::parse(Some(
            "sessionId=owner%20name&seq=07&index=0&action=reveal&application=ignored",
        ))
        .unwrap();
        assert_eq!(parsed.session_id, "owner name");
        assert_eq!(parsed.seq, 7);
        assert_eq!(parsed.action, Action::Reveal);
        for query in [
            "sessionId=x&seq=1&index=-1",
            "sessionId=x&seq=1.5&index=0",
            "sessionId=x&seq=9007199254740992&index=0",
            "sessionId=&seq=1&index=0",
            "sessionId=x&seq=1&index=0&action=execute",
            "path=C%3A%5Cprivate.txt",
        ] {
            assert_eq!(Request::parse(Some(query)).unwrap_err().status, 400);
        }
    }
    #[test]
    fn only_the_addressed_persisted_declaration_can_select_a_file() {
        let directory = tempfile::tempdir().unwrap();
        std::fs::write(directory.path().join("result.txt"), "result").unwrap();
        assert!(verify(
            &request(),
            &event("result.txt"),
            directory.path().to_owned()
        )
        .is_ok());
        let mut other = event("result.txt");
        other["seq"] = json!(8);
        assert_eq!(
            verify(&request(), &other, directory.path().to_owned())
                .err()
                .unwrap()
                .status,
            404
        );
        other = event("result.txt");
        other["type"] = json!("tool/result");
        assert_eq!(
            verify(&request(), &other, directory.path().to_owned())
                .err()
                .unwrap()
                .status,
            404
        );
        other = event("result.txt");
        other["sessionId"] = json!("other");
        assert!(verify(&request(), &other, directory.path().to_owned()).is_err());
        assert_eq!(
            verify(
                &request(),
                &event("missing.txt"),
                directory.path().to_owned()
            )
            .err()
            .unwrap()
            .status,
            404
        );
        assert_eq!(
            verify(
                &request(),
                &event("../private.txt"),
                directory.path().to_owned()
            )
            .err()
            .unwrap()
            .status,
            403
        );
    }
    #[test]
    fn hard_links_cannot_turn_a_declaration_into_an_unconfined_handoff() {
        let directory = tempfile::tempdir().unwrap();
        std::fs::write(directory.path().join("original.txt"), "result").unwrap();
        std::fs::hard_link(
            directory.path().join("original.txt"),
            directory.path().join("alias.txt"),
        )
        .unwrap();
        assert_eq!(
            verify(&request(), &event("alias.txt"), directory.path().to_owned())
                .err()
                .unwrap()
                .status,
            403
        );
    }
    #[tokio::test]
    async fn a_deleted_file_and_unregistered_application_never_reach_the_desktop() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("result.txt");
        std::fs::write(&path, "result").unwrap();
        let actions = HostActions::new(
            "127.0.0.1",
            directory.path().to_owned(),
            super::super::host_actions::Config::default(),
        )
        .unwrap();
        let verified = verify(
            &request(),
            &event("result.txt"),
            directory.path().to_owned(),
        )
        .unwrap_or_else(|_| panic!("existing file"));
        std::fs::remove_file(&path).unwrap();
        if actions.can_open_path() {
            assert_eq!(
                respond(&actions, "POST", &request(), verified).await.status,
                404
            );
        }
        std::fs::write(&path, "result").unwrap();
        let verified = verify(
            &request(),
            &event("result.txt"),
            directory.path().to_owned(),
        )
        .unwrap_or_else(|_| panic!("existing file"));
        let mut request = request();
        request.application = Some("unregistered-executable".into());
        let result = respond(&actions, "POST", &request, verified).await;
        assert_eq!(
            result.status,
            if actions.can_open_path() { 422 } else { 409 }
        );
        actions.shutdown().await;
    }
}

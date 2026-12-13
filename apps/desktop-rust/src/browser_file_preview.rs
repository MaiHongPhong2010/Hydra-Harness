//! Local preview resources belong to one Browser tab and one confined directory.

use crate::files::WorkspaceFiles;
use hydra_desktop_rust::preview_assets::{content_type, relative_path, valid_segment, ReviewedScripts, MAX_BYTES};
use std::{borrow::Cow, io, path::{Path, PathBuf}, sync::Arc};
use tauri::Url;
use wry::{http::{Method, Request, Response}, WebViewBuilder, WebViewBuilderExtWindows};

const SCHEME: &str = "hydra-file";

#[derive(Clone)]
pub(super) struct Preview {
    pub url: Url,
    files: Arc<WorkspaceFiles>,
    authority: String,
    root: PathBuf,
    path: PathBuf,
    document: Arc<Vec<u8>>,
    reviewed: ReviewedScripts,
}

pub(super) fn preview_origin(url: &Url) -> bool {
    url.host_str().is_some_and(|host| host.starts_with("hydra-file.") && host.ends_with(".localhost"))
}

pub(super) fn document(path: &Path) -> bool {
    content_type(path).is_some_and(|mime| matches!(mime, "text/html; charset=utf-8" | "application/pdf")
        || mime.starts_with("image/"))
}

impl Preview {
    pub fn open(root: PathBuf, path: &Path, profile: &Path) -> io::Result<Self> {
        let invalid = || io::Error::other("The file must be inside the current workspace to open in Browser");
        let relative = path.strip_prefix(&root).map_err(|_| invalid())?;
        if !relative.components().all(|component| {
            matches!(component, std::path::Component::Normal(name) if name.to_str().is_some_and(valid_segment))
        }) {
            return Err(invalid());
        }
        let directory = path.parent().ok_or_else(invalid)?;
        let files = Arc::new(WorkspaceFiles::open(directory.to_path_buf())?);
        let name = path.file_name().and_then(|name| name.to_str()).ok_or_else(invalid)?;
        let document = files.snapshot(path, MAX_BYTES)?
            .ok_or_else(|| io::Error::other("The preview file no longer exists"))?;
        let reviewed = if content_type(path) == Some("text/html; charset=utf-8") {
            ReviewedScripts::load(profile, path, &document.bytes)?
        } else {
            ReviewedScripts::default()
        };
        let authority = format!("{}.localhost", uuid::Uuid::new_v4().simple());
        let mut url = Url::parse(&format!("https://{SCHEME}.{authority}/")).expect("fixed preview origin");
        url.path_segments_mut().expect("hierarchical preview URL").pop_if_empty().push(name);
        Ok(Self { url, files, authority, root, path: path.to_owned(),
            document: Arc::new(document.bytes), reviewed })
    }

    pub fn reopen(&self, profile: &Path) -> io::Result<Self> {
        Self::open(self.root.clone(), &self.path, profile)
    }

    pub fn script(&self, url: &Url) -> Option<&[u8]> {
        self.reviewed.script(url)
    }

    pub fn install<'a>(&self, builder: WebViewBuilder<'a>) -> WebViewBuilder<'a> {
        let preview = self.clone();
        builder.with_https_scheme(true).with_asynchronous_custom_protocol(SCHEME.into(), move |_, request, responder| {
            let preview = preview.clone();
            tauri::async_runtime::spawn_blocking(move || responder.respond(preview.response(request)));
        })
    }

    fn response(&self, request: Request<Vec<u8>>) -> Response<Cow<'static, [u8]>> {
        let reply = |status, mime, bytes| Response::builder()
            .status(status)
            .header("Content-Type", mime)
            .header("X-Content-Type-Options", "nosniff")
            .header("Content-Security-Policy", self.reviewed.csp())
            .header("Referrer-Policy", "no-referrer")
            .header("Cache-Control", "no-store")
            .body(bytes).expect("fixed preview response headers");
        let uri = request.uri();
        if request.method() != Method::GET || uri.scheme_str() != Some(SCHEME)
            || uri.authority().is_none_or(|authority| authority.as_str() != self.authority) {
            return reply(403_u16, "text/plain", Cow::Borrowed(&b"Preview request refused"[..]));
        }
        if let Some(path) = relative_path(uri.path()) {
            if let Some(mime) = content_type(&path) {
                if uri.path() == self.url.path() {
                    return reply(200_u16, mime, Cow::Owned(self.document.as_ref().clone()));
                }
                if mime == "text/html; charset=utf-8" {
                    return reply(403_u16, "text/plain", Cow::Borrowed(&b"Open this HTML file separately to review its scripts"[..]));
                }
                if let Ok(Some(file)) = self.files.snapshot(&self.files.root.join(path), MAX_BYTES) {
                    return reply(200_u16, mime, Cow::Owned(file.bytes));
                }
            }
        }
        reply(404_u16, "text/plain", Cow::Borrowed(&b"Preview file is unavailable"[..]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_resolves_local_assets_and_refuses_paths_outside_its_directory() {
        let workspace = tempfile::tempdir().unwrap();
        let site = workspace.path().join("site");
        std::fs::create_dir(&site).unwrap();
        let document = site.join("báo cáo +&.html");
        std::fs::write(&document, b"<h1>Preview</h1>").unwrap();
        std::fs::write(site.join("style.css"), b"body { color: red }").unwrap();
        std::fs::write(site.join("other.html"), b"<script>other document</script>").unwrap();
        std::fs::write(workspace.path().join("other.html"), b"private").unwrap();
        let preview = Preview::open(workspace.path().to_owned(), &document, workspace.path()).unwrap();
        let get = |path: &str| preview.response(Request::get(format!("{SCHEME}://{}{path}", preview.authority))
            .body(Vec::new()).unwrap());
        assert_eq!(get(preview.url.path()).body().as_ref(), b"<h1>Preview</h1>");
        assert_eq!(get(preview.url.path()).headers()["content-security-policy"], ReviewedScripts::default().csp());
        assert_eq!(get("/style.css").headers()["content-type"], "text/css; charset=utf-8");
        assert_eq!(get("/other.html").status(), 403);
        for path in ["/../other.html", "/%2e%2e/other.html", "/a%5c..%5cother.html", "/.env", "/%2e%2e%2fother.html", "/a%3ab.html"] {
            assert_eq!(get(path).status(), 404, "{path}");
        }
        let foreign = Request::get("hydra-file://another.localhost/style.css").body(Vec::new()).unwrap();
        assert_eq!(preview.response(foreign).status(), 403);
    }

    #[test]
    fn preview_document_uses_the_reviewed_snapshot_until_reopened() {
        let workspace = tempfile::tempdir().unwrap();
        let document = workspace.path().join("tree.html");
        std::fs::write(&document, b"<h1>Reviewed document</h1>").unwrap();
        let preview = Preview::open(workspace.path().to_owned(), &document, workspace.path()).unwrap();
        let request = || Request::get(format!("{SCHEME}://{}{}", preview.authority, preview.url.path()))
            .body(Vec::new()).unwrap();
        std::fs::write(&document, b"<h1>Changed document</h1>").unwrap();
        assert_eq!(preview.response(request()).body().as_ref(), b"<h1>Reviewed document</h1>");
        let reopened = preview.reopen(workspace.path()).unwrap();
        let request = Request::get(format!("{SCHEME}://{}{}", reopened.authority, reopened.url.path()))
            .body(Vec::new()).unwrap();
        assert_eq!(reopened.response(request).body().as_ref(), b"<h1>Changed document</h1>");
        assert!(reopened.script(&Url::parse("https://cdn.jsdelivr.net/three.js").unwrap()).is_none());
    }
}

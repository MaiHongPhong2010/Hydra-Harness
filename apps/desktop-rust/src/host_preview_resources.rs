//! Check declared HTML resources against the same file and URL rules as Desktop Preview.

use html5ever::{
    tendril::StrTendril,
    tokenizer::{
        states::RawKind, BufferQueue, StartTag, TagToken, Token, TokenSink, TokenSinkResult,
        Tokenizer,
    },
};
use hydra_desktop_rust::{files::WorkspaceFiles, preview_assets as assets};
use reqwest::Url;
use std::{
    cell::{Cell, RefCell},
    collections::BTreeSet,
    io,
    path::{Path, PathBuf},
};
use tokio::sync::watch;

#[derive(Debug)]
pub(crate) struct Document {
    pub path: PathBuf,
    pub key: String,
    pub scripts: BTreeSet<String>,
}

pub(super) fn check(
    workspace: &WorkspaceFiles,
    path: &Path,
    cancel: &watch::Receiver<bool>,
) -> io::Result<Document> {
    let invalid = |reason: &str| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("Hydra Preview cannot display {}. {reason}", path.display()),
        )
    };
    if !path.strip_prefix(&workspace.root).is_ok_and(|relative| {
        relative
            .iter()
            .all(|part| part.to_str().is_some_and(assets::valid_segment))
    }) {
        return Err(invalid("Use a visible path inside the workspace."));
    }
    let file = workspace
        .snapshot(path, assets::MAX_BYTES)
        .map_err(|_| invalid("Use a readable HTML file up to 32 MiB."))?
        .ok_or_else(|| invalid("The HTML file is missing."))?;
    let html = std::str::from_utf8(&file.bytes).map_err(|_| invalid("Save the HTML as UTF-8."))?;
    if html.trim_start_matches('\u{feff}').trim().is_empty() {
        return Err(invalid("The HTML is empty."));
    }
    let sink = Resources {
        workspace,
        directory: path.parent().expect("confined HTML path"),
        base: Url::parse("https://hydra-file.invalid/").unwrap(),
        templates: Cell::new(0),
        scripts: RefCell::default(),
        error: RefCell::new(None),
    };
    let tokenizer = Tokenizer::new(sink, Default::default());
    let input = BufferQueue::default();
    let mut rest = html;
    while !rest.is_empty() {
        if *cancel.borrow() {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "Tool call canceled",
            ));
        }
        let (chunk, tail) = rest.split_at(rest.floor_char_boundary(64 * 1024));
        input.push_back(StrTendril::from_slice(chunk));
        let _ = tokenizer.feed(&input);
        if tokenizer.sink.error.borrow().is_some() {
            break;
        }
        rest = tail;
    }
    tokenizer.end();
    match tokenizer.sink.error.into_inner() {
        Some(reason) => Err(invalid(&reason)),
        None => Ok(Document {
            path: path.to_owned(),
            key: assets::document_key(path, &file.bytes),
            scripts: tokenizer.sink.scripts.into_inner(),
        }),
    }
}

struct Resources<'a> {
    workspace: &'a WorkspaceFiles,
    directory: &'a Path,
    base: Url,
    templates: Cell<usize>,
    scripts: RefCell<BTreeSet<String>>,
    error: RefCell<Option<String>>,
}

impl Resources<'_> {
    fn available(&self, kind: &str, value: &str) -> bool {
        let Ok(url) = self.base.join(value.trim()) else {
            return false;
        };
        if kind == "script" && assets::script_candidate(&url) {
            let mut scripts = self.scripts.borrow_mut();
            if scripts.len() >= assets::MAX_SCRIPTS && !scripts.contains(url.as_str()) {
                return false;
            }
            scripts.insert(url.to_string());
            return true;
        }
        if kind == "image" && matches!(url.scheme(), "data" | "blob") {
            return true;
        }
        if url.origin() != self.base.origin()
            || Url::parse(value.trim()).is_ok()
            || value.trim_start().starts_with("//")
        {
            return false;
        }
        let Some(relative) = assets::relative_path(url.path()) else {
            return false;
        };
        let Some(mime) = assets::content_type(&relative) else {
            return false;
        };
        mime.starts_with(match kind {
            "script" => "text/javascript",
            "stylesheet" => "text/css",
            _ => "image/",
        }) && self
            .workspace
            .stat_confined(&self.directory.join(relative))
            .is_ok_and(|meta| meta.bytes > 0 && meta.bytes <= assets::MAX_BYTES as u64)
    }
}

impl TokenSink for Resources<'_> {
    type Handle = ();
    fn process_token(&self, token: Token, line: u64) -> TokenSinkResult<()> {
        use TokenSinkResult::{Continue, RawData};
        let TagToken(tag) = token else {
            return Continue;
        };
        let name = tag.name.as_ref();
        if name == "template" {
            let depth = self.templates.get();
            self.templates.set(if tag.kind == StartTag {
                depth + 1
            } else {
                depth.saturating_sub(1)
            });
            return Continue;
        }
        if tag.kind != StartTag {
            return Continue;
        }
        let attr = |key: &str| {
            tag.attrs
                .iter()
                .find(|attr| &*attr.name.local == key)
                .map(|attr| attr.value.as_ref())
        };
        let resource = match name {
            "script"
                if !attr("type").is_some_and(|t| {
                    matches!(
                        t.trim(),
                        "application/json" | "application/ld+json" | "text/plain"
                    )
                }) =>
            {
                attr("src").map(|src| ("script", src))
            }
            "link"
                if attr("rel").is_some_and(|rel| {
                    rel.split_ascii_whitespace()
                        .any(|word| word.eq_ignore_ascii_case("stylesheet"))
                }) =>
            {
                attr("href").map(|src| ("stylesheet", src))
            }
            "img" => attr("src").map(|src| ("image", src)),
            _ => None,
        };
        if let Some((kind, src)) = resource {
            if self.templates.get() == 0
                && self.error.borrow().is_none()
                && !self.available(kind, src)
            {
                self.error.replace(Some(format!(
                    "Blocked or missing {kind} on line {line}. Check local paths and use only trusted dependencies. Remote scripts need a direct public HTTPS URL without credentials, query or fragment and a scriptReviews inspection.")));
            }
        }
        match name {
            "script" => RawData(RawKind::ScriptData),
            "style" | "xmp" | "iframe" | "noembed" | "noframes" | "noscript" => {
                RawData(RawKind::Rawtext)
            }
            "textarea" | "title" => RawData(RawKind::Rcdata),
            "plaintext" => TokenSinkResult::Plaintext,
            _ => Continue,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_checks_active_resources_and_keeps_url_secrets_out_of_errors() {
        let root = tempfile::tempdir().unwrap();
        let workspace = WorkspaceFiles::open(root.path().to_owned()).unwrap();
        let file = root.path().join("demo.HTML");
        let cancel = watch::channel(false).1;
        let validate = |html: &str| {
            std::fs::write(&file, html).unwrap();
            check(&workspace, &file, &cancel)
        };
        std::fs::write(root.path().join("three lib.js"), "const THREE = {};").unwrap();
        for page in [
            "<SCRIPT SRC=https://cdn.jsdelivr.net/npm/three@0.160.0/build/three.min.js></SCRIPT>",
            "<script src='./three%20lib.js?v=2'></script>",
            "<!-- <script src='/missing.js'> --><a href='https://example.org'>Visit</a>",
            "<template><img src='missing.jpg'></template><img src='data:image/png;base64,AAAA'>",
            "<textarea><script src=x></textarea><script>const x = '<img src=bad>';</script>",
        ] {
            validate(page).unwrap();
        }
        for page in [
            "<ScRiPt SRC = 'https://cdn.jsdelivr.net.evil.invalid/bad.js?secret=PRIVATE'></script>",
            "<script src='https:&#47;&#47;127.0.0.1/x.js'></script>",
            "<script src='three lib.js%2fsecret'></script>",
            "<script src='../absent.js'></script>",
            "<script src='file:///C:/file.js'></script>",
            "<link rel='StyleSheet' href='https://cdn.jsdelivr.net/file.css'>",
            "<img src='missing.svg'>",
            " ",
        ] {
            let message = validate(page).unwrap_err().to_string();
            assert!(message.contains("Preview") && !message.contains("PRIVATE"));
        }
    }
}

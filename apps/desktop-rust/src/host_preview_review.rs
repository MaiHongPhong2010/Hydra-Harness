//! One pending inspection per session driver. Only explicit Agent decisions publish bytes.
use super::{resources::Document, Config};
use hydra_desktop_rust::{
    files::WorkspaceFiles,
    preview_assets::{self as assets, ReviewedScripts},
};
use reqwest::Url;
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::Path,
    sync::Mutex,
    time::{Duration, Instant},
};
use tokio::sync::watch;

#[derive(Deserialize, PartialEq, Eq, Copy, Clone)]
#[serde(rename_all = "lowercase")]
enum Action {
    Inspect,
    Allow,
    Deny,
    Uncertain,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Decision {
    url: String,
    decision: Action,
    sha256: Option<String>,
    reason: Option<String>,
}

pub(crate) struct Inspection {
    step: u64,
    key: String,
    scripts: BTreeMap<String, Vec<u8>>,
}

pub(crate) enum Plan {
    Inspect(Vec<Url>),
    Allow(BTreeMap<String, String>),
    Refuse,
}

fn error(message: &str) -> io::Error {
    io::Error::other(format!("Hydra Preview: {message}"))
}

pub(super) fn plan(
    html: &[Document],
    reviews: Vec<Decision>,
    config: Config,
) -> io::Result<Option<Plan>> {
    if reviews.is_empty() {
        return if html.iter().any(|doc| !doc.scripts.is_empty()) {
            Err(error("External scripts require Agent review. Use scriptReviews with decision inspect for every script URL on one page before delivery."))
        } else {
            Ok(None)
        };
    }
    let [doc] = html else {
        return Err(error("Use scriptReviews with exactly one HTML document."));
    };
    if reviews.len() > config.max_preview_scripts {
        return Err(error("Too many scripts for one review."));
    }
    if reviews
        .iter()
        .any(|r| matches!(r.decision, Action::Deny | Action::Uncertain))
    {
        return Ok(Some(Plan::Refuse));
    }
    let action = reviews[0].decision;
    let mut keys = BTreeSet::new();
    let mut urls = Vec::new();
    let mut approvals = BTreeMap::new();
    for review in reviews {
        let url=Url::parse(&review.url).ok().filter(assets::script_candidate)
            .ok_or_else(||error("Review requires direct public HTTPS script URLs without credentials, query or fragment."))?;
        if !keys.insert(url.to_string()) || action != review.decision {
            return Err(error(
                "Inspect all distinct script URLs together before deciding in a later step.",
            ));
        }
        if action == Action::Allow {
            let hash = review
                .sha256
                .filter(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
                .ok_or_else(|| error("Each approval needs its inspected sha256."))?;
            if review
                .reason
                .is_none_or(|r| r.trim().is_empty() || r.len() > super::MAX_DESCRIPTION_BYTES)
            {
                return Err(error(
                    "Explain the source, version, purpose and risks of each approved script.",
                ));
            }
            approvals.insert(url.to_string(), hash.to_ascii_lowercase());
        }
        urls.push(url);
    }
    if !doc.scripts.is_subset(&keys) {
        return Err(error(
            "Include every declared external script in scriptReviews.",
        ));
    }
    Ok(Some(if action == Action::Inspect {
        Plan::Inspect(urls)
    } else {
        Plan::Allow(approvals)
    }))
}

impl Inspection {
    fn approve(
        self,
        doc: &Document,
        step: u64,
        approvals: BTreeMap<String, String>,
    ) -> io::Result<BTreeMap<String, Vec<u8>>> {
        if self.key != doc.key
            || self.step >= step
            || self.scripts.len() != approvals.len()
            || !self
                .scripts
                .iter()
                .all(|(url, bytes)| approvals.get(url) == Some(&assets::digest(bytes)))
        {
            return Err(error("The page, step or script hashes do not match this inspection. Inspect the complete set again."));
        }
        Ok(self.scripts)
    }
}

impl Plan {
    pub fn inspecting(&self) -> bool {
        matches!(self, Self::Inspect(_))
    }
    pub fn refusing(&self) -> bool {
        matches!(self, Self::Refuse)
    }

    pub async fn apply(
        self,
        doc: &Document,
        profile: &Path,
        config: Config,
        pending: &Mutex<Option<Inspection>>,
        step: u64,
        cancel: &watch::Receiver<bool>,
    ) -> io::Result<Option<Value>> {
        let previous = pending.lock().unwrap().take();
        if *cancel.borrow() {
            return Err(io::ErrorKind::Interrupted.into());
        }
        let scripts = match self {
            Self::Inspect(urls) => {
                drop(previous);
                let mut scripts = BTreeMap::new();
                let mut evidence = Vec::new();
                let mut remaining = assets::MAX_BYTES;
                let start = Instant::now();
                let timeout = Duration::from_millis(config.preview_timeout_ms);
                for (index, url) in urls.into_iter().enumerate() {
                    let budget = timeout.saturating_sub(start.elapsed());
                    let (bytes, mut facts) = super::super::web::inspect_preview_script(
                        &url,
                        remaining.min(config.max_preview_script_bytes),
                        budget,
                        cancel,
                    )
                    .await
                    .map_err(|err| {
                        error(&format!("Script {} inspection failed. {err}", index + 1))
                    })?;
                    remaining -= bytes.len();
                    facts["index"] = json!(index + 1);
                    facts["sha256"] = json!(assets::digest(&bytes));
                    evidence.push(facts);
                    scripts.insert(url.to_string(), bytes);
                }
                if *cancel.borrow() {
                    return Err(io::ErrorKind::Interrupted.into());
                }
                *pending.lock().unwrap() = Some(Inspection {
                    step,
                    key: doc.key.clone(),
                    scripts,
                });
                return Ok(Some(json!({"presented":false,"scripts":evidence,
                    "next":"Hydra Preview downloaded scripts without execution in request order. Assess each publisher, version, integrity, purpose and risk. Counts cannot prove safety. In a later step use scriptReviews with allow, sha256 and reason for every justified script. Use deny or uncertain otherwise."})));
            }
            Self::Allow(approvals) => previous
                .ok_or_else(|| error("Inspect scripts in this turn before approving them."))?
                .approve(doc, step, approvals)?,
            Self::Refuse => BTreeMap::new(),
        };
        let (path, key, profile, stop) = (
            doc.path.clone(),
            doc.key.clone(),
            profile.to_owned(),
            cancel.clone(),
        );
        tokio::task::spawn_blocking(move || {
            let root = path
                .parent()
                .ok_or_else(|| error("Missing HTML parent directory."))?;
            let current =
                WorkspaceFiles::open(root.to_owned())?.snapshot(&path, assets::MAX_BYTES)?;
            if !current.is_some_and(|file| assets::document_key(&path, &file.bytes) == key) {
                return Err(error("The document changed. Review the current file."));
            }
            if *stop.borrow() {
                return Err(io::ErrorKind::Interrupted.into());
            }
            ReviewedScripts::save(&profile, &path, key, scripts)
        })
        .await
        .map_err(io::Error::other)??;
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const URL: &str = "https://cdn.jsdelivr.net/lib.js";
    fn doc() -> Document {
        Document {
            key: "one".into(),
            path: "file.html".into(),
            scripts: BTreeSet::from([URL.to_owned()]),
        }
    }
    #[test]
    fn preview_requires_complete_review_and_explicit_justification() {
        let validate = |v: Value| {
            plan(
                &[doc()],
                serde_json::from_value(v).unwrap(),
                Config::parse(&Config::defaults()).unwrap(),
            )
        };
        let hash = assets::digest(b"test");
        for invalid in [
            json!([]),
            json!([{"url":"https://localhost/script.js","decision":"inspect"}]),
            json!([{"url":"https://different.org/lib.js","decision":"inspect"}]),
            json!([{"url":URL,"decision":"allow","sha256":hash}]),
            json!([{"url":URL,"decision":"allow","reason":"source"}]),
            json!([{"url":URL,"decision":"inspect"},{"url":URL,"decision":"inspect"}]),
        ] {
            assert!(validate(invalid).is_err());
        }
        for action in ["deny", "uncertain"] {
            assert!(validate(json!([{"url":URL,"decision":action}]))
                .unwrap()
                .unwrap()
                .refusing());
        }
        assert!(validate(json!([{"url":URL,"decision":"inspect"}]))
            .unwrap()
            .unwrap()
            .inspecting());
        assert!(matches!(
            validate(json!([{"url":URL,"decision":"allow","reason":"source","sha256":hash}])),
            Ok(Some(Plan::Allow(_)))
        ));
    }
    #[test]
    fn preview_requires_an_earlier_step_and_identical_page_urls_and_bytes() {
        let pending = || Inspection {
            key: "one".into(),
            step: 7,
            scripts: BTreeMap::from([(URL.into(), b"test".to_vec())]),
        };
        let approvals = || BTreeMap::from([(URL.into(), assets::digest(b"test"))]);
        assert!(pending().approve(&doc(), 8, approvals()).is_ok());
        assert!(pending().approve(&doc(), 7, approvals()).is_err());
        assert!(pending()
            .approve(
                &Document {
                    key: "two".into(),
                    ..doc()
                },
                8,
                approvals()
            )
            .is_err());
        assert!(pending()
            .approve(
                &doc(),
                8,
                BTreeMap::from([(URL.into(), assets::digest(b"other"))])
            )
            .is_err());
        assert!(pending()
            .approve(
                &doc(),
                8,
                BTreeMap::from([(
                    "https://different.org/lib.js".into(),
                    assets::digest(b"test")
                )])
            )
            .is_err());
    }
}

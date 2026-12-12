//! Per-conversation CEF visits and transfer receipts committed outside Chromium's profile.

use hydra_desktop_rust::files::WorkspaceFiles;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::Mutex,
};

const MAX_BYTES: usize = 4 * 1024 * 1024;
const MAX_VISITS: usize = 1_000;
const MAX_DOWNLOADS: usize = 500;

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Records {
    version: u8,
    history: Vec<Value>,
    downloads: Vec<Value>,
}

struct State {
    records: Records,
    version: Option<String>,
    visits: BTreeMap<u64, (String, String)>,
    active: BTreeMap<u64, String>,
    receipts: Vec<(u64, Value)>,
}

/// One serialized owner for the session's durable ledger and current worker receipts.
pub(crate) struct Ledger {
    files: WorkspaceFiles,
    path: PathBuf,
    downloads: PathBuf,
    state: Mutex<State>,
}

fn timestamp() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

fn url(value: &Value) -> Option<reqwest::Url> {
    let value = value.as_str().filter(|s| s.len() <= 2_048)?;
    let mut result = reqwest::Url::parse(value).ok()?;
    if !matches!(result.scheme(), "http" | "https")
        || !result.username().is_empty()
        || result.password().is_some()
    {
        return None;
    }
    result.set_fragment(None);
    Some(result)
}

fn validate(records: &Records) -> Result<(), String> {
    if records.version != 1
        || records.history.len() > MAX_VISITS
        || records.downloads.len() > MAX_DOWNLOADS
    {
        return Err("Unsupported CEF history ledger".into());
    }
    for entry in &records.history {
        if url(&entry["url"]).is_none()
            || entry["id"]
                .as_str()
                .is_none_or(|s| uuid::Uuid::parse_str(s).is_err())
            || entry["title"]
                .as_str()
                .is_none_or(|s| s.chars().count() > 512)
            || entry["visitedAt"]
                .as_str()
                .is_none_or(|s| chrono::DateTime::parse_from_rfc3339(s).is_err())
        {
            return Err("Invalid CEF history entry".into());
        }
    }
    for entry in &records.downloads {
        if entry["id"]
            .as_str()
            .is_none_or(|s| uuid::Uuid::parse_str(s).is_err())
            || entry["filename"]
                .as_str()
                .is_none_or(|s| s.is_empty() || s.chars().count() > 512)
            || entry["url"].as_str().is_none_or(|s| s.len() > 2_048)
            || entry["path"]
                .as_str()
                .is_none_or(|s| s.len() > 32_767 || s.contains('\0'))
            || !matches!(
                entry["state"].as_str(),
                Some("progressing" | "completed" | "interrupted" | "cancelled")
            )
            || entry["startedAt"]
                .as_str()
                .is_none_or(|s| chrono::DateTime::parse_from_rfc3339(s).is_err())
            || entry.get("endedAt").is_some_and(|v| {
                v.as_str()
                    .is_none_or(|s| chrono::DateTime::parse_from_rfc3339(s).is_err())
            })
        {
            return Err("Invalid CEF download entry".into());
        }
    }
    Ok(())
}

fn storage(parent: &Path) -> Result<WorkspaceFiles, String> {
    let mut missing: Vec<PathBuf> = Vec::new();
    for ancestor in parent.ancestors() {
        match WorkspaceFiles::open(ancestor.to_owned()) {
            Ok(files) => {
                for path in missing.iter().rev() {
                    files
                        .open_private_directory(path, true)
                        .map_err(|e| e.to_string())?;
                }
                return WorkspaceFiles::open(parent.to_owned()).map_err(|e| e.to_string());
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                missing.push(ancestor.to_owned())
            }
            Err(error) => return Err(error.to_string()),
        }
    }
    Err("The CEF history parent cannot be opened".into())
}

impl Ledger {
    /// The profile leaf is the session's SHA-256 directory and need not exist yet.
    pub fn open(profile: &Path) -> Result<Self, String> {
        let leaf = profile
            .file_name()
            .and_then(|s| s.to_str())
            .filter(|s| s.len() == 64 && s.bytes().all(|c| c.is_ascii_hexdigit()))
            .ok_or("Invalid CEF session profile")?;
        let parent = profile
            .parent()
            .filter(|p| p.is_absolute())
            .ok_or("Expected an absolute CEF profile")?;
        let files = storage(parent)?;
        let path = parent.join(format!("{leaf}.ledger.json"));
        let saved = files
            .snapshot(&path, MAX_BYTES)
            .map_err(|e| e.to_string())?;
        let records = match &saved {
            Some(saved) => {
                serde_json::from_slice::<Records>(&saved.bytes).map_err(|e| e.to_string())?
            }
            None => Records {
                version: 1,
                ..Default::default()
            },
        };
        validate(&records)?;
        let ledger = Self {
            files,
            path,
            downloads: profile.join("downloads"),
            state: Mutex::new(State {
                records,
                version: saved.map(|s| s.version),
                visits: BTreeMap::new(),
                active: BTreeMap::new(),
                receipts: Vec::new(),
            }),
        };
        ledger.interrupt()?;
        Ok(ledger)
    }

    fn commit(&self, state: &mut State, records: Records) -> Result<(), String> {
        validate(&records)?;
        let bytes = serde_json::to_vec(&records).map_err(|e| e.to_string())?;
        if bytes.len() > MAX_BYTES {
            return Err("CEF history ledger exceeds its size limit".into());
        }
        self.files
            .restore(&self.path, state.version.as_deref(), Some(&bytes))
            .map_err(|e| e.to_string())?;
        let saved = self
            .files
            .snapshot(&self.path, MAX_BYTES)
            .map_err(|e| e.to_string())?
            .ok_or("CEF ledger disappeared after writing")?;
        if saved.bytes != bytes {
            return Err("CEF history ledger changed during writing".into());
        }
        state.version = Some(saved.version);
        state.records = records;
        Ok(())
    }

    /// Consume worker events in order, off the Desktop UI thread.
    pub fn event(&self, frame: &Value) -> Result<(), String> {
        let event = frame["event"].as_str().unwrap_or_default();
        if !matches!(
            event,
            "hydra-desktop:cef-history-visit"
                | "hydra-desktop:cef-history-title"
                | "hydra-desktop:cef-download"
        ) {
            return Ok(());
        }
        let value = &frame["value"];
        let mut state = self.state.lock().unwrap();
        if event == "hydra-desktop:cef-download" {
            return self.download(&mut state, value);
        }
        let Some(url) = url(&value["url"]) else {
            return Ok(());
        };
        let Some(tab) = value["tabId"].as_u64().filter(|n| *n > 0) else {
            return Ok(());
        };
        let address = url.to_string();
        let title = value["title"]
            .as_str()
            .filter(|s| !s.is_empty())
            .unwrap_or(&address)
            .chars()
            .take(512)
            .collect::<String>();
        let mut records = state.records.clone();
        if event == "hydra-desktop:cef-history-title" {
            let Some((_, id)) = state
                .visits
                .get(&tab)
                .filter(|(known, _)| known == &address)
            else {
                return Ok(());
            };
            let Some(entry) = records.history.iter_mut().find(|entry| entry["id"] == *id) else {
                return Ok(());
            };
            if entry["title"] == title {
                return Ok(());
            }
            entry["title"] = title.into();
            return self.commit(&mut state, records);
        }
        let repeated = records
            .history
            .first()
            .is_some_and(|entry| entry["url"] == address);
        let id = if repeated {
            records.history.remove(0)["id"].as_str().unwrap().to_owned()
        } else {
            uuid::Uuid::new_v4().to_string()
        };
        records.history.insert(
            0,
            json!({"id":id,"url":address,"title":title,"visitedAt":timestamp()}),
        );
        records.history.truncate(MAX_VISITS);
        self.commit(&mut state, records)?;
        state.visits.retain(|_, (_, previous)| previous != &id);
        state.visits.insert(tab, (address, id));
        Ok(())
    }

    fn download(&self, state: &mut State, value: &Value) -> Result<(), String> {
        let (Some(id), Some(address), Some(filename), Some(status), Some(path)) = (
            value["id"].as_u64(),
            value["url"].as_str(),
            value["filename"].as_str(),
            value["state"].as_str(),
            value["path"].as_str(),
        ) else {
            return Err("Invalid CEF download event".into());
        };
        let tab = value["agentTabId"].as_u64().filter(|n| *n > 0);
        if !value["agentTabId"].is_null() && tab.is_none() {
            return Err("Invalid CEF download tab".into());
        }
        if address.len() > 2_048
            || filename.is_empty()
            || filename.chars().count() > 512
            || path.len() > 32_767
            || path.contains('\0')
            || !matches!(
                status,
                "progressing" | "completed" | "interrupted" | "cancelled"
            )
        {
            return Err("Invalid CEF download event".into());
        }
        let origin = reqwest::Url::parse(address)
            .map_err(|_| "Invalid CEF download URL")?
            .origin()
            .ascii_serialization();
        let mut records = state.records.clone();
        let entry_id = state
            .active
            .get(&id)
            .cloned()
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        let previous = records
            .downloads
            .iter()
            .position(|entry| entry["id"] == entry_id);
        let time = timestamp();
        let start = previous
            .map(|i| records.downloads[i]["startedAt"].clone())
            .unwrap_or_else(|| time.clone().into());
        let mut entry = json!({"id":entry_id,"url":address,"filename":filename,"path":path,"state":status,"startedAt":start});
        if status != "progressing" {
            entry["endedAt"] = time.into();
        }
        if let Some(index) = previous {
            records.downloads[index] = entry;
        } else {
            records.downloads.insert(0, entry);
            records.downloads.truncate(MAX_DOWNLOADS);
        }
        self.commit(state, records)?;
        if status == "progressing" {
            state.active.insert(id, entry_id);
        } else {
            state.active.remove(&id);
        }
        let Some(tab) = tab else {
            return Ok(());
        };
        let previous = state
            .receipts
            .iter()
            .position(|(owner, item)| *owner == tab && item["id"] == id);
        if status == "progressing" || previous.is_some() {
            let mut receipt = json!({"id":id,"filename":filename,"origin":origin,"state":status});
            if status == "completed" && self.completed_path(path) {
                receipt["path"] = path.into();
            }
            if let Some(index) = previous {
                state.receipts.remove(index);
            }
            state.receipts.push((tab, receipt));
            if state.receipts.len() > 8 {
                state.receipts.remove(0);
            }
        }
        Ok(())
    }

    fn completed_path(&self, path: &str) -> bool {
        if path.len() > 4_096 || !Path::new(path).is_absolute() {
            return false;
        }
        WorkspaceFiles::open(self.downloads.clone())
            .and_then(|files| files.open_confined(Path::new(path)))
            .is_ok()
    }

    /// Search requires a fresh Host history decision for this invocation.
    pub fn search(&self, args: &Value) -> Result<Value, String> {
        if args["hostHistoryApproved"] != true {
            return Err("Browser history access requires Host approval".into());
        }
        let query = args["query"]
            .as_str()
            .map(str::trim)
            .filter(|q| !q.is_empty() && q.chars().count() <= 256)
            .ok_or("History query must contain 1 to 256 characters")?
            .to_lowercase();
        let limit = args["limit"]
            .as_u64()
            .filter(|n| (1..=20).contains(n))
            .ok_or("History search limit must be from 1 to 20")?;
        let state = self.state.lock().unwrap();
        Ok(Value::Array(state.records.history.iter().filter(|entry| format!("{}\n{}",entry["title"].as_str().unwrap_or_default(),entry["url"].as_str().unwrap_or_default()).to_lowercase().contains(&query)).take(limit as usize).map(|entry| json!({"url":entry["url"],"title":entry["title"],"visitedAt":entry["visitedAt"]})).collect()))
    }

    pub fn downloads(&self, tab_id: u64) -> Result<Value, String> {
        if tab_id == 0 {
            return Err("Expected an assigned Browser tab".into());
        }
        let state = self.state.lock().unwrap();
        let receipts = state
            .receipts
            .iter()
            .rev()
            .filter(|(tab, _)| *tab == tab_id)
            .map(|(_, receipt)| {
                let mut receipt = receipt.clone();
                if receipt["path"]
                    .as_str()
                    .is_some_and(|path| !self.completed_path(path))
                {
                    receipt.as_object_mut().unwrap().remove("path");
                }
                receipt
            })
            .collect::<Vec<_>>();
        Ok(json!({"tabId":tab_id,"downloads":receipts}))
    }

    /// Mark unfinished transfers when the owning worker exits or its process is reopened.
    pub fn interrupt(&self) -> Result<(), String> {
        let mut state = self.state.lock().unwrap();
        let mut records = state.records.clone();
        let mut changed = false;
        for entry in &mut records.downloads {
            if entry["state"] == "progressing" {
                entry["state"] = "interrupted".into();
                entry["endedAt"] = timestamp().into();
                changed = true;
            }
        }
        if changed {
            self.commit(&mut state, records)?;
        }
        state.active.clear();
        for (_, receipt) in &mut state.receipts {
            if receipt["state"] == "progressing" {
                receipt["state"] = "interrupted".into();
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn profile(root: &Path, letter: &str) -> PathBuf {
        root.join(letter.repeat(64))
    }
    fn visit(url: &str, title: &str) -> Value {
        json!({"event":"hydra-desktop:cef-history-visit","value":{"tabId":1,"url":url,"title":title}})
    }
    fn transfer(status: &str, path: &str) -> Value {
        json!({"event":"hydra-desktop:cef-download","value":{"agentTabId":1,"id":4,"url":"https://example.test/report.pdf","filename":"report.pdf","state":status,"path":path}})
    }

    #[test]
    fn history_requires_per_call_approval_and_isolated_session_storage() {
        let root = tempfile::tempdir().unwrap();
        let first = Ledger::open(&profile(root.path(), "a")).unwrap();
        first
            .event(&visit("https://example.test/page#secret", "Title"))
            .unwrap();
        assert!(first.search(&json!({"query":"title","limit":10})).is_err());
        let result = first
            .search(&json!({"hostHistoryApproved":true,"query":"TITLE","limit":20}))
            .unwrap();
        assert_eq!(result.as_array().unwrap().len(), 1);
        assert_eq!(result[0]["url"], "https://example.test/page");
        assert_eq!(
            Ledger::open(&profile(root.path(), "b"))
                .unwrap()
                .search(&json!({"hostHistoryApproved":true,"query":"title","limit":1}))
                .unwrap(),
            json!([])
        );
        drop(first);
        assert_eq!(
            Ledger::open(&profile(root.path(), "a"))
                .unwrap()
                .search(&json!({"hostHistoryApproved":true,"query":"title","limit":1}))
                .unwrap(),
            result
        );
    }

    #[test]
    fn transfer_receipts_confine_completed_paths_and_interrupt_on_restart() {
        let root = tempfile::tempdir().unwrap();
        let path = profile(root.path(), "a");
        let ledger = Ledger::open(&path).unwrap();
        let downloads = path.join("downloads");
        std::fs::create_dir_all(&downloads).unwrap();
        let completed = downloads.join("report.pdf");
        std::fs::write(&completed, b"fixture").unwrap();
        ledger.event(&transfer("progressing", "")).unwrap();
        ledger
            .event(&transfer("completed", completed.to_str().unwrap()))
            .unwrap();
        assert_eq!(
            ledger.downloads(1).unwrap()["downloads"][0]["path"],
            completed.to_str().unwrap()
        );
        assert_eq!(ledger.downloads(2).unwrap()["downloads"], json!([]));
        ledger.event(&transfer("progressing", "")).unwrap();
        ledger
            .event(&transfer(
                "completed",
                root.path().join("outside.pdf").to_str().unwrap(),
            ))
            .unwrap();
        assert!(ledger.downloads(1).unwrap()["downloads"][0]
            .get("path")
            .is_none());
        ledger.event(&transfer("progressing", "")).unwrap();
        drop(ledger);
        let reopened = Ledger::open(&path).unwrap();
        assert_eq!(reopened.downloads(1).unwrap()["downloads"], json!([]));
        let raw: Value = serde_json::from_slice(
            &std::fs::read(root.path().join(format!("{}.ledger.json", "a".repeat(64)))).unwrap(),
        )
        .unwrap();
        assert!(raw["downloads"]
            .as_array()
            .unwrap()
            .iter()
            .all(|entry| entry["state"] != "progressing"));
    }

    #[test]
    fn a_title_from_an_older_tab_cannot_replace_the_latest_visit() {
        let root = tempfile::tempdir().unwrap();
        let ledger = Ledger::open(&profile(root.path(), "a")).unwrap();
        ledger
            .event(&visit("https://example.test", "First"))
            .unwrap();
        let mut next = visit("https://example.test", "Second");
        next["value"]["tabId"] = 2.into();
        ledger.event(&next).unwrap();
        let mut title = visit("https://example.test", "Stale");
        title["event"] = "hydra-desktop:cef-history-title".into();
        ledger.event(&title).unwrap();
        assert_eq!(
            ledger
                .search(&json!({"hostHistoryApproved":true,"query":"Stale","limit":20}))
                .unwrap(),
            json!([])
        );
        title["value"]["tabId"] = 2.into();
        title["value"]["title"] = "Fresh".into();
        ledger.event(&title).unwrap();
        assert_eq!(
            ledger
                .search(&json!({"hostHistoryApproved":true,"query":"Fresh","limit":20}))
                .unwrap()
                .as_array()
                .unwrap()
                .len(),
            1
        );
    }

    #[test]
    fn malformed_or_concurrently_replaced_ledgers_fail_without_overwriting() {
        let root = tempfile::tempdir().unwrap();
        let path = profile(root.path(), "a");
        let ledger = Ledger::open(&path).unwrap();
        ledger
            .event(&visit("https://example.test", "First"))
            .unwrap();
        let saved = root.path().join(format!("{}.ledger.json", "a".repeat(64)));
        std::fs::write(&saved, b"invalid").unwrap();
        assert!(ledger
            .event(&visit("https://example.test/other", "Next"))
            .is_err());
        assert_eq!(std::fs::read(&saved).unwrap(), b"invalid");
        assert!(Ledger::open(&path).is_err());
        for args in [
            json!({"hostHistoryApproved":true,"query":" ","limit":1}),
            json!({"hostHistoryApproved":true,"query":"first","limit":21}),
        ] {
            assert!(ledger.search(&args).is_err());
        }
    }
}

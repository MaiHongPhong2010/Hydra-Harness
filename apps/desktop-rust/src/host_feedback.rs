//! Session feedback and revisioned judgments recorded in the local Session log.

use super::*;
use hydra_desktop_rust::files::WorkspaceFiles;
use serde::Serialize;

pub(crate) const NAMESPACE: &str = "message-feedback";
const CATEGORIES: [&str; 7] = [
    "task-result",
    "instruction-following",
    "product-interaction",
    "service-stability",
    "resource-cost",
    "security-privacy-permission",
    "other",
];

#[derive(Clone, Copy)]
pub(crate) struct Config {
    pub max_note_bytes: usize,
}

impl Config {
    pub fn defaults() -> Value {
        json!({"maxNoteBytes":8192})
    }

    pub fn schema() -> Value {
        json!({"maxNoteBytes":{"type":"number","min":1,"max":super::super::session_log::MAX_SAFE_INTEGER,"step":1}})
    }

    pub fn parse(value: &Value) -> io::Result<Self> {
        let object = value
            .as_object()
            .ok_or_else(|| invalid("invalid message feedback settings"))?;
        if object.keys().any(|key| key != "maxNoteBytes") {
            return Err(invalid("unknown message feedback setting"));
        }
        let max_note_bytes = match object.get("maxNoteBytes") {
            None => 8192,
            Some(value) => value
                .as_u64()
                .filter(|value| *value > 0 && *value <= super::super::session_log::MAX_SAFE_INTEGER)
                .and_then(|value| usize::try_from(value).ok())
                .ok_or_else(|| invalid("maxNoteBytes must be a positive safe integer"))?,
        };
        Ok(Self { max_note_bytes })
    }
}

#[derive(Clone, Copy)]
pub(crate) enum MessageOperation {
    List,
    Put,
    Delete,
}

#[derive(Clone, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
struct Item {
    message_id: String,
    rating: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    note: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    category: Option<String>,
    version: String,
    created_at: u64,
    updated_at: u64,
}

impl Item {
    fn parse(value: &Value) -> io::Result<Self> {
        let item: Self = serde_json::from_value(value.clone())?;
        if value.get("note").is_some_and(|value| !value.is_string())
            || value
                .get("category")
                .is_some_and(|value| !value.is_string())
            || !item.valid()
        {
            return Err(invalid("invalid persisted message feedback"));
        }
        Ok(item)
    }

    fn valid(&self) -> bool {
        !self.message_id.is_empty()
            && matches!(self.rating.as_str(), "positive" | "negative")
            && self
                .note
                .as_ref()
                .is_none_or(|note| !note.trim().is_empty())
            && self
                .category
                .as_deref()
                .is_none_or(|category| CATEGORIES.contains(&category))
            && Uuid::parse_str(&self.version).is_ok()
            && self.created_at <= self.updated_at
            && self.updated_at <= super::super::session_log::MAX_SAFE_INTEGER
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Request {
    session_id: String,
    message_id: Option<String>,
    rating: Option<String>,
    note: Option<String>,
    category: Option<String>,
    #[serde(default)]
    if_version: Value,
}

struct State {
    items: Vec<Item>,
    targets: HashSet<String>,
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

fn rejected(error: Value) -> Value {
    json!({"ok":false,"error":error})
}

fn conflict(current: Option<&Item>) -> Value {
    rejected(json!({"code":"version-conflict","current":current}))
}

fn feedback_row(kind: &'static str, data: Value) -> Row {
    (kind, data, json!({"ignorable":true}))
}

/// Validate persisted feedback records even when the caller only reopens history.
pub(crate) fn validate_event(event: &Value) -> io::Result<()> {
    let data = &event["data"];
    match event["type"].as_str() {
        Some("feedback/message-put") => {
            Item::parse(&data["item"])?;
            if !data["sessionId"].as_str().is_some_and(|id| !id.is_empty()) {
                return Err(invalid("invalid persisted message feedback"));
            }
        }
        Some("feedback/message-delete") => {
            if !data["sessionId"].as_str().is_some_and(|id| !id.is_empty())
                || !data["messageId"].as_str().is_some_and(|id| !id.is_empty())
            {
                return Err(invalid("invalid persisted feedback deletion"));
            }
        }
        Some("feedback/record") => {
            if !data.is_object()
                || data.get("text").is_some_and(|value| {
                    !value.as_str().is_some_and(|text| !text.trim().is_empty())
                })
                || data.get("category").is_some_and(|value| {
                    !value
                        .as_str()
                        .is_some_and(|category| CATEGORIES.contains(&category))
                })
            {
                return Err(invalid("invalid persisted session feedback"));
            }
        }
        _ => {}
    }
    Ok(())
}

fn state(header: &Header, events: &[Value], mut items: Vec<Item>) -> io::Result<State> {
    let mut targets = HashSet::new();
    for event in events {
        validate_event(event)?;
        if event["type"] == "assistant/message" && event["surfaceOp"] == "append" {
            let message = &event["data"]["message"];
            if message["role"] == "assistant"
                && message["content"]
                    .as_array()
                    .is_some_and(|parts| !parts.is_empty())
            {
                if let Some(id) = message["id"].as_str().filter(|id| !id.is_empty()) {
                    targets.insert(id.to_owned());
                }
            }
        }
        if event["data"]["sessionId"] != header.id {
            continue;
        }
        match event["type"].as_str() {
            Some("feedback/message-put") => {
                let item = Item::parse(&event["data"]["item"])?;
                match items
                    .iter()
                    .position(|current| current.message_id == item.message_id)
                {
                    Some(index) => items[index] = item,
                    None => items.push(item),
                }
            }
            Some("feedback/message-delete") => {
                items.retain(|item| event["data"]["messageId"] != item.message_id);
            }
            _ => {}
        }
    }
    Ok(State { items, targets })
}

fn legacy_items(profile: &Path, header: &Header) -> io::Result<Vec<Item>> {
    let files = WorkspaceFiles::open(profile.to_owned())?;
    let directory = files.root.join("storages");
    match files.open_private_directory(&directory, false) {
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    }
    let Some(file) = files.snapshot(&directory.join("message_feedback.json"), usize::MAX)? else {
        return Ok(Vec::new());
    };
    let value: Value = serde_json::from_slice(&file.bytes)?;
    if value["unit"]["name"] != "message_feedback" || value["unit"]["version"] != 0 {
        return Err(invalid("unsupported legacy feedback document"));
    }
    let sessions = value["tables"]["sessions"]
        .as_object()
        .ok_or_else(|| invalid("invalid legacy feedback table"))?;
    let Some(row) = sessions.get(&header.id) else {
        return Ok(Vec::new());
    };
    if row["session"]["createdAt"] != header.created_at
        || row["session"].get("cwd").and_then(Value::as_str) != header.cwd.as_deref()
    {
        return Ok(Vec::new());
    }
    let items = row["items"]
        .as_array()
        .ok_or_else(|| invalid("invalid legacy feedback items"))?
        .iter()
        .map(Item::parse)
        .collect::<io::Result<Vec<_>>>()?;
    let mut ids = HashSet::new();
    let mut versions = HashSet::new();
    if items.iter().any(|item| {
        !item.valid() || !ids.insert(&item.message_id) || !versions.insert(&item.version)
    }) {
        return Err(invalid("invalid legacy feedback item"));
    }
    Ok(items)
}

impl Chat {
    /// Commit feedback before acknowledging the local recording.
    async fn commit_feedback_locked(
        &self,
        id: &str,
        writer: &Arc<Mutex<Writer>>,
        rows: Vec<Row>,
    ) -> io::Result<Vec<Value>> {
        self.commit_locked(id, writer, rows).await
    }

    async fn feedback_snapshot_locked(&self, id: &str) -> Result<(Header, State), Value> {
        let blank = self
            .live
            .lock()
            .unwrap()
            .get(id)
            .filter(|live| live.blank)
            .map(|live| live.seed().header(id.to_owned()));
        let attached = self.live.lock().unwrap().contains_key(id);
        let profile = self.profile.clone();
        let session = id.to_owned();
        let captured = tokio::task::spawn_blocking(move || -> io::Result<_> {
            let store = Store::open(&profile)?;
            let Some(artifact) = store.artifacts(Some(&session))?.pop() else {
                return Ok(blank.map(|header| {
                    (
                        header,
                        State {
                            items: Vec::new(),
                            targets: HashSet::new(),
                        },
                    )
                }));
            };
            if artifact.header.origin.as_deref() == Some("subagent") && !attached {
                return Ok(None);
            }
            let transcript = store.read_owned(&artifact)?;
            let seeded = legacy_items(&profile, &artifact.header)?;
            let state = state(&artifact.header, &transcript.events, seeded)?;
            Ok(Some((artifact.header, state)))
        })
        .await;
        match captured {
            Ok(Ok(Some(snapshot))) => Ok(snapshot),
            Ok(Ok(None)) => Err(session_not_found(id)),
            _ => Err(internal("could not inspect message feedback")),
        }
    }

    /// Select the current writer for an attached Session, including an idle subagent.
    async fn feedback_writer_locked(
        &self,
        id: &str,
        header: &Header,
    ) -> io::Result<Option<Arc<Mutex<Writer>>>> {
        if header.origin.as_deref() != Some("subagent") {
            return self.title_writer_locked(id).await;
        }
        if let Some(writer) = self
            .live
            .lock()
            .unwrap()
            .get(id)
            .and_then(|live| live.activity.as_ref())
            .map(|activity| Arc::clone(&activity.writer))
        {
            return Ok(Some(writer));
        }
        if !self.live.lock().unwrap().contains_key(id) {
            return Ok(None);
        }
        let profile = self.profile.clone();
        let session = id.to_owned();
        tokio::task::spawn_blocking(move || {
            let store = Store::open(&profile)?;
            let Some(artifact) = store.artifacts(Some(&session))?.pop() else {
                return Ok(None);
            };
            let transcript = store.read_owned(&artifact)?;
            Ok(Some(Arc::new(Mutex::new(
                store.resume_writer(&artifact, &transcript)?,
            ))))
        })
        .await?
    }

    pub async fn message_feedback_rpc(
        self: &Arc<Self>,
        operation: MessageOperation,
        args: &Value,
    ) -> Value {
        if !self.native_plugins.enabled(NativePlugin::Feedback) {
            return internal("message feedback is unavailable in this deployment");
        }
        let request: Request = match serde_json::from_value(args.clone()) {
            Ok(request) => request,
            Err(_) => return bad_request("invalid message feedback request"),
        };
        if !valid_id(&request.session_id) {
            return bad_request("invalid message feedback session ID");
        }
        if matches!(operation, MessageOperation::Put | MessageOperation::Delete)
            && request.message_id.as_deref().is_none_or(str::is_empty)
        {
            return bad_request("message feedback requires a message ID");
        }
        if matches!(operation, MessageOperation::Put) {
            if !matches!(request.rating.as_deref(), Some("positive" | "negative"))
                || request
                    .category
                    .as_deref()
                    .is_some_and(|category| !CATEGORIES.contains(&category))
                || !matches!(args.get("ifVersion"), Some(Value::Null | Value::String(_)))
                || args.get("note").is_some_and(|value| !value.is_string())
                || args.get("category").is_some_and(|value| !value.is_string())
            {
                return bad_request("invalid message feedback fields");
            }
            if let Some(note) = &request.note {
                if note.trim().is_empty() {
                    return ok(rejected(json!({"code":"note-blank"})));
                }
                let max = self.settings.snapshot().message_feedback().max_note_bytes;
                if note.len() > max {
                    return ok(rejected(
                        json!({"code":"note-too-large","maxBytes":max,"actualBytes":note.len()}),
                    ));
                }
            }
        }
        if matches!(operation, MessageOperation::Delete) && !request.if_version.is_string() {
            return bad_request("feedback deletion requires an observed version");
        }
        let chat = Arc::clone(self);
        self.managed(async move {
            let _disk = chat.disk.lock().await;
            let id = &request.session_id;
            if let Some(refusal) = chat.mutation_refusal_internal(id, true) { return refusal; }
            let (header, current) = match chat.feedback_snapshot_locked(id).await {
                Ok(snapshot) => snapshot,
                Err(error) => return error,
            };
            if matches!(operation, MessageOperation::List) {
                return ok(ok(json!({"items":current.items})));
            }
            let message_id = request.message_id.as_deref().expect("validated message ID");
            let index = current.items.iter().position(|item| item.message_id == message_id);
            let existing = index.map(|index| &current.items[index]);
            let expected = request.if_version.as_str();
            let (value, event) = match operation {
                MessageOperation::Put => {
                    if !current.targets.contains(message_id) {
                        return ok(rejected(json!({"code":"target-not-found","sessionId":id,"messageId":message_id})));
                    }
                    if expected != existing.map(|item| item.version.as_str()) {
                        return ok(conflict(existing));
                    }
                    let rating = request.rating.as_deref().expect("validated rating");
                    if let Some(existing) = existing.filter(|item| item.rating == rating && item.note == request.note && item.category == request.category) {
                        return ok(ok(json!(existing)));
                    }
                    let timestamp = now();
                    let item = Item {
                        message_id: message_id.into(), rating: rating.into(), note: request.note,
                        category: request.category, version: Uuid::new_v4().to_string(),
                        created_at: existing.map_or(timestamp, |item| item.created_at),
                        updated_at: existing.map_or(timestamp, |item| timestamp.max(item.updated_at)),
                    };
                    (json!(item), feedback_row("feedback/message-put", json!({"sessionId":id,"item":item})))
                }
                MessageOperation::Delete => {
                    let Some(existing) = existing else { return ok(ok(json!({"absent":true}))); };
                    if expected != Some(existing.version.as_str()) { return ok(conflict(Some(existing))); }
                    (json!({"absent":true}), feedback_row("feedback/message-delete", json!({"sessionId":id,"messageId":message_id})))
                }
                MessageOperation::List => unreachable!("read operation already returned"),
            };
            let writer = match chat.feedback_writer_locked(id, &header).await {
                Ok(Some(writer)) => writer,
                Ok(None) => return session_not_found(id),
                Err(_) => return internal("could not open feedback writer"),
            };
            match chat.commit_feedback_locked(id, &writer, vec![event]).await {
                Ok(_) => ok(ok(value)),
                Err(_) => internal("could not durably record message feedback"),
            }
        }).await
    }

    pub async fn session_feedback_record(self: &Arc<Self>, args: &Value) -> Value {
        if !self.native_plugins.enabled(NativePlugin::Feedback) {
            return internal("session feedback is unavailable in this deployment");
        }
        let Some(id) = args["sessionId"].as_str().filter(|id| valid_id(id)) else {
            return bad_request("session feedback requires a session ID");
        };
        let record = match session_record(args) {
            Some(record) => record,
            None => return bad_request("invalid session feedback"),
        };
        let chat = Arc::clone(self);
        let id = id.to_owned();
        self.managed(async move {
            let _disk = chat.disk.lock().await;
            if let Some(refusal) = chat.mutation_refusal_internal(&id, true) {
                return refusal;
            }
            if !chat.live.lock().unwrap().contains_key(&id) {
                return ok(rejected(json!({"code":"session-not-found","sessionId":id})));
            }
            let (header, _) = match chat.feedback_snapshot_locked(&id).await {
                Ok(snapshot) => snapshot,
                Err(error) => return error,
            };
            let writer = match chat.feedback_writer_locked(&id, &header).await {
                Ok(Some(writer)) => writer,
                _ => return internal("could not open session feedback"),
            };
            match chat
                .commit_feedback_locked(&id, &writer, vec![feedback_row("feedback/record", record)])
                .await
            {
                Ok(_) => ok(ok(json!({"recorded":true}))),
                Err(_) => internal("could not durably record session feedback"),
            }
        })
        .await
    }

    pub(super) async fn feedback_command(&self, id: &str, raw: &str, has_images: bool) -> Value {
        let _disk = self.disk.lock().await;
        if let Some(refusal) = self.mutation_refusal(id) {
            return refusal;
        }
        let writer = match self.title_writer_locked(id).await {
            Ok(Some(writer)) => writer,
            Ok(None) => return session_not_found(id),
            Err(_) => return internal("could not open feedback command"),
        };
        let command = Uuid::new_v4().to_string();
        let mut rows = vec![row(
            "command/run",
            json!({"commandId":command,"name":"feedback","source":{"kind":"user"}}),
        )];
        let text = raw.trim();
        let result = if has_images {
            json!({"kind":"error","text":"/feedback does not accept image attachments"})
        } else if text.is_empty() {
            json!({"kind":"error","text":"Feedback text is required. Usage: /feedback <text>"})
        } else {
            rows.push(feedback_row("feedback/record", json!({"text":text})));
            json!({"kind":"success","text":format!("Feedback recorded for session {id}\nAnonymous user: {}.", self.deepseek.identity().as_str())})
        };
        rows.push(command_done(&command, result));
        match self.commit_feedback_locked(id, &writer, rows).await {
            Ok(events) => command_receipt(&events),
            Err(_) => internal("could not record the feedback command"),
        }
    }
}

fn session_record(args: &Value) -> Option<Value> {
    let category = match args.get("category") {
        Some(Value::String(category)) if CATEGORIES.contains(&category.as_str()) => Some(category),
        None => None,
        _ => return None,
    };
    let text = match args.get("text") {
        Some(Value::String(text)) => Some(text.trim()).filter(|text| !text.is_empty()),
        None => None,
        _ => return None,
    };
    let mut record = json!({});
    if let Some(category) = category {
        record["category"] = json!(category);
    }
    if let Some(text) = text {
        record["text"] = json!(text);
    }
    Some(record)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(message: &str) -> Item {
        Item {
            message_id: message.into(),
            rating: "positive".into(),
            note: None,
            category: None,
            version: Uuid::new_v4().to_string(),
            created_at: 1,
            updated_at: 1,
        }
    }

    #[test]
    fn feedback_fold_owns_its_session_and_accepts_only_finalized_append_targets() {
        let header = Header::new("child".into(), "work".into(), 1);
        let inherited = item("answer");
        let own = item("answer");
        let events = vec![
            json!({"type":"assistant/message","surfaceOp":"append","data":{"message":{"role":"assistant","id":"answer","content":[{"type":"text","text":"answer"}]}}}),
            json!({"type":"assistant/message","surfaceOp":"append","data":{"message":{"role":"assistant","id":"empty","content":[]}}}),
            json!({"type":"assistant/message","surfaceOp":{"op":"replace","start":0,"end":0},"data":{"message":{"role":"assistant","id":"replacement","content":[{"type":"text","text":"replacement"}]}}}),
            json!({"type":"feedback/message-put","data":{"sessionId":"parent","item":inherited}}),
            json!({"type":"feedback/message-put","data":{"sessionId":"child","item":own}}),
        ];
        let current = state(&header, &events, Vec::new()).unwrap();
        assert_eq!(current.targets, HashSet::from(["answer".to_owned()]));
        assert_eq!(json!(current.items), json!([own]));
        let mut corrupt = events.last().unwrap().clone();
        corrupt["data"]["item"]["updatedAt"] = json!(0);
        assert!(validate_event(&corrupt).is_err());
        corrupt["data"]["sessionId"] = json!("parent");
        assert!(state(&header, &[corrupt], Vec::new()).is_err());
        for key in ["note", "category"] {
            let mut corrupt = events.last().unwrap().clone();
            corrupt["data"]["item"][key] = Value::Null;
            assert!(validate_event(&corrupt).is_err());
        }
    }

    #[test]
    fn legacy_feedback_is_lifecycle_fenced_and_log_deletions_stay_deleted() {
        let profile = tempfile::tempdir().unwrap();
        let directory = profile.path().join("storages");
        fs::create_dir(&directory).unwrap();
        let header = Header::new("session".into(), "work".into(), 4);
        let original = item("answer");
        let document = json!({"unit":{"name":"message_feedback","version":0},"global":null,
            "tables":{"sessions":{"session":{"session":{"createdAt":4,"cwd":"work"},"items":[original]}}}});
        let path = directory.join("message_feedback.json");
        fs::write(&path, document.to_string()).unwrap();
        let before = fs::read(&path).unwrap();
        let seed = legacy_items(profile.path(), &header).unwrap();
        assert_eq!(json!(&seed), json!([original]));
        let deleted = json!({"type":"feedback/message-delete","data":{"sessionId":"session","messageId":"answer"}});
        assert!(state(&header, &[deleted], seed).unwrap().items.is_empty());
        assert_eq!(fs::read(&path).unwrap(), before);
        let reused = Header::new("session".into(), "work".into(), 5);
        assert!(legacy_items(profile.path(), &reused).unwrap().is_empty());
    }

    #[test]
    fn feedback_settings_and_record_taxonomy_validate_the_declared_fields() {
        assert_eq!(
            Config::parse(&Config::defaults()).unwrap().max_note_bytes,
            8192
        );
        assert!(Config::parse(&json!({"maxNoteBytes":0})).is_err());
        assert!(Config::parse(&json!({"maxNoteBytes":1,"unknown":true})).is_err());
        assert_eq!(
            session_record(&json!({"text":"  comment  ","category":"task-result"})),
            Some(json!({"text":"comment","category":"task-result"}))
        );
        assert_eq!(session_record(&json!({"text":"  "})), Some(json!({})));
        assert!(session_record(&json!({"category":"unknown"})).is_none());
    }
}

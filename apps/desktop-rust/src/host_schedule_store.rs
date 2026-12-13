//! Versioned Host Schedule records with atomic whole-file publication and v1 read normalization.

use cap_std::fs::Dir;
use hydra_desktop_rust::files::WorkspaceFiles;
use serde::{de::Error as _, Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashSet},
    io,
    path::Path,
};

use super::{
    documents,
    schedule_timing::{self, Timing},
};

const FILE: &str = "schedule.json";
const VERSION: u32 = 2;
const MAX_SAFE: u64 = 9_007_199_254_740_991;
const MAX_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct CreateSpec {
    #[serde(
        default,
        deserialize_with = "optional",
        skip_serializing_if = "Option::is_none"
    )]
    pub cwd: Option<String>,
    #[serde(
        default,
        deserialize_with = "optional",
        skip_serializing_if = "Option::is_none"
    )]
    pub agent_preset: Option<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum Target {
    Session {
        #[serde(rename = "sessionId")]
        session_id: String,
    },
    NewOnce {
        #[serde(rename = "sessionId")]
        session_id: String,
        create: CreateSpec,
    },
    New {
        create: CreateSpec,
    },
}

impl Target {
    pub fn session_id(&self) -> Option<&str> {
        match self {
            Self::Session { session_id } | Self::NewOnce { session_id, .. } => Some(session_id),
            Self::New { .. } => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Status {
    #[default]
    Active,
    Paused,
    #[serde(alias = "inactive")]
    Ended,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Record {
    pub id: String,
    pub title: String,
    pub prompt: String,
    #[serde(flatten)]
    pub timing: Timing,
}

impl<'de> Deserialize<'de> for Record {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        struct Raw {
            id: String,
            title: String,
            prompt: String,
            #[serde(flatten)]
            timing: BTreeMap<String, Value>,
        }
        let raw = Raw::deserialize(deserializer)?;
        let extra: &[&str] = match raw.timing.get("kind").and_then(Value::as_str) {
            Some("after") => &["afterSeconds"],
            Some("at") => &[],
            Some("every") => &["everySeconds"],
            Some("daily") => &["time", "timeZone"],
            Some("weekly") => &["time", "timeZone", "weekdays"],
            Some("cron") => &["expression", "timeZone"],
            Some("rrule") => &["rrule"],
            _ => return Err(D::Error::custom("unknown Schedule timing kind")),
        };
        if raw
            .timing
            .keys()
            .any(|key| key != "kind" && key != "scheduledAt" && !extra.contains(&key.as_str()))
        {
            return Err(D::Error::custom("unexpected Schedule record field"));
        }
        let timing =
            serde_json::from_value(serde_json::to_value(raw.timing).map_err(D::Error::custom)?)
                .map_err(D::Error::custom)?;
        Ok(Self {
            id: raw.id,
            title: raw.title,
            prompt: raw.prompt,
            timing,
        })
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Receipt {
    pub scheduled_at: String,
    pub delivered_at: String,
    pub message_id: String,
    pub target_session_id: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct DeliveryRecord {
    #[serde(flatten)]
    pub receipt: Receipt,
    #[serde(
        default,
        deserialize_with = "optional",
        skip_serializing_if = "Option::is_none"
    )]
    pub prompt: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct History {
    pub records: Vec<DeliveryRecord>,
    pub earlier_records_unavailable: bool,
    #[serde(default)]
    pub earlier_records_pruned: bool,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct PendingDelivery {
    pub target_session_id: String,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Task {
    pub record: Record,
    pub target: Target,
    pub involved_session_ids: Vec<String>,
    pub status: Status,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub created_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_delivery: Option<Receipt>,
    pub delivery_history: History,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pending_delivery: Option<PendingDelivery>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RawReceipt {
    scheduled_at: String,
    delivered_at: String,
    message_id: String,
    #[serde(default, deserialize_with = "optional")]
    target_session_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RawDeliveryRecord {
    scheduled_at: String,
    delivered_at: String,
    message_id: String,
    #[serde(default, deserialize_with = "optional")]
    target_session_id: Option<String>,
    #[serde(default, deserialize_with = "optional")]
    prompt: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RawHistory {
    records: Vec<RawDeliveryRecord>,
    earlier_records_unavailable: bool,
    #[serde(default)]
    earlier_records_pruned: bool,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum RawTarget {
    Session {
        #[serde(rename = "sessionId")]
        session_id: String,
    },
    NewOnce {
        #[serde(rename = "sessionId", default, deserialize_with = "optional")]
        session_id: Option<String>,
        #[serde(default)]
        create: CreateSpec,
    },
    New {
        #[serde(default)]
        create: CreateSpec,
    },
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RawTask {
    record: Record,
    #[serde(default, deserialize_with = "optional")]
    session_id: Option<Value>,
    #[serde(default, deserialize_with = "optional")]
    target: Option<RawTarget>,
    #[serde(default, deserialize_with = "optional")]
    involved_session_ids: Option<Vec<String>>,
    #[serde(default)]
    status: Status,
    #[serde(default, deserialize_with = "optional")]
    created_at: Option<String>,
    #[serde(default, deserialize_with = "optional")]
    updated_at: Option<String>,
    #[serde(default, deserialize_with = "optional")]
    last_delivery: Option<RawReceipt>,
    #[serde(default, deserialize_with = "optional")]
    delivery_history: Option<RawHistory>,
    #[serde(default, deserialize_with = "optional")]
    pending_delivery: Option<PendingDelivery>,
}

fn optional<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    deserializer: D,
) -> Result<Option<T>, D::Error> {
    T::deserialize(deserializer).map(Some)
}

impl<'de> Deserialize<'de> for Task {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = RawTask::deserialize(deserializer)?;
        let known = match &raw.target {
            Some(RawTarget::Session { session_id }) => Some(session_id.clone()),
            Some(RawTarget::NewOnce { session_id, .. }) => session_id.clone(),
            Some(RawTarget::New { .. }) => None,
            None => match raw.session_id {
                Some(Value::String(ref id)) if !id.is_empty() => Some(id.clone()),
                Some(_) => {
                    return Err(D::Error::custom(
                        "invalid historical Schedule Session binding",
                    ))
                }
                None => None,
            },
        };
        let target = match raw.target {
            Some(RawTarget::Session { session_id }) => Target::Session { session_id },
            Some(RawTarget::NewOnce { session_id, create }) => Target::NewOnce {
                session_id: session_id.unwrap_or_else(|| reservation(&raw.record.id)),
                create,
            },
            Some(RawTarget::New { create }) => Target::New { create },
            None => match known.clone() {
                Some(session_id) => Target::Session { session_id },
                None => Target::NewOnce {
                    session_id: reservation(&raw.record.id),
                    create: CreateSpec::default(),
                },
            },
        };
        let normalize = |receipt: RawReceipt| -> Result<Receipt, D::Error> {
            let target_session_id = receipt
                .target_session_id
                .or_else(|| known.clone())
                .ok_or_else(|| {
                    D::Error::custom("saved Schedule delivery has no historical target")
                })?;
            Ok(Receipt {
                scheduled_at: receipt.scheduled_at,
                delivered_at: receipt.delivered_at,
                message_id: receipt.message_id,
                target_session_id,
            })
        };
        let last_delivery = raw.last_delivery.map(&normalize).transpose()?;
        let delivery_history = match raw.delivery_history {
            Some(history) => History {
                records: history
                    .records
                    .into_iter()
                    .map(|record| {
                        let receipt = normalize(RawReceipt {
                            scheduled_at: record.scheduled_at,
                            delivered_at: record.delivered_at,
                            message_id: record.message_id,
                            target_session_id: record.target_session_id,
                        })?;
                        Ok(DeliveryRecord {
                            receipt,
                            prompt: record.prompt,
                        })
                    })
                    .collect::<Result<Vec<_>, D::Error>>()?,
                earlier_records_unavailable: history.earlier_records_unavailable,
                earlier_records_pruned: history.earlier_records_pruned,
            },
            None => History {
                records: last_delivery
                    .iter()
                    .cloned()
                    .map(|receipt| DeliveryRecord {
                        receipt,
                        prompt: None,
                    })
                    .collect(),
                earlier_records_unavailable: true,
                earlier_records_pruned: false,
            },
        };
        let involved_session_ids = raw.involved_session_ids.unwrap_or_else(|| {
            target
                .session_id()
                .map(|id| vec![id.to_owned()])
                .unwrap_or_default()
        });
        Ok(Self {
            record: raw.record,
            target,
            involved_session_ids,
            status: raw.status,
            created_at: raw.created_at,
            updated_at: raw.updated_at,
            last_delivery,
            delivery_history,
            pending_delivery: raw.pending_delivery,
        })
    }
}

fn reservation(id: &str) -> String {
    let digest: String = Sha256::digest(id.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    format!("session-schedule-{digest}")
}

impl Task {
    /// Validate one newly parsed or edited task, including its authoritative recurrence.
    pub fn validate(&self) -> io::Result<()> {
        self.validate_structure()?;
        schedule_timing::validate(&self.record.timing)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error.message))
    }

    fn validate_structure(&self) -> io::Result<()> {
        if self.record.id.trim().is_empty()
            || self.record.id.trim() != self.record.id
            || self.record.title.trim().is_empty()
            || self.record.title.trim() != self.record.title
            || self.record.title.encode_utf16().count() > 120
            || self.record.prompt.trim().is_empty()
            || self.record.prompt.trim() != self.record.prompt
        {
            return Err(invalid("invalid Schedule identity, title or prompt"));
        }
        instant(self.record.timing.scheduled_at())?;
        if self.target.session_id().is_some_and(str::is_empty)
            || self.involved_session_ids.iter().any(String::is_empty)
        {
            return Err(invalid("empty Schedule Session identity"));
        }
        if let Target::NewOnce { create, .. } | Target::New { create } = &self.target {
            if create.cwd.as_ref().is_some_and(String::is_empty)
                || create.agent_preset.as_ref().is_some_and(String::is_empty)
            {
                return Err(invalid("empty Schedule Session creation value"));
            }
        }
        for value in [&self.created_at, &self.updated_at].into_iter().flatten() {
            instant(value)?;
        }
        if self.pending_delivery.as_ref().is_some_and(|pending| {
            pending.target_session_id.is_empty() || !matches!(self.target, Target::New { .. })
        }) {
            return Err(invalid("empty Schedule delivery reservation"));
        }
        if let Some(receipt) = &self.last_delivery {
            validate_receipt(receipt)?;
        }
        let mut ids = HashSet::new();
        for record in &self.delivery_history.records {
            validate_receipt(&record.receipt)?;
            if !ids.insert(&record.receipt.message_id) {
                return Err(invalid("duplicate Schedule receipt message identity"));
            }
        }
        if self
            .delivery_history
            .records
            .last()
            .map(|record| &record.receipt)
            != self.last_delivery.as_ref()
        {
            return Err(invalid(
                "Schedule last delivery differs from its latest history receipt",
            ));
        }
        Ok(())
    }

    /// Append an acknowledged inbox delivery and retain its stored instruction snapshot.
    /// A rejected receipt leaves the task unchanged; cutoff is supplied by runtime policy.
    pub fn record_delivery(
        &mut self,
        receipt: Receipt,
        keep_records: usize,
        keep_since_ms: i64,
    ) -> io::Result<()> {
        if keep_records == 0 {
            return Err(invalid(
                "Schedule history retention must preserve the latest receipt",
            ));
        }
        validate_receipt(&receipt)?;
        if self
            .delivery_history
            .records
            .iter()
            .any(|record| record.receipt.message_id == receipt.message_id)
        {
            return Err(invalid("Schedule receipt message identity already exists"));
        }
        let mut records = self.delivery_history.records.clone();
        records.push(DeliveryRecord {
            receipt: receipt.clone(),
            prompt: Some(self.record.prompt.clone()),
        });
        let before = records.len();
        let mut retained = Vec::new();
        for record in records {
            if record.receipt.message_id == receipt.message_id
                || instant(&record.receipt.delivered_at)? >= keep_since_ms
            {
                retained.push(record);
            }
        }
        if retained.len() > keep_records {
            retained.drain(..retained.len() - keep_records);
        }
        let pruned = retained.len() != before;
        self.last_delivery = Some(receipt);
        self.delivery_history.records = retained;
        self.delivery_history.earlier_records_unavailable |= pruned;
        self.delivery_history.earlier_records_pruned |= pruned;
        Ok(())
    }
}

fn validate_receipt(receipt: &Receipt) -> io::Result<()> {
    instant(&receipt.scheduled_at)?;
    instant(&receipt.delivered_at)?;
    if receipt.message_id.trim().is_empty()
        || receipt.message_id.trim() != receipt.message_id
        || receipt.target_session_id.is_empty()
    {
        return Err(invalid("invalid Schedule delivery identity"));
    }
    Ok(())
}

fn instant(value: &str) -> io::Result<i64> {
    schedule_timing::parse_utc(value)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error.message))
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Snapshot {
    pub version: u32,
    pub revision: u64,
    pub tasks: BTreeMap<String, Task>,
}

impl Default for Snapshot {
    fn default() -> Self {
        Self {
            version: VERSION,
            revision: 0,
            tasks: BTreeMap::new(),
        }
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Unit {
    name: String,
    version: u32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Tables {
    tasks: BTreeMap<String, Task>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Disk {
    unit: Unit,
    global: Value,
    #[serde(default)]
    revision: u64,
    tables: Tables,
}

impl Serialize for Snapshot {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct Tables<'a> {
            tasks: &'a BTreeMap<String, Task>,
        }
        #[derive(Serialize)]
        struct Disk<'a> {
            unit: Unit,
            global: Value,
            revision: u64,
            tables: Tables<'a>,
        }
        Disk {
            unit: Unit {
                name: "schedule".into(),
                version: self.version,
            },
            global: Value::Null,
            revision: self.revision,
            tables: Tables { tasks: &self.tasks },
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for Snapshot {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let disk = Disk::deserialize(deserializer)?;
        if disk.unit.name != "schedule"
            || !matches!(disk.unit.version, 1 | VERSION)
            || !disk.global.is_null()
            || disk.revision > MAX_SAFE
        {
            return Err(D::Error::custom(
                "unsupported Schedule storage unit or revision",
            ));
        }
        let result = Self {
            version: VERSION,
            revision: disk.revision,
            tasks: disk.tables.tasks,
        };
        result.validate(true).map_err(D::Error::custom)?;
        Ok(result)
    }
}

impl Snapshot {
    fn validate(&self, timing: bool) -> io::Result<()> {
        if self.version != VERSION || self.revision > MAX_SAFE {
            return Err(invalid("unsupported Schedule snapshot version or revision"));
        }
        for (id, task) in &self.tasks {
            if id != &task.record.id {
                return Err(invalid("Schedule task key differs from record identity"));
            }
            if timing {
                task.validate()?;
            } else {
                task.validate_structure()?;
            }
        }
        Ok(())
    }
}

/// Read every task before runtime activation; absence alone starts an empty domain.
/// Compatible v1 normalization remains in memory until the next explicit save.
pub(super) fn load(state_path: &Path) -> io::Result<Snapshot> {
    let directory = match directory(state_path, false) {
        Ok(directory) => directory,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Snapshot::default()),
        Err(error) => return Err(error),
    };
    match directory.symlink_metadata(FILE) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Snapshot::default()),
        Err(error) => return Err(error),
        Ok(metadata) if !metadata.is_file() => {
            return Err(invalid("Schedule storage must be a regular file"))
        }
        _ => {}
    }
    let contents = documents::read_bounded(&directory, FILE, false, MAX_BYTES)?;
    serde_json::from_str(&contents)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
}

/// Publish a complete validated snapshot; the runtime owns FIFO ordering and revision advancement.
/// Saving checks structural invariants without re-parsing every unrelated recurrence rule.
pub(super) fn save(state_path: &Path, snapshot: &Snapshot) -> io::Result<()> {
    snapshot.validate(false)?;
    let directory = directory(state_path, true)?;
    match directory.symlink_metadata(FILE) {
        Ok(metadata) if !metadata.is_file() => {
            return Err(invalid("Schedule storage must be a regular file"))
        }
        Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    let mut contents = serde_json::to_vec_pretty(snapshot)?;
    contents.push(b'\n');
    documents::publish_bounded(&directory, FILE, &contents, MAX_BYTES)
}

fn directory(state_path: &Path, create: bool) -> io::Result<Dir> {
    WorkspaceFiles::open(state_path.to_owned())?
        .open_private_directory(&state_path.join("storages"), create)
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::fs;

    const FIRST: &str = "2099-01-01T00:00:00.000Z";
    const SECOND: &str = "2099-01-02T00:00:00.000Z";
    const THIRD: &str = "2099-01-03T00:00:00.000Z";

    fn task() -> Value {
        json!({"record":{"id":"reminder","kind":"at","title":"Check deployment","prompt":"Inspect the deployment.","scheduledAt":FIRST},
            "target":{"kind":"session","sessionId":"session-destination"},"status":"active","involvedSessionIds":["session-destination"],
            "deliveryHistory":{"records":[],"earlierRecordsUnavailable":false,"earlierRecordsPruned":false}})
    }

    fn snapshot(row: Value, version: u32) -> Value {
        json!({"unit":{"name":"schedule","version":version},"global":null,"tables":{"tasks":{"reminder":row}}})
    }

    fn receipt(id: &str, timestamp: &str) -> Receipt {
        Receipt {
            scheduled_at: timestamp.into(),
            delivered_at: timestamp.into(),
            message_id: id.into(),
            target_session_id: "session-destination".into(),
        }
    }

    fn fixture(value: &Value) -> tempfile::TempDir {
        let directory = tempfile::tempdir_in(std::env::temp_dir()).unwrap();
        fs::create_dir(directory.path().join("storages")).unwrap();
        fs::write(
            directory.path().join("storages").join(FILE),
            serde_json::to_vec(value).unwrap(),
        )
        .unwrap();
        directory
    }

    #[test]
    fn absent_storage_is_empty_without_a_startup_write() {
        let directory = tempfile::tempdir_in(std::env::temp_dir()).unwrap();
        assert_eq!(load(directory.path()).unwrap(), Snapshot::default());
        assert!(!directory.path().join("storages").exists());
    }

    #[test]
    fn schedule_documents_can_exceed_the_profile_document_limit() {
        let directory = tempfile::tempdir_in(std::env::temp_dir()).unwrap();
        let mut row = task();
        row["record"]["prompt"] = json!("x".repeat(1024 * 1024 + 1));
        let mut original: Snapshot = serde_json::from_value(snapshot(row, 2)).unwrap();
        original.revision = 1;
        save(directory.path(), &original).unwrap();
        assert_eq!(load(directory.path()).unwrap(), original);
        let storage = super::directory(directory.path(), false).unwrap();
        assert!(documents::read(&storage, FILE, false).is_err());
        let before = fs::read(directory.path().join("storages").join(FILE)).unwrap();
        assert!(documents::publish(&storage, FILE, &before).is_err());
        assert!(documents::read_bounded(&storage, FILE, false, 16).is_err());
        assert!(documents::publish_bounded(&storage, FILE, b"too long", 3).is_err());
        assert_eq!(load(directory.path()).unwrap(), original);
        assert_eq!(
            fs::read_dir(directory.path().join("storages"))
                .unwrap()
                .count(),
            1
        );
    }

    #[test]
    fn version_one_defaults_are_read_only_and_revision_survives_the_next_write() {
        let mut row = task();
        let object = row.as_object_mut().unwrap();
        object.remove("target");
        object.remove("involvedSessionIds");
        object.remove("deliveryHistory");
        object.insert("status".into(), json!("inactive"));
        object.insert("sessionId".into(), json!("legacy-session"));
        let directory = fixture(&snapshot(row, 1));
        let path = directory.path().join("storages").join(FILE);
        let before = fs::read(&path).unwrap();
        let mut loaded = load(directory.path()).unwrap();
        assert_eq!(fs::read(&path).unwrap(), before);
        assert_eq!(loaded.version, 2);
        assert_eq!(loaded.tasks["reminder"].status, Status::Ended);
        assert_eq!(
            loaded.tasks["reminder"].target.session_id(),
            Some("legacy-session")
        );
        assert!(
            loaded.tasks["reminder"]
                .delivery_history
                .earlier_records_unavailable
        );
        loaded.revision = 42;
        save(directory.path(), &loaded).unwrap();
        assert_eq!(load(directory.path()).unwrap(), loaded);
        let saved: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
        assert_eq!(saved["unit"]["version"], 2);
        assert_eq!(saved["revision"], 42);
        assert!(saved["tables"]["tasks"]["reminder"]
            .get("sessionId")
            .is_none());
    }

    #[test]
    fn a_default_reservation_is_stable_but_does_not_invent_receipt_destinations() {
        let mut row = task();
        row.as_object_mut().unwrap().remove("target");
        let first: Snapshot = serde_json::from_value(snapshot(row.clone(), 2)).unwrap();
        let second: Snapshot = serde_json::from_value(snapshot(row.clone(), 2)).unwrap();
        assert_eq!(first, second);
        assert!(
            matches!(&first.tasks["reminder"].target, Target::NewOnce { session_id, .. } if session_id.starts_with("session-schedule-") && session_id.len() == 81)
        );
        row["lastDelivery"] =
            json!({"scheduledAt":FIRST,"deliveredAt":FIRST,"messageId":"legacy-message"});
        row.as_object_mut().unwrap().remove("deliveryHistory");
        assert!(serde_json::from_value::<Snapshot>(snapshot(row.clone(), 2)).is_err());
        row["lastDelivery"]["targetSessionId"] = json!("historical-session");
        let loaded: Snapshot = serde_json::from_value(snapshot(row, 2)).unwrap();
        assert_eq!(
            loaded.tasks["reminder"].delivery_history.records[0]
                .receipt
                .target_session_id,
            "historical-session"
        );
        assert!(loaded.tasks["reminder"].delivery_history.records[0]
            .prompt
            .is_none());
    }

    #[test]
    fn explicit_targets_ignore_obsolete_bindings_and_reusable_receipts_keep_their_destination() {
        let mut row = task();
        row["sessionId"] = json!({"obsolete":"ignored"});
        row["lastDelivery"] =
            json!({"scheduledAt":FIRST,"deliveredAt":FIRST,"messageId":"message-1"});
        row.as_object_mut().unwrap().remove("deliveryHistory");
        let loaded: Snapshot = serde_json::from_value(snapshot(row, 2)).unwrap();
        assert_eq!(
            loaded.tasks["reminder"]
                .last_delivery
                .as_ref()
                .unwrap()
                .target_session_id,
            "session-destination"
        );
    }

    #[test]
    fn invalid_storage_never_resets_or_changes_the_saved_medium() {
        let directory = fixture(&snapshot(task(), 2));
        let path = directory.path().join("storages").join(FILE);
        let mut mismatched_key = snapshot(task(), 2);
        mismatched_key["tables"]["tasks"]["reminder"]["record"]["id"] = json!("another-id");
        let mut extra_record = task();
        extra_record["record"]["afterSeconds"] = json!(3);
        let mut bad_time = task();
        bad_time["record"]["scheduledAt"] = json!("2099-01-01T00:00:00Z");
        let mut unknown_task_field = task();
        unknown_task_field["ignored"] = json!(true);
        for contents in [
            b"".to_vec(),
            b"{broken".to_vec(),
            serde_json::to_vec(&snapshot(task(), 3)).unwrap(),
            serde_json::to_vec(&mismatched_key).unwrap(),
            serde_json::to_vec(&snapshot(extra_record, 2)).unwrap(),
            serde_json::to_vec(&snapshot(bad_time, 2)).unwrap(),
            serde_json::to_vec(&snapshot(unknown_task_field, 2)).unwrap(),
        ] {
            fs::write(&path, &contents).unwrap();
            assert!(load(directory.path()).is_err());
            assert_eq!(fs::read(&path).unwrap(), contents);
        }
    }

    #[test]
    fn history_requires_unique_messages_and_a_matching_latest_receipt() {
        let mut row: Task = serde_json::from_value(task()).unwrap();
        row.record_delivery(receipt("message-1", FIRST), 3, 0)
            .unwrap();
        let before = row.clone();
        assert!(row
            .record_delivery(receipt("message-1", SECOND), 3, 0)
            .is_err());
        assert_eq!(row, before);
        let mut duplicate = serde_json::to_value(&row).unwrap();
        let record = duplicate["deliveryHistory"]["records"][0].clone();
        duplicate["deliveryHistory"]["records"]
            .as_array_mut()
            .unwrap()
            .push(record);
        assert!(serde_json::from_value::<Snapshot>(snapshot(duplicate, 2)).is_err());
        let mut mismatched = serde_json::to_value(&row).unwrap();
        mismatched["lastDelivery"]["targetSessionId"] = json!("another-session");
        assert!(serde_json::from_value::<Snapshot>(snapshot(mismatched, 2)).is_err());
    }

    #[test]
    fn history_prunes_by_window_and_count_and_retains_instruction_snapshots() {
        let mut row: Task = serde_json::from_value(task()).unwrap();
        row.record_delivery(receipt("message-1", FIRST), 2, 0)
            .unwrap();
        row.record.prompt = "A different instruction.".into();
        row.record_delivery(receipt("message-2", SECOND), 2, 0)
            .unwrap();
        assert_eq!(
            row.delivery_history.records[0].prompt.as_deref(),
            Some("Inspect the deployment.")
        );
        row.record_delivery(receipt("message-3", THIRD), 2, instant(SECOND).unwrap())
            .unwrap();
        assert_eq!(row.delivery_history.records.len(), 2);
        assert_eq!(
            row.delivery_history.records[0].receipt.message_id,
            "message-2"
        );
        assert!(row.delivery_history.earlier_records_unavailable);
        assert!(row.delivery_history.earlier_records_pruned);
        row.record_delivery(receipt("message-4", FIRST), 1, instant(THIRD).unwrap())
            .unwrap();
        assert_eq!(
            row.delivery_history.records[0].receipt.message_id,
            "message-4"
        );
        assert_eq!(
            row.last_delivery,
            Some(row.delivery_history.records[0].receipt.clone())
        );
    }

    #[test]
    fn reservations_and_revisions_round_trip_and_rejected_saves_preserve_prior_bytes() {
        let directory = fixture(&snapshot(task(), 2));
        let mut loaded = load(directory.path()).unwrap();
        let row = loaded.tasks.get_mut("reminder").unwrap();
        row.target = Target::New {
            create: CreateSpec {
                cwd: Some("/project".into()),
                agent_preset: Some("standard".into()),
            },
        };
        row.pending_delivery = Some(PendingDelivery {
            target_session_id: "reserved-delivery-session".into(),
        });
        loaded.revision = 8;
        save(directory.path(), &loaded).unwrap();
        assert_eq!(load(directory.path()).unwrap(), loaded);
        let path = directory.path().join("storages").join(FILE);
        let before = fs::read(&path).unwrap();
        loaded.revision = MAX_SAFE + 1;
        assert!(save(directory.path(), &loaded).is_err());
        assert_eq!(fs::read(&path).unwrap(), before);
        assert_eq!(fs::read_dir(path.parent().unwrap()).unwrap().count(), 1);
    }
}

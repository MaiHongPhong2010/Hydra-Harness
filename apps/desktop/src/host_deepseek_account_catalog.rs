//! Account-scoped model listings, validated route settings and credential-isolated refreshes.

use regex::Regex;
use reqwest::{header::HeaderMap, Client, Url};
use semver::Version;
use serde_json::{json, Map, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    future::Future,
    io,
    sync::{Arc, Mutex, OnceLock},
    time::{Duration, Instant},
};
use tokio::sync::{watch, Notify};
use unicode_segmentation::UnicodeSegmentation;

pub(super) const NAMESPACE: &str = "llm-deepseek-account";
const SAFE_INTEGER: u64 = 9_007_199_254_740_991;
const MAX_LISTING_BYTES: usize = 8 * 1024 * 1024;
const MAX_TIMER_DELAY: Duration = Duration::from_millis(2_147_483_647);

#[derive(Clone)]
pub(super) struct Config {
    pub enabled: bool,
    pub protocol: super::deepseek::Config,
    pub timeout_ms: f64,
    pub max_age_ms: u64,
    pub overrides: BTreeMap<String, Value>,
    raw: Value,
}

impl Config {
    pub fn defaults() -> Value {
        Self::resolve(&json!({})).expect("built-in account settings are valid")
    }

    pub fn schema() -> Value {
        let mut schema = super::deepseek::Config::schema();
        let fields = schema.as_object_mut().expect("DeepSeek schema fields");
        fields.insert("enabled".into(), json!({"type":"boolean","default":true}));
        let mut model = fields.remove("models").expect("DeepSeek model schema")["inner"].clone();
        for name in ["apiKeyEnv", "apiKeyFallbackEnvs"] {
            fields.remove(name);
        }
        model["dict"].as_object_mut().unwrap().remove("id");
        fields.insert(
            "modelOverrides".into(),
            json!({"type":"dict","inner":model}),
        );
        fields.insert(
            "modelsTimeoutMs".into(),
            json!({"type":"number","min":f64::MIN_POSITIVE,"max":2147483647.0}),
        );
        fields.insert(
            "modelsMaxAgeMs".into(),
            json!({"type":"number","min":0,"max":SAFE_INTEGER,"step":1}),
        );
        schema
    }

    pub fn resolve(value: &Value) -> io::Result<Value> {
        let config = Self::parse(value)?;
        let mut resolved = super::deepseek::Config::resolve(&config.raw).map_err(invalid)?;
        let fields = resolved.as_object_mut().expect("DeepSeek resolved fields");
        fields.insert("enabled".into(), json!(config.enabled));
        for name in ["models", "apiKeyEnv", "apiKeyFallbackEnvs"] {
            fields.remove(name);
        }
        fields.insert("modelOverrides".into(), json!(config.overrides));
        fields.insert("modelsTimeoutMs".into(), json!(config.timeout_ms));
        fields.insert("modelsMaxAgeMs".into(), json!(config.max_age_ms));
        Ok(resolved)
    }

    pub fn parse(value: &Value) -> io::Result<Self> {
        let mut raw = value
            .as_object()
            .cloned()
            .ok_or_else(|| invalid("account route settings must be an object"))?;
        let enabled = match raw.remove("enabled") {
            None => true,
            Some(Value::Bool(enabled)) => enabled,
            Some(_) => return Err(invalid("enabled must be a boolean")),
        };
        if raw.contains_key("models") {
            return Err(invalid(
                "llm-deepseek-account models are supplied by /models; use modelOverrides.<model id>",
            ));
        }
        if raw.contains_key("apiKeyEnv") || raw.contains_key("apiKeyFallbackEnvs") {
            return Err(invalid(
                "DeepSeek account authentication comes exclusively from the account service",
            ));
        }
        let timeout_ms = match raw.remove("modelsTimeoutMs") {
            None => 5_000.0,
            Some(value) => value
                .as_f64()
                .filter(|value| value.is_finite() && *value > 0.0 && *value <= 2_147_483_647.0)
                .ok_or_else(|| {
                    invalid("modelsTimeoutMs must be positive and no greater than 2147483647")
                })?,
        };
        let max_age_ms = match raw.remove("modelsMaxAgeMs") {
            None => 600_000,
            Some(value) => integer(&value)
                .ok_or_else(|| invalid("modelsMaxAgeMs must be a non-negative safe integer"))?,
        };
        let declared = raw.remove("modelOverrides").unwrap_or_else(|| json!({}));
        let declared = declared
            .as_object()
            .ok_or_else(|| invalid("modelOverrides must be an object"))?;
        raw.insert("models".into(), supported());
        let raw = Value::Object(raw);
        let protocol = super::deepseek::Config::parse(&raw).map_err(invalid)?;
        let mut overrides = BTreeMap::new();
        for (id, value) in declared {
            if id.is_empty() {
                return Err(invalid("modelOverrides keys must be non-empty model IDs"));
            }
            let mut layer = value
                .as_object()
                .cloned()
                .ok_or_else(|| invalid("modelOverrides entries must be objects"))?;
            if layer.contains_key("id") {
                return Err(invalid(
                    "a modelOverrides entry cannot replace its model ID",
                ));
            }
            layer.retain(|_, value| !value.as_array().is_some_and(Vec::is_empty));
            let mut candidate = json!({"id":id,"inputModalities":["text","image"]});
            candidate.as_object_mut().unwrap().extend(layer.clone());
            validate_model(&raw, &candidate)?;
            overrides.insert(id.clone(), Value::Object(layer));
        }
        Ok(Self {
            enabled,
            protocol,
            timeout_ms,
            max_age_ms,
            overrides,
            raw,
        })
    }

    pub fn listing(&self, base: &str) -> io::Result<ListingSettings> {
        let mut url = Url::parse(base).map_err(|_| invalid("invalid DeepSeek account base URL"))?;
        if !matches!(url.scheme(), "http" | "https")
            || url.host_str().is_none()
            || !url.username().is_empty()
            || url.password().is_some()
        {
            return Err(invalid(
                "DeepSeek account listing requires an HTTP origin without user information",
            ));
        }
        url.set_path("/models");
        url.set_query(None);
        url.set_fragment(None);
        Ok(ListingSettings {
            url,
            timeout: Duration::from_secs_f64(self.timeout_ms / 1_000.0),
            max_age: Duration::from_millis(self.max_age_ms),
        })
    }

    pub fn catalog(&self, view: &View, version: &str, product: &str) -> Catalog {
        let supported = supported()
            .as_array()
            .expect("built-in model array")
            .clone();
        let known = supported
            .iter()
            .filter_map(|model| {
                model["id"]
                    .as_str()
                    .map(|id| (id.to_owned(), model.clone()))
            })
            .collect::<BTreeMap<_, _>>();
        let mut catalog = Catalog {
            offered: Vec::new(),
            resolution: Vec::new(),
            refusals: BTreeMap::new(),
            badges: BTreeMap::new(),
            problems: Vec::new(),
            override_errors: Vec::new(),
            version: version.into(),
            product: product.into(),
        };
        if let Some(listing) = &view.listing {
            for entry in &listing.entries {
                let id = &entry.id;
                let refusal = match &entry.requirement {
                    Requirement::None if known.contains_key(id) => None,
                    Requirement::None => Some(Refusal::Unsupported),
                    Requirement::Invalid => {
                        catalog.problems.push(format!(
                            "model {id:?} declares an unreadable client requirement"
                        ));
                        Some(Refusal::Unsupported)
                    }
                    Requirement::Version(required) => {
                        match (parse_version(version), parse_version(required)) {
                            (Some(current), Some(minimum))
                                if !current.cmp_precedence(&minimum).is_lt() =>
                            {
                                None
                            }
                            (Some(_), Some(_)) => Some(Refusal::Upgrade(required.clone())),
                            _ => {
                                catalog.problems.push(format!(
                                    "model {id:?} declares an unreadable client requirement"
                                ));
                                Some(Refusal::Unsupported)
                            }
                        }
                    }
                };
                if let Some(refusal) = refusal {
                    catalog.refusals.insert(id.clone(), refusal);
                    continue;
                }
                let facts = match &entry.facts {
                    Ok(facts) => facts,
                    Err(reason) => {
                        catalog.problems.push(format!("model {id:?} {reason}"));
                        catalog.refusals.insert(id.clone(), Refusal::Unsupported);
                        continue;
                    }
                };
                let mut model = known.get(id).cloned().unwrap_or_else(|| json!({"id":id}));
                if let Some(name) = &entry.name {
                    model["name"] = json!(name);
                }
                if let Some(window) = facts.context_window {
                    model["contextWindow"] = json!(window);
                }
                if let Some(maximum) = facts.max_output_tokens {
                    model["maxTokens"] = json!(self.protocol.max_tokens().min(maximum));
                }
                for (key, mode) in [
                    ("systemPromptUpdate", facts.system_prompt_update.as_deref()),
                    ("toolUpdate", facts.tool_update.as_deref()),
                ] {
                    if let Some(mode) = mode {
                        if mode == "leading-only" {
                            model.as_object_mut().unwrap().remove(key);
                        } else {
                            model[key] = json!(mode);
                        }
                    }
                }
                model = layered(model, &json!({"inputModalities":facts.input_modalities}));
                let model = self.with_override(model, &mut catalog.override_errors);
                catalog.offered.push(model);
                match &entry.badge {
                    Ok(Some(badge)) => {
                        catalog.badges.insert(id.clone(), badge.clone());
                    }
                    Err(reason) => catalog
                        .problems
                        .push(format!("model {id:?} shows no badge: {reason}")),
                    _ => {}
                }
            }
            let listed = listing
                .entries
                .iter()
                .map(|entry| entry.id.as_str())
                .collect::<BTreeSet<_>>();
            for id in self.overrides.keys() {
                if !listed.contains(id.as_str()) && !known.contains_key(id) {
                    catalog.override_errors.push(format!("modelOverrides names {id:?}, which neither the listing nor built-in catalog describes"));
                }
            }
        } else {
            for model in &supported {
                let model = self.with_override(model.clone(), &mut catalog.override_errors);
                catalog.offered.push(model);
            }
        }
        catalog.resolution = catalog.offered.clone();
        for model in supported {
            if !catalog
                .offered
                .iter()
                .any(|offered| offered["id"] == model["id"])
            {
                let model = self.with_override(model, &mut catalog.override_errors);
                catalog.resolution.push(model);
            }
        }
        catalog
    }

    fn with_override(&self, model: Value, errors: &mut Vec<String>) -> Value {
        let Some(id) = model["id"].as_str() else {
            return model;
        };
        let Some(layer) = self.overrides.get(id) else {
            return model;
        };
        let candidate = layered(model.clone(), layer);
        if let Err(error) = validate_model(&self.raw, &candidate) {
            errors.push(format!("modelOverrides.{id} does not apply ({error})"));
            model
        } else {
            candidate
        }
    }

    /// Preserve resolved model capabilities in the request's validated protocol settings.
    pub fn protocol_for(&self, catalog: &Catalog) -> io::Result<super::deepseek::Config> {
        let mut raw = self.raw.clone();
        raw["models"] = json!(catalog.resolution);
        super::deepseek::Config::parse(&raw).map_err(invalid)
    }
}

fn supported() -> Value {
    super::deepseek::Config::defaults()["models"].clone()
}

fn layered(mut model: Value, layer: &Value) -> Value {
    model
        .as_object_mut()
        .expect("model object")
        .extend(layer.as_object().expect("model layer").clone());
    if !model["inputModalities"]
        .as_array()
        .is_some_and(|values| values.iter().any(|value| value == "image"))
    {
        for key in ["imagePixelBudget", "imageTargetBytes"] {
            if layer.get(key).is_none() {
                model.as_object_mut().unwrap().remove(key);
            }
        }
    }
    model
}

fn validate_model(raw: &Value, model: &Value) -> io::Result<()> {
    let mut raw = raw.clone();
    raw["models"] = json!([model]);
    super::deepseek::Config::parse(&raw)
        .map(|_| ())
        .map_err(invalid)
}

fn parse_version(value: &str) -> Option<Version> {
    Version::parse(value.strip_prefix('v').unwrap_or(value)).ok()
}

#[derive(Clone)]
pub(super) struct Catalog {
    pub offered: Vec<Value>,
    pub resolution: Vec<Value>,
    pub refusals: BTreeMap<String, Refusal>,
    pub badges: BTreeMap<String, Value>,
    pub problems: Vec<String>,
    pub override_errors: Vec<String>,
    version: String,
    product: String,
}

#[derive(Clone)]
pub(super) enum Refusal {
    Upgrade(String),
    Unsupported,
}

impl Catalog {
    pub fn decorate_entries(&self, entries: Vec<Value>) -> Vec<Value> {
        let mut entries = entries
            .into_iter()
            .filter_map(|entry| {
                entry["id"]
                    .as_str()
                    .map(|id| (id.to_owned(), entry.clone()))
            })
            .collect::<BTreeMap<_, _>>();
        self.offered
            .iter()
            .filter_map(|model| {
                let id = model["id"].as_str()?;
                let mut entry = entries.remove(id)?;
                for field in ["contextWindow", "maxTokens"] {
                    if let Some(value) = model.get(field) {
                        entry[field] = value.clone();
                    }
                }
                if let Some(badge) = self.badges.get(id) {
                    entry["badge"] = badge.clone();
                }
                Some(entry)
            })
            .collect()
    }

    pub fn refusal(&self, model: &str) -> Option<io::Error> {
        self.refusals.get(model).map(|refusal| match refusal {
            Refusal::Upgrade(required) => super::model_failure::new("CLIENT_UPGRADE_REQUIRED", format!("DeepSeek model {model:?} requires {} {required} or later; current version is {}", self.product, self.version)),
            Refusal::Unsupported => super::model_failure::new("MODEL_UNSUPPORTED", format!("DeepSeek model {model:?} is not supported by {}; current version is {}", self.product, self.version)),
        })
    }
}

#[derive(Clone)]
pub(super) struct ListingSettings {
    pub url: Url,
    pub timeout: Duration,
    pub max_age: Duration,
}

#[derive(Clone, Default)]
pub(super) struct View {
    #[cfg(test)]
    pub authenticated: bool,
    #[cfg(test)]
    pub loading: bool,
    #[cfg(test)]
    pub error: Option<String>,
    pub listing: Option<Arc<Listing>>,
}

#[derive(Clone, PartialEq)]
pub(super) struct Listing {
    pub entries: Vec<ListingEntry>,
    pub skipped: usize,
}

#[derive(Clone, PartialEq)]
pub(super) struct ListingEntry {
    pub id: String,
    pub name: Option<String>,
    pub requirement: Requirement,
    pub facts: Result<Facts, String>,
    pub badge: Result<Option<Value>, String>,
}

#[derive(Clone, PartialEq)]
pub(super) enum Requirement {
    None,
    Version(String),
    Invalid,
}

#[derive(Clone, PartialEq)]
pub(super) struct Facts {
    pub input_modalities: Vec<String>,
    pub context_window: Option<u64>,
    pub max_output_tokens: Option<u64>,
    pub system_prompt_update: Option<String>,
    pub tool_update: Option<String>,
}

pub(super) fn parse_listing(body: &Value, product: &str) -> io::Result<Listing> {
    let rows = body["data"]
        .as_array()
        .ok_or_else(|| invalid("DeepSeek model listing has no data array"))?;
    let mut seen = BTreeSet::new();
    let mut entries = Vec::new();
    for row in rows {
        let Some(id) = row["id"].as_str().filter(|id| !id.is_empty()) else {
            continue;
        };
        if !seen.insert(id.to_owned()) {
            continue;
        }
        let requirement = match row.get("client_requirements") {
            None => Requirement::None,
            Some(Value::Object(requirements)) => match requirements.get(product) {
                None => Requirement::None,
                Some(Value::Object(own)) => match own.get("min_version") {
                    None => Requirement::None,
                    Some(Value::String(version)) if !version.is_empty() => {
                        Requirement::Version(version.clone())
                    }
                    _ => Requirement::Invalid,
                },
                _ => Requirement::Invalid,
            },
            _ => Requirement::Invalid,
        };
        entries.push(ListingEntry {
            id: id.into(),
            name: row["name"]
                .as_str()
                .filter(|name| !name.is_empty())
                .map(str::to_owned),
            requirement,
            facts: facts(row),
            badge: badge(row, product),
        });
    }
    if entries.is_empty() {
        return Err(invalid("DeepSeek model listing contains no model entry"));
    }
    Ok(Listing {
        skipped: rows.len() - entries.len(),
        entries,
    })
}

fn modalities(value: Option<&Value>) -> Option<Vec<String>> {
    let Some(value) = value else {
        return Some(vec!["text".into()]);
    };
    let array = value.as_array()?;
    let mut found = Vec::new();
    for value in array {
        if let Some(value @ ("text" | "image")) = value.as_str() {
            if !found.iter().any(|existing| existing == value) {
                found.push(value.into());
            }
        }
    }
    Some(found)
}

fn capacity(value: Option<&Value>) -> Result<Option<u64>, String> {
    value
        .map(|value| {
            integer(value)
                .filter(|value| *value > 0)
                .ok_or_else(|| "declares an invalid context_window or max_output_tokens".into())
        })
        .transpose()
}

fn integer(value: &Value) -> Option<u64> {
    value
        .as_f64()
        .filter(|value| {
            value.is_finite()
                && *value >= 0.0
                && *value <= SAFE_INTEGER as f64
                && value.fract() == 0.0
        })
        .map(|value| value as u64)
}

fn facts(row: &Value) -> Result<Facts, String> {
    let messages = row["api_capabilities"]["anthropic_messages"]
        .as_object()
        .ok_or_else(|| "declares no api_capabilities.anthropic_messages".to_owned())?;
    if !modalities(row.get("output_modalities"))
        .is_some_and(|values| values.iter().any(|value| value == "text"))
    {
        return Err("declares no text output".into());
    }
    let input_modalities = modalities(row.get("input_modalities"))
        .filter(|values| !values.is_empty())
        .ok_or_else(|| "declares no supported input modality".to_owned())?;
    let mode = |key: &str, allowed: &[&str]| {
        messages
            .get(key)
            .filter(|value| !value.is_null())
            .map(|value| {
                value
                    .as_str()
                    .filter(|value| allowed.contains(value))
                    .unwrap_or("leading-only")
                    .to_owned()
            })
    };
    Ok(Facts {
        input_modalities,
        context_window: capacity(row.get("context_window"))?,
        max_output_tokens: capacity(row.get("max_output_tokens"))?,
        system_prompt_update: mode("system_prompt_update", &["in-history"]),
        tool_update: mode("tool_update", &["in-history", "addition-only"]),
    })
}

fn badge(row: &Value, product: &str) -> Result<Option<Value>, String> {
    fn object(value: Option<&Value>) -> Result<Option<&Map<String, Value>>, String> {
        match value {
            None | Some(Value::Null) => Ok(None),
            Some(Value::Object(fields)) => Ok(Some(fields)),
            _ => Err("badge metadata is not an object".into()),
        }
    }
    let Some(metadata) = object(row.get("client_metadata"))? else {
        return Ok(None);
    };
    let Some(own) = object(metadata.get(product))? else {
        return Ok(None);
    };
    let Some(badge) = object(own.get("badge"))? else {
        return Ok(None);
    };
    let text = match badge.get("text") {
        Some(Value::String(value)) => Value::String(
            badge_text(value)
                .ok_or_else(|| "badge text is unreadable or longer than 12 graphemes".to_owned())?,
        ),
        Some(Value::Object(variants)) => {
            static LANGUAGE: OnceLock<Regex> = OnceLock::new();
            let language =
                LANGUAGE.get_or_init(|| Regex::new(r"^[a-z]{2,8}(?:-[a-z0-9]{1,8})*$").unwrap());
            if !variants.contains_key("en") {
                return Err("badge translations require English".into());
            }
            let mut texts = Map::new();
            for (key, value) in variants {
                let text = value
                    .as_str()
                    .and_then(badge_text)
                    .filter(|_| language.is_match(key))
                    .ok_or_else(|| "invalid badge translation".to_owned())?;
                texts.insert(key.clone(), json!(text));
            }
            Value::Object(texts)
        }
        _ => return Err("badge text is missing".into()),
    };
    let tone = badge
        .get("tone")
        .and_then(Value::as_str)
        .filter(|tone| ["neutral", "info", "success", "warning"].contains(tone))
        .unwrap_or("neutral");
    Ok(Some(json!({"text":text,"tone":tone})))
}

fn badge_text(value: &str) -> Option<String> {
    static UNREADABLE: OnceLock<Regex> = OnceLock::new();
    static VISIBLE: OnceLock<Regex> = OnceLock::new();
    let unreadable =
        UNREADABLE.get_or_init(|| Regex::new(r"[\p{Cc}\p{Zl}\p{Zp}\p{Bidi_Control}]").unwrap());
    let visible = VISIBLE
        .get_or_init(|| Regex::new(r"[^\p{White_Space}\p{Default_Ignorable_Code_Point}]").unwrap());
    let text =
        value.trim_matches(|character: char| character.is_whitespace() || character == '\u{feff}');
    (text.graphemes(true).count() <= 12 && visible.is_match(text) && !unreadable.is_match(value))
        .then(|| text.to_owned())
}

#[derive(Clone, Eq, PartialEq)]
struct Scope {
    url: String,
    identity: String,
}

#[derive(Default)]
struct State {
    scope: Option<Scope>,
    listing: Option<Arc<Listing>>,
    settled: Option<Instant>,
    error: Option<String>,
    generation: u64,
    loading: bool,
    cancel: Option<watch::Sender<bool>>,
    automatic_epoch: u64,
    scheduled: Option<Scheduled>,
}

struct Scheduled {
    at: Instant,
    settings: ListingSettings,
}

pub(super) struct Runtime {
    state: Mutex<State>,
    changed: Arc<Notify>,
    closed: watch::Sender<bool>,
    tasks: Mutex<Vec<tokio::task::JoinHandle<()>>>,
    notify: Option<Arc<dyn Fn() + Send + Sync>>,
    automatic: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

impl Runtime {
    #[cfg(test)]
    pub fn new() -> Arc<Self> {
        Self::construct(None)
    }

    /// The notification callback must be nonblocking and must not reenter this cache.
    pub fn with_notifications(notify: impl Fn() + Send + Sync + 'static) -> Arc<Self> {
        Self::construct(Some(Arc::new(notify)))
    }

    fn construct(notify: Option<Arc<dyn Fn() + Send + Sync>>) -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(State::default()),
            changed: Arc::new(Notify::new()),
            closed: watch::channel(false).0,
            tasks: Mutex::new(Vec::new()),
            notify,
            automatic: Mutex::new(None),
        })
    }

    pub fn current(&self, settings: &ListingSettings, identity: Option<&str>) -> View {
        let state = self.state.lock().unwrap();
        if !same_scope(&state, settings, identity) {
            return View {
                #[cfg(test)]
                authenticated: identity.is_some(),
                ..View::default()
            };
        }
        state_view(&state)
    }

    pub fn invalidate(&self) {
        let mut state = self.state.lock().unwrap();
        state.automatic_epoch = state.automatic_epoch.wrapping_add(1);
        reset(&mut state, None);
        self.changed.notify_waiters();
    }

    /// Follow the latest settings only after first use; each refresh shares the normal cache load.
    pub fn follow<F, Fut>(self: &Arc<Self>, refresh: F)
    where
        F: Fn(ListingSettings) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = io::Result<Option<ListingSettings>>> + Send + 'static,
    {
        let mut automatic = self.automatic.lock().unwrap();
        if automatic.is_some() || *self.closed.borrow() {
            return;
        }
        let weak = Arc::downgrade(self);
        let changed = Arc::clone(&self.changed);
        let mut closed = self.closed.subscribe();
        *automatic = Some(tokio::spawn(async move {
            loop {
                if *closed.borrow() {
                    break;
                }
                let notified = changed.notified();
                tokio::pin!(notified);
                notified.as_mut().enable();
                let scheduled = {
                    let Some(runtime) = weak.upgrade() else { break };
                    let state = runtime.state.lock().unwrap();
                    state
                        .scheduled
                        .as_ref()
                        .map(|scheduled| (scheduled.at, state.automatic_epoch))
                };
                let Some((at, epoch)) = scheduled else {
                    tokio::select! {_ = &mut notified => continue, _ = closed.changed() => break}
                };
                tokio::select! {
                    _ = &mut notified => continue,
                    _ = closed.changed() => break,
                    _ = tokio::time::sleep_until(at.into()) => {},
                }
                let settings = {
                    let Some(runtime) = weak.upgrade() else { break };
                    let mut state = runtime.state.lock().unwrap();
                    if state.automatic_epoch != epoch
                        || state
                            .scheduled
                            .as_ref()
                            .is_none_or(|scheduled| scheduled.at > Instant::now())
                    {
                        continue;
                    }
                    state
                        .scheduled
                        .take()
                        .expect("due automatic refresh")
                        .settings
                };
                let result = tokio::select! {
                    result = refresh(settings.clone()) => result,
                    _ = closed.changed() => break,
                };
                let Some(runtime) = weak.upgrade() else { break };
                let mut state = runtime.state.lock().unwrap();
                if *runtime.closed.borrow()
                    || state.automatic_epoch != epoch
                    || state.loading
                    || state.scheduled.is_some()
                {
                    continue;
                }
                match result {
                    Ok(Some(settings)) => schedule(&mut state, &settings, Instant::now()),
                    Ok(None) => {
                        reset(&mut state, None);
                        if let Some(notify) = &runtime.notify {
                            notify();
                        }
                    }
                    Err(_) => {
                        if state.error.is_none() {
                            eprintln!("[llm-deepseek-account] model listing refresh failed; retaining the last successful listing; check listing configuration and credentials");
                        }
                        state.error = Some("model listing refresh failed".into());
                        state.settled = Some(Instant::now());
                        schedule(&mut state, &settings, Instant::now());
                    }
                }
            }
        }));
    }

    /// First access waits for one shared load; stale accesses retain the previous listing.
    /// The supplied client must disable redirects before carrying endpoint-scoped credentials.
    pub async fn view(
        self: &Arc<Self>,
        settings: ListingSettings,
        credential: Option<(String, HeaderMap)>,
        client: Client,
        mut signal: watch::Receiver<bool>,
    ) -> io::Result<View> {
        if *signal.borrow() || *self.closed.borrow() {
            return Err(cancelled());
        }
        let scope = credential.as_ref().map(|(identity, _)| Scope {
            url: settings.url.as_str().into(),
            identity: identity.clone(),
        });
        let mut first = false;
        {
            let mut state = self.state.lock().unwrap();
            if *signal.borrow() || *self.closed.borrow() {
                return Err(cancelled());
            }
            if state.scope != scope {
                let signed_out = state.scope.is_some() && scope.is_none();
                reset(&mut state, scope.clone());
                if signed_out {
                    if let Some(notify) = &self.notify {
                        notify();
                    }
                }
            }
            if let Some((_, headers)) = credential {
                first = state.settled.is_none();
                let stale = state
                    .settled
                    .is_none_or(|settled| settled.elapsed() >= settings.max_age);
                if stale && !state.loading {
                    state.scheduled = None;
                    state.generation = state.generation.wrapping_add(1);
                    state.loading = true;
                    let generation = state.generation;
                    let (cancel, stopped) = watch::channel(false);
                    state.cancel = Some(cancel);
                    let runtime = Arc::clone(self);
                    let settings = settings.clone();
                    let task = tokio::spawn(async move {
                        let result = load(&settings, headers, client, stopped).await;
                        let mut state = runtime.state.lock().unwrap();
                        if state.generation == generation && !*runtime.closed.borrow() {
                            match result {
                                Ok(listing) => {
                                    let changed = state.listing.as_deref() != Some(&listing);
                                    state.listing = Some(Arc::new(listing));
                                    state.error = None;
                                    if changed {
                                        if let Some(notify) = &runtime.notify {
                                            notify();
                                        }
                                    }
                                }
                                Err(error) => {
                                    if state.error.is_none() {
                                        eprintln!(
                                            "[llm-deepseek-account] {error}; retaining the last successful listing or built-in catalog"
                                        );
                                    }
                                    state.error = Some(error.to_string());
                                }
                            }
                            let settled = Instant::now();
                            state.settled = Some(settled);
                            state.loading = false;
                            state.cancel = None;
                            schedule(&mut state, &settings, settled);
                        }
                        runtime.changed.notify_waiters();
                    });
                    let mut tasks = self.tasks.lock().unwrap();
                    tasks.retain(|task| !task.is_finished());
                    tasks.push(task);
                }
            }
        }
        self.changed.notify_waiters();
        loop {
            let changed = self.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            {
                let state = self.state.lock().unwrap();
                if state.scope != scope {
                    return Err(cancelled());
                }
                if !first || !state.loading {
                    return Ok(state_view(&state));
                }
            }
            tokio::select! { _ = &mut changed => {}, _ = signal.changed() => return Err(cancelled()) }
        }
    }

    pub async fn close(&self) {
        self.closed.send_replace(true);
        self.invalidate();
        let automatic = self.automatic.lock().unwrap().take();
        if let Some(task) = automatic {
            let _ = task.await;
        }
        let tasks = std::mem::take(&mut *self.tasks.lock().unwrap());
        for task in tasks {
            let _ = task.await;
        }
    }
}

fn same_scope(state: &State, settings: &ListingSettings, identity: Option<&str>) -> bool {
    match (&state.scope, identity) {
        (None, None) => true,
        (Some(scope), Some(identity)) => {
            scope.url == settings.url.as_str() && scope.identity == identity
        }
        _ => false,
    }
}

fn state_view(state: &State) -> View {
    View {
        #[cfg(test)]
        authenticated: state.scope.is_some(),
        #[cfg(test)]
        loading: state.loading,
        #[cfg(test)]
        error: state.error.clone(),
        listing: state.listing.clone(),
    }
}

fn reset(state: &mut State, scope: Option<Scope>) {
    if let Some(cancel) = state.cancel.take() {
        cancel.send_replace(true);
    }
    state.scope = scope;
    state.listing = None;
    state.settled = None;
    state.error = None;
    state.loading = false;
    state.generation = state.generation.wrapping_add(1);
    state.scheduled = None;
}

fn schedule(state: &mut State, settings: &ListingSettings, now: Instant) {
    if settings.max_age.is_zero() {
        state.scheduled = None;
        return;
    }
    let age = state.settled.map_or(Duration::ZERO, |settled| {
        now.saturating_duration_since(settled)
    });
    let delay = settings
        .max_age
        .saturating_sub(age)
        .max(Duration::from_millis(1))
        .min(MAX_TIMER_DELAY);
    state.scheduled = Some(Scheduled {
        at: now + delay,
        settings: settings.clone(),
    });
}

async fn load(
    settings: &ListingSettings,
    headers: HeaderMap,
    client: Client,
    mut signal: watch::Receiver<bool>,
) -> io::Result<Listing> {
    let request = async {
        let mut response = client
            .get(settings.url.clone())
            .headers(headers)
            .header("accept", "application/json")
            .header("user-agent", super::model::USER_AGENT)
            .send()
            .await
            .map_err(|_| {
                io::Error::other("TRANSPORT: could not reach the DeepSeek account model listing")
            })?;
        if response.url() != &settings.url {
            return Err(io::Error::other(
                "TRANSPORT: model listing redirect refused",
            ));
        }
        if !response.status().is_success() {
            return Err(io::Error::other(format!(
                "HTTP_{}: DeepSeek account model listing failed",
                response.status().as_u16()
            )));
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| io::Error::other("TRANSPORT: model listing body failed"))?
        {
            if chunk.len() > MAX_LISTING_BYTES.saturating_sub(bytes.len()) {
                return Err(invalid("DeepSeek model listing exceeds its response limit"));
            }
            bytes.extend_from_slice(&chunk);
        }
        let body = serde_json::from_slice(&bytes)
            .map_err(|_| invalid("DeepSeek model listing did not answer with JSON"))?;
        parse_listing(&body, "hydra-harness")
    };
    tokio::select! {
        result = tokio::time::timeout(settings.timeout, request) => result.map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "TIMEOUT: DeepSeek account model listing deadline expired"))?,
        _ = signal.changed() => Err(cancelled()),
    }
}

fn cancelled() -> io::Error {
    io::Error::new(
        io::ErrorKind::Interrupted,
        "DeepSeek account model listing was cancelled",
    )
}
fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn account_schema_exposes_fields_for_the_profile_owned_object_wrapper() {
        let schema = Config::schema();
        assert!(schema.get("type").is_none());
        assert!(schema.get("models").is_none());
        assert!(schema.get("apiKeyEnv").is_none());
        assert_eq!(schema["modelOverrides"]["type"], "dict");
        assert_eq!(schema["modelOverrides"]["inner"]["type"], "object");
        assert!(schema["modelOverrides"]["inner"]["dict"]
            .get("id")
            .is_none());
        assert_eq!(schema["modelsTimeoutMs"]["type"], "number");
        assert_eq!(schema["enabled"]["type"], "boolean");
    }

    fn row(id: &str) -> Value {
        json!({"id":id,"api_capabilities":{"anthropic_messages":{}},"input_modalities":["text","image"],"output_modalities":["text"]})
    }

    fn view(rows: Vec<Value>) -> View {
        View {
            authenticated: true,
            listing: Some(Arc::new(
                parse_listing(&json!({"data":rows}), "hydra-harness").unwrap(),
            )),
            ..View::default()
        }
    }

    #[test]
    fn listing_modes_override_inherited_capabilities_and_reach_protocol_configuration() {
        let config = Config::parse(&json!({})).unwrap();
        for (declared, system, tools) in [
            (json!({}), Some("in-history"), Some("addition-only")),
            (
                json!({"system_prompt_update":null,"tool_update":null}),
                Some("in-history"),
                Some("addition-only"),
            ),
            (
                json!({"system_prompt_update":"leading-only","tool_update":"leading-only"}),
                None,
                None,
            ),
            (
                json!({"system_prompt_update":"in-history","tool_update":"in-history"}),
                Some("in-history"),
                Some("in-history"),
            ),
        ] {
            let mut entry = row("deepseek-flash");
            entry["api_capabilities"]["anthropic_messages"] = declared;
            let catalog = config.catalog(&view(vec![entry]), "0.1.1", "hydra-harness");
            assert_eq!(
                catalog.offered[0]
                    .get("systemPromptUpdate")
                    .and_then(Value::as_str),
                system
            );
            assert_eq!(
                catalog.offered[0].get("toolUpdate").and_then(Value::as_str),
                tools
            );
            let protocol = config.protocol_for(&catalog).unwrap();
            let resolved =
                super::super::deepseek::Config::resolve(&json!({"models":catalog.resolution}))
                    .unwrap();
            assert_eq!(
                resolved["models"][0]
                    .get("systemPromptUpdate")
                    .and_then(Value::as_str),
                system
            );
            assert_eq!(
                resolved["models"][0]
                    .get("toolUpdate")
                    .and_then(Value::as_str),
                tools
            );
            assert_eq!(protocol.models[0].id, "deepseek-flash");
        }
        for field in ["systemPromptUpdate", "toolUpdate"] {
            let mut entry = json!({});
            entry[field] = json!("leading-only");
            assert!(Config::parse(&json!({"modelOverrides":{"deepseek-flash":entry}})).is_err());
        }
        let overrides = Config::parse(&json!({"modelOverrides":{"deepseek-flash":{"systemPromptUpdate":"in-history","toolUpdate":"in-history"}}})).unwrap();
        let mut leading = row("deepseek-flash");
        leading["api_capabilities"]["anthropic_messages"] =
            json!({"system_prompt_update":"leading-only","tool_update":"leading-only"});
        let catalog = overrides.catalog(&view(vec![leading]), "0.1.1", "hydra-harness");
        assert_eq!(catalog.offered[0]["systemPromptUpdate"], "in-history");
        assert_eq!(catalog.offered[0]["toolUpdate"], "in-history");
    }

    #[test]
    fn account_settings_exclude_api_keys_and_authored_model_catalogs() {
        let defaults = Config::defaults();
        assert!(defaults.get("models").is_none());
        assert!(defaults.get("apiKeyEnv").is_none());
        assert_eq!(defaults["modelsTimeoutMs"], 5000.0);
        assert_eq!(defaults["modelsMaxAgeMs"], 600000);
        assert_eq!(defaults["enabled"], true);
        for value in [
            json!({"models":[]}),
            json!({"enabled":"false"}),
            json!({"enabled":null}),
            json!({"apiKeyEnv":"KEY"}),
            json!({"modelsTimeoutMs":0}),
            json!({"modelsMaxAgeMs":-1}),
            json!({"modelOverrides":{"":{"maxTokens":1}}}),
            json!({"modelOverrides":{"x":{"id":"y"}}}),
        ] {
            assert!(Config::parse(&value).is_err());
        }
        let disabled = Config::resolve(
            &json!({"enabled":false,"modelOverrides":{"deepseek-v4-flash":{"name":"Custom"}}}),
        )
        .unwrap();
        assert_eq!(disabled["enabled"], false);
        assert_eq!(
            disabled["modelOverrides"]["deepseek-v4-flash"]["name"],
            "Custom"
        );
        let mut restored = disabled;
        restored["enabled"] = json!(true);
        assert!(Config::parse(&restored).unwrap().enabled);
        let config = Config::parse(&json!({"modelsMaxAgeMs":0.0,"maxTokens":128,"modelOverrides":{"deepseek-v4-flash":{"inputModalities":[],"name":"Custom"}}})).unwrap();
        assert_eq!(config.max_age_ms, 0);
        assert!(config.overrides["deepseek-v4-flash"]
            .get("inputModalities")
            .is_none());
        assert_eq!(
            config
                .listing("https://example.test/anthropic/v1/messages?ignored=1")
                .unwrap()
                .url
                .as_str(),
            "https://example.test/models"
        );
    }

    #[test]
    fn offered_catalog_gates_unknown_models_and_preserves_resolution_and_capacities() {
        let config = Config::parse(&json!({"maxTokens":1000})).unwrap();
        let mut known = row("deepseek-v4-flash");
        known["context_window"] = json!(123456.0);
        known["max_output_tokens"] = json!(512);
        known["client_metadata"] = json!({"hydra-harness":{"badge":{"text":{"en":"Preview","vi":"Thử nghiệm"},"tone":"info"}}});
        let mut fresh = row("new-supported");
        fresh["client_requirements"] = json!({"hydra-harness":{"min_version":"0.1.0"}});
        let mut upgrade = row("upgrade");
        upgrade["client_requirements"] = json!({"hydra-harness":{"min_version":"99.0.0"}});
        let mut unusable = row("deepseek-v4-pro");
        unusable.as_object_mut().unwrap().remove("api_capabilities");
        let catalog = config.catalog(
            &view(vec![known, row("unknown"), fresh, upgrade, unusable]),
            "0.1.1",
            "hydra-harness",
        );
        assert_eq!(
            catalog
                .offered
                .iter()
                .map(|model| model["id"].as_str().unwrap())
                .collect::<Vec<_>>(),
            ["deepseek-v4-flash", "new-supported"]
        );
        assert!(catalog
            .resolution
            .iter()
            .any(|model| model["id"] == "deepseek-v4-pro"));
        assert_eq!(
            super::super::model_failure::facts(&catalog.refusal("upgrade").unwrap())["code"],
            "CLIENT_UPGRADE_REQUIRED"
        );
        assert_eq!(
            super::super::model_failure::facts(&catalog.refusal("unknown").unwrap())["code"],
            "MODEL_UNSUPPORTED"
        );
        let decorated = catalog.decorate_entries(vec![
            json!({"id":"deepseek-v4-pro"}),
            json!({"id":"new-supported"}),
            json!({"id":"deepseek-v4-flash"}),
        ]);
        assert_eq!(decorated[0]["contextWindow"], 123456);
        assert_eq!(decorated[0]["maxTokens"], 512);
        assert_eq!(decorated[0]["badge"]["text"]["vi"], "Thử nghiệm");
        assert_eq!(decorated[1]["id"], "new-supported");
    }

    #[test]
    fn listing_preserves_first_ids_and_filters_modalities_and_invalid_capacities() {
        let mut image = row("image");
        image["input_modalities"] = json!(["audio", "image", "text", "image"]);
        let mut invalid_capacity = row("bad");
        invalid_capacity["context_window"] = json!(0);
        let listing = parse_listing(
            &json!({"data":[image.clone(),image,{"id":42},invalid_capacity]}),
            "hydra-harness",
        )
        .unwrap();
        assert_eq!(listing.skipped, 2);
        assert_eq!(
            listing.entries[0].facts.as_ref().unwrap().input_modalities,
            ["image", "text"]
        );
        assert!(listing.entries[1].facts.is_err());
        assert!(parse_listing(&json!({"data":[]}), "hydra-harness").is_err());
    }

    #[test]
    fn invalid_badges_do_not_hide_models_and_graphemes_are_counted() {
        let config = Config::parse(&json!({})).unwrap();
        let mut entry = row("deepseek-v4-flash");
        entry["client_metadata"] = json!({"hydra-harness":{"badge":{"text":"unsafe\u{202e}text"}}});
        let catalog = config.catalog(&view(vec![entry]), "0.1.1", "hydra-harness");
        assert_eq!(catalog.offered.len(), 1);
        assert!(catalog.badges.is_empty());
        assert_eq!(catalog.problems.len(), 1);
        assert!(badge_text(&"👨‍👩‍👧‍👦".repeat(12)).is_some());
        assert!(badge_text(&"é".repeat(13)).is_none());
        assert!(badge_text("\u{200b}").is_none());
    }

    #[test]
    fn overrides_keep_declared_modes_and_incompatible_listing_overrides_report_errors() {
        let config = Config::parse(&json!({"modelOverrides":{"deepseek-flash":{"imagePixelBudget":262144,"toolUpdate":"addition-only"}}})).unwrap();
        let mut entry = row("deepseek-flash");
        entry["input_modalities"] = json!(["text"]);
        let catalog = config.catalog(&view(vec![entry]), "0.1.1", "hydra-harness");
        assert_eq!(catalog.override_errors.len(), 1);
        assert!(catalog.offered[0].get("imagePixelBudget").is_none());
        let catalog = config.catalog(&View::default(), "0.1.1", "hydra-harness");
        assert_eq!(
            catalog
                .offered
                .iter()
                .find(|model| model["id"] == "deepseek-flash")
                .unwrap()["toolUpdate"],
            "addition-only"
        );
        assert!(config.protocol_for(&catalog).is_ok());
    }

    #[test]
    fn automatic_age_is_measured_from_settlement_and_zero_disables_it() {
        let now = Instant::now();
        let mut settings = Config::parse(&json!({}))
            .unwrap()
            .listing("https://example.test")
            .unwrap();
        settings.max_age = Duration::from_millis(100);
        let mut state = State {
            settled: Some(now - Duration::from_millis(40)),
            ..State::default()
        };
        schedule(&mut state, &settings, now);
        assert_eq!(
            state.scheduled.as_ref().unwrap().at,
            now + Duration::from_millis(60)
        );
        settings.max_age = Duration::from_millis(SAFE_INTEGER);
        schedule(&mut state, &settings, now);
        assert_eq!(state.scheduled.as_ref().unwrap().at, now + MAX_TIMER_DELAY);
        settings.max_age = Duration::ZERO;
        schedule(&mut state, &settings, now);
        assert!(state.scheduled.is_none());
    }

    #[tokio::test]
    async fn automatic_follow_waits_for_first_use_and_applies_latest_timing() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let runtime = Runtime::new();
        let calls = Arc::new(AtomicUsize::new(0));
        let called = Arc::new(Notify::new());
        let seen = Arc::clone(&calls);
        let ready = Arc::clone(&called);
        runtime.follow(move |mut settings| {
            seen.fetch_add(1, Ordering::SeqCst);
            ready.notify_one();
            async move {
                settings.max_age = Duration::ZERO;
                Ok(Some(settings))
            }
        });
        tokio::time::sleep(Duration::from_millis(5)).await;
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        let mut settings = Config::parse(&json!({}))
            .unwrap()
            .listing("https://example.test")
            .unwrap();
        settings.max_age = Duration::from_millis(5);
        {
            let mut state = runtime.state.lock().unwrap();
            state.settled = Some(Instant::now());
            schedule(&mut state, &settings, Instant::now());
        }
        runtime.changed.notify_waiters();
        tokio::time::timeout(Duration::from_secs(1), called.notified())
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert!(runtime.state.lock().unwrap().scheduled.is_none());
        runtime.close().await;
    }

    #[tokio::test]
    async fn invalidating_an_automatic_lookup_prevents_its_old_schedule_from_returning() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let runtime = Runtime::new();
        let calls = Arc::new(AtomicUsize::new(0));
        let started = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let seen = Arc::clone(&calls);
        let ready = Arc::clone(&started);
        let gate = Arc::clone(&release);
        runtime.follow(move |settings| {
            seen.fetch_add(1, Ordering::SeqCst);
            ready.notify_one();
            let gate = Arc::clone(&gate);
            async move {
                gate.notified().await;
                Ok(Some(settings))
            }
        });
        let mut settings = Config::parse(&json!({}))
            .unwrap()
            .listing("https://example.test")
            .unwrap();
        settings.max_age = Duration::from_millis(2);
        {
            let mut state = runtime.state.lock().unwrap();
            schedule(&mut state, &settings, Instant::now());
        }
        runtime.changed.notify_waiters();
        tokio::time::timeout(Duration::from_secs(1), started.notified())
            .await
            .unwrap();
        runtime.invalidate();
        release.notify_one();
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert!(runtime.state.lock().unwrap().scheduled.is_none());
        runtime.close().await;
    }

    #[tokio::test]
    async fn close_cancels_and_joins_an_automatic_lookup() {
        let runtime = Runtime::new();
        let started = Arc::new(Notify::new());
        let ready = Arc::clone(&started);
        runtime.follow(move |_| {
            ready.notify_one();
            std::future::pending()
        });
        let mut settings = Config::parse(&json!({}))
            .unwrap()
            .listing("https://example.test")
            .unwrap();
        settings.max_age = Duration::from_millis(1);
        {
            let mut state = runtime.state.lock().unwrap();
            schedule(&mut state, &settings, Instant::now());
        }
        runtime.changed.notify_waiters();
        tokio::time::timeout(Duration::from_secs(1), started.notified())
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(1), runtime.close())
            .await
            .unwrap();
        assert!(runtime.automatic.lock().unwrap().is_none());
    }

    #[tokio::test]
    async fn cached_views_do_not_cross_credentials_or_origins_and_closed_caches_refuse_work() {
        let runtime = Runtime::new();
        let config = Config::parse(&json!({})).unwrap();
        let settings = config.listing("https://example.test/anthropic").unwrap();
        {
            let mut state = runtime.state.lock().unwrap();
            state.scope = Some(Scope {
                url: settings.url.as_str().into(),
                identity: "credential-a".into(),
            });
            state.listing = view(vec![row("deepseek-v4-flash")]).listing;
            state.error = Some("previous refresh failed".into());
        }
        let cached = runtime.current(&settings, Some("credential-a"));
        assert!(cached.authenticated && !cached.loading && cached.listing.is_some());
        assert!(runtime
            .current(&settings, Some("credential-a"))
            .error
            .is_some());
        assert!(runtime
            .current(&settings, Some("credential-b"))
            .listing
            .is_none());
        assert!(runtime.current(&settings, None).listing.is_none());
        assert!(runtime
            .current(
                &config.listing("https://other.test").unwrap(),
                Some("credential-a")
            )
            .listing
            .is_none());
        runtime.close().await;
        let (_sender, signal) = watch::channel(false);
        assert!(runtime
            .view(settings, None, Client::new(), signal)
            .await
            .is_err());
    }
}

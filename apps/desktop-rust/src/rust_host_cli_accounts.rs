//! Host-owned connector accounts backed by local vendor executables.

use reqwest::Url;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, Weak},
    time::Duration,
};
use tokio::{sync::watch, task::JoinHandle};
use uuid::Uuid;

use super::{
    cli_account_config::{
        is_executable, wecom_executable, Account, Config, Operation, ResultMode, FEISHU_ID,
        FEISHU_PACKAGE, WECOM_ID, WECOM_PACKAGE,
    },
    cli_account_executor::{self, CommandResult},
    feishu_account::{self, Kind as FeishuOperation},
    feishu_install::Installer,
    wecom_account::{self, Kind as WeComOperation},
    wecom_guides::Guides,
};

const USER_TIMEOUT: Duration = Duration::from_secs(600);

#[derive(Clone, Copy)]
pub(super) enum Method {
    List,
    Start,
    Cancel,
}

impl Method {
    pub const fn name(self) -> &'static str {
        match self {
            Self::List => "connectorAccounts/list",
            Self::Start => "connectorAccounts/start",
            Self::Cancel => "connectorAccounts/cancel",
        }
    }
}

#[derive(Default, Deserialize, Serialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
enum AccountState {
    #[default]
    Unchecked,
    Connected,
    Disconnected,
    NotInstalled,
    Unconfigured,
    SignedOut,
    Unverified,
}

#[derive(Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
enum Phase {
    Running,
    Cancelling,
}

#[derive(Serialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
enum Stage {
    Preparing,
    Authorizing,
    Checking,
    Configuring,
    Verifying,
    SigningOut,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ActiveView {
    id: Uuid,
    operation: String,
    phase: Phase,
    cancellable: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    stage: Option<Stage>,
    #[serde(skip_serializing_if = "Option::is_none")]
    authorization_url: Option<String>,
}

struct Active {
    view: ActiveView,
    cancel: watch::Sender<bool>,
    task: JoinHandle<()>,
}

#[derive(Serialize)]
#[serde(rename_all = "kebab-case")]
enum Status {
    Succeeded,
    Failed,
    Cancelled,
}

#[derive(Serialize)]
struct Outcome {
    operation: String,
    status: Status,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<Failure>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Failure {
    code: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    exit_code: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    command: Option<&'static str>,
    #[serde(skip)]
    observed: Option<Observation>,
}

impl Failure {
    fn new(code: &'static str, exit_code: Option<i32>) -> Self {
        Self {
            code,
            exit_code,
            command: None,
            observed: None,
        }
    }
}

#[derive(Default)]
struct Observation {
    state: AccountState,
    bot_id: Option<String>,
    app_id: Option<String>,
    user_name: Option<String>,
}

impl From<wecom_account::State> for Observation {
    fn from(state: wecom_account::State) -> Self {
        Self {
            state: if state.connected {
                AccountState::Connected
            } else {
                AccountState::Disconnected
            },
            bot_id: state.bot_id,
            ..Self::default()
        }
    }
}

impl From<AccountState> for Observation {
    fn from(state: AccountState) -> Self {
        Self {
            state,
            ..Self::default()
        }
    }
}

impl From<feishu_account::State> for Observation {
    fn from(state: feishu_account::State) -> Self {
        use feishu_account::State;
        let (state, app_id, user_name) = match state {
            State::Unconfigured => (AccountState::Unconfigured, None, None),
            State::SignedOut { app_id } => (AccountState::SignedOut, Some(app_id), None),
            State::Unverified { app_id } => (AccountState::Unverified, Some(app_id), None),
            State::Connected { app_id, user_name } => {
                (AccountState::Connected, Some(app_id), user_name)
            }
        };
        Self {
            state,
            app_id,
            user_name,
            ..Self::default()
        }
    }
}

#[derive(Clone)]
pub(super) enum Adapter {
    Declared,
    WeCom(Arc<Guides>),
    Feishu(Arc<Installer>),
}

impl Adapter {
    pub fn ready(&self) -> bool {
        match self {
            Self::Declared => true,
            Self::WeCom(guides) => guides.ready().is_some(),
            Self::Feishu(installer) => installer.ready(),
        }
    }
}

enum Run {
    Declared(Operation),
    WeCom(WeComOperation, Arc<Guides>),
    Feishu(FeishuOperation, Arc<Installer>),
}

struct Entry {
    definition: Arc<Account>,
    observation: Observation,
    adapter: Adapter,
    active: Option<Active>,
    last: Option<Outcome>,
}

impl Entry {
    fn new(definition: Account, adapter: Adapter) -> Self {
        Self {
            definition: Arc::new(definition),
            observation: Observation::default(),
            adapter,
            active: None,
            last: None,
        }
    }

    fn selected(&self, id: &str) -> Option<Run> {
        match (&self.adapter, id) {
            (Adapter::WeCom(guides), "check") => {
                Some(Run::WeCom(WeComOperation::Check, Arc::clone(guides)))
            }
            (Adapter::WeCom(guides), "connect") => {
                Some(Run::WeCom(WeComOperation::Connect, Arc::clone(guides)))
            }
            (Adapter::WeCom(_), _) => None,
            (Adapter::Feishu(installer), id) => {
                let kind = match id {
                    "check" => FeishuOperation::Check,
                    "link-app" => FeishuOperation::LinkApp,
                    "sign-in" => FeishuOperation::SignIn,
                    "sign-out" => FeishuOperation::SignOut,
                    _ => return None,
                };
                Some(Run::Feishu(kind, Arc::clone(installer)))
            }
            (Adapter::Declared, id) => self
                .definition
                .operations
                .get(id)
                .cloned()
                .map(Run::Declared),
        }
    }

    fn observe(&mut self, observation: Observation) {
        self.observation = observation;
    }

    fn view(&self) -> Value {
        let definition = &self.definition;
        let state = self.observation.state;
        let operations: Vec<_> = match &self.adapter {
            Adapter::WeCom(_) => {
                let mut operations = vec![json!({"id":"check","label":"Check status"})];
                match state {
                    AccountState::Disconnected => {
                        operations.push(json!({"id":"connect","label":"Connect WeCom"}))
                    }
                    AccountState::Connected => operations.push(
                        json!({"id":"connect","label":"Replace bot","confirmation":"replace-bot"}),
                    ),
                    _ => (),
                }
                operations
            }
            Adapter::Feishu(_) => {
                let mut operations = vec![json!({"id":"check","label":"Check status"})];
                if state == AccountState::Unconfigured {
                    operations.push(json!({"id":"link-app","label":"Link app"}));
                }
                if self.observation.app_id.is_some() {
                    operations.push(
                        json!({"id":"link-app","label":"Replace app","confirmation":"replace-app"}),
                    );
                }
                match state {
                    AccountState::SignedOut => {
                        operations.push(json!({"id":"sign-in","label":"Sign in"}))
                    }
                    AccountState::Connected => operations.push(
                        json!({"id":"sign-out","label":"Sign out","confirmation":"sign-out"}),
                    ),
                    _ => (),
                }
                operations
            }
            Adapter::Declared => definition
                .operations
                .iter()
                .map(|(id, operation)| json!({"id":id,"label":operation.label}))
                .collect(),
        };
        let mut value = json!({
            "id":definition.id,"packageName":definition.package_name,
            "title":definition.title,"hint":definition.hint,
            "state":state,"operations":operations,
        });
        if let Some(active) = &self.active {
            value["active"] = json!(active.view);
        }
        for (field, entry) in [
            ("botId", &self.observation.bot_id),
            ("appId", &self.observation.app_id),
            ("userName", &self.observation.user_name),
        ] {
            if let Some(entry) = entry {
                value[field] = json!(entry);
            }
        }
        if let Some(last) = &self.last {
            value["lastOutcome"] = json!(last);
        }
        value
    }
}

#[derive(Default)]
struct Catalog {
    closed: bool,
    entries: BTreeMap<String, Entry>,
}

impl Catalog {
    fn view(&self) -> Value {
        let accounts: Vec<_> = self.entries.values().map(Entry::view).collect();
        json!({"ok":true,"value":{"accounts":accounts}})
    }
}

/// One registry is shared by every Agent and permission preset in the Host.
pub(super) struct Registry {
    cwd: PathBuf,
    command_timeout: Duration,
    catalog: Mutex<Catalog>,
    prepare: Mutex<Vec<(watch::Sender<bool>, JoinHandle<()>)>>,
    account_changes: watch::Sender<()>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Start {
    id: String,
    operation: String,
    #[serde(default)]
    confirmed: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Cancel {
    id: String,
    operation_id: Uuid,
}

fn problem(code: &'static str, message: &'static str) -> Value {
    json!({"ok":false,"error":{"code":code,"message":message,"details":{}}})
}

pub(super) fn unavailable() -> Value {
    problem("feature-unavailable", "Connector accounts are unavailable.")
}

impl Registry {
    pub fn open(
        config: Config,
        cwd: PathBuf,
        account_changes: watch::Sender<()>,
    ) -> io::Result<Arc<Self>> {
        let mut entries: BTreeMap<_, _> = config
            .accounts
            .into_iter()
            .map(|(id, definition)| (id, Entry::new(definition, Adapter::Declared)))
            .collect();
        if let Some(wecom) = config.wecom {
            let bin = wecom
                .bin_dir
                .unwrap_or_else(|| cwd.join("connectors/wecom/bin"));
            let executable = wecom_executable(&bin);
            if !is_executable(&executable) {
                return Err(io::Error::other(
                    "WeCom requires an executable wecom-cli in its configured binDir.",
                ));
            }
            let guides = Arc::new(Guides::open(&cwd, wecom.skills_dir.as_deref())?);
            let definition = Account {
                id: WECOM_ID.into(),
                package_name: WECOM_PACKAGE.into(),
                title: "WeCom".into(),
                hint: "Connect the bot shared with your local WeCom CLI.".into(),
                program: "wecom-cli".into(),
                executable,
                scripts: true,
                authorization_hosts: ["work.weixin.qq.com".into()].into(),
                operations: BTreeMap::new(),
            };
            entries.insert(
                WECOM_ID.into(),
                Entry::new(definition, Adapter::WeCom(guides)),
            );
        }
        if let Some(feishu) = config.feishu {
            let installer = Arc::new(Installer::open(&cwd, feishu.bin_dir.as_deref())?);
            let definition = Account {
                id: FEISHU_ID.into(),
                package_name: FEISHU_PACKAGE.into(),
                title: "Feishu".into(),
                hint: "Link an application and manage the account shared with your local Lark CLI."
                    .into(),
                program: "lark-cli".into(),
                executable: installer.executable().to_owned(),
                scripts: false,
                authorization_hosts: ["feishu.cn".into(), "larksuite.com".into()].into(),
                operations: BTreeMap::new(),
            };
            entries.insert(
                FEISHU_ID.into(),
                Entry::new(definition, Adapter::Feishu(installer)),
            );
        }
        let prepare = entries
            .values()
            .filter(|entry| !entry.adapter.ready())
            .map(|entry| {
                let name = entry.definition.id.clone();
                let adapter = entry.adapter.clone();
                let (cancel, mut receiver) = watch::channel(false);
                let account_changes = account_changes.clone();
                let task = tokio::spawn(async move {
                    match prepare_adapter(&adapter, &mut receiver).await {
                        Ok(()) => { account_changes.send_replace(()); }
                        Err(code) if code != "cancelled" => {
                            eprintln!("hydra: {name} connector preparation failed ({code})");
                        }
                        Err(_) => {}
                    }
                });
                (cancel, task)
            })
            .collect();
        Ok(Arc::new(Self {
            cwd,
            command_timeout: Duration::from_millis(config.command_timeout_ms),
            catalog: Mutex::new(Catalog {
                closed: false,
                entries,
            }),
            prepare: Mutex::new(prepare),
            account_changes,
        }))
    }

    /// Elect the operation before spawning it. Invalid requests cannot supply executable data.
    pub fn rpc(self: &Arc<Self>, method: Method, payload: &Value) -> Value {
        let mut catalog = self.catalog.lock().unwrap();
        if catalog.closed {
            return unavailable();
        }
        match method {
            Method::List if payload.as_object().is_some_and(|object| object.is_empty()) => (),
            Method::List => {
                return problem("bad-request", "Expected an empty account list request.")
            }
            Method::Start => {
                let Ok(request) = serde_json::from_value::<Start>(payload.clone()) else {
                    return problem("bad-request", "Expected a connector and operation ID.");
                };
                let Some(entry) = catalog.entries.get_mut(&request.id) else {
                    return problem(
                        "connector-account-not-found",
                        "Connector account was not found.",
                    );
                };
                let Some(operation) = entry.selected(&request.operation) else {
                    return problem("operation-not-found", "Connector operation was not found.");
                };
                if entry.active.is_some() {
                    return problem(
                        "operation-busy",
                        "This connector already has an active operation.",
                    );
                }
                if matches!(&operation, Run::WeCom(WeComOperation::Connect, _)) {
                    match entry.observation.state {
                        AccountState::Unchecked => {
                            return problem("check-required", "Check WeCom before connecting.")
                        }
                        AccountState::Connected if !request.confirmed => {
                            return problem(
                                "confirmation-required",
                                "Confirm replacing the connected WeCom bot.",
                            )
                        }
                        _ => (),
                    }
                }
                if let Run::Feishu(kind, _) = &operation {
                    let state = entry.observation.state;
                    match kind {
                        FeishuOperation::Check => (),
                        _ if matches!(
                            state,
                            AccountState::Unchecked | AccountState::NotInstalled
                        ) =>
                        {
                            return problem(
                                "check-required",
                                "Check Feishu before managing its account.",
                            );
                        }
                        FeishuOperation::LinkApp
                            if entry.observation.app_id.is_some() && !request.confirmed =>
                        {
                            return problem(
                                "confirmation-required",
                                "Confirm replacing the linked Feishu application.",
                            );
                        }
                        FeishuOperation::SignIn if state != AccountState::SignedOut => {
                            return problem("operation-unavailable", "Feishu sign-in requires a linked application and a signed-out user.");
                        }
                        FeishuOperation::SignOut if state != AccountState::Connected => {
                            return problem(
                                "operation-unavailable",
                                "Feishu sign-out requires a connected user.",
                            );
                        }
                        FeishuOperation::SignOut if !request.confirmed => {
                            return problem(
                                "confirmation-required",
                                "Confirm signing out of Feishu.",
                            );
                        }
                        _ => (),
                    }
                }
                let id = Uuid::new_v4();
                let (cancel, receiver) = watch::channel(false);
                let definition = Arc::clone(&entry.definition);
                let registry = Arc::downgrade(self);
                let (cancellable, stage) = match &operation {
                    Run::Declared(operation) => (operation.cancellable, None),
                    Run::WeCom(_, _) | Run::Feishu(_, _) => (true, Some(Stage::Preparing)),
                };
                let timeout = self.command_timeout;
                let cwd = self.cwd.clone();
                let task = tokio::spawn(async move {
                    let result = execute(
                        operation,
                        &definition,
                        &cwd,
                        timeout,
                        receiver,
                        &registry,
                        id,
                    )
                    .await;
                    if let Some(registry) = registry.upgrade() {
                        registry.finish(&definition.id, id, result);
                    }
                });
                entry.active = Some(Active {
                    view: ActiveView {
                        id,
                        operation: request.operation,
                        phase: Phase::Running,
                        cancellable,
                        stage,
                        authorization_url: None,
                    },
                    cancel,
                    task,
                });
                self.account_changes.send_replace(());
            }
            Method::Cancel => {
                let Ok(request) = serde_json::from_value::<Cancel>(payload.clone()) else {
                    return problem(
                        "bad-request",
                        "Expected a connector and active operation ID.",
                    );
                };
                let Some(entry) = catalog.entries.get_mut(&request.id) else {
                    return problem(
                        "connector-account-not-found",
                        "Connector account was not found.",
                    );
                };
                let Some(active) = entry
                    .active
                    .as_mut()
                    .filter(|active| active.view.id == request.operation_id)
                else {
                    return problem(
                        "operation-not-active",
                        "This connector operation has ended.",
                    );
                };
                if !active.view.cancellable {
                    return problem(
                        "operation-not-cancellable",
                        "This connector operation cannot be cancelled.",
                    );
                }
                active.view.phase = Phase::Cancelling;
                active.view.authorization_url = None;
                active.cancel.send_replace(true);
                self.account_changes.send_replace(());
            }
        }
        catalog.view()
    }

    fn offer(&self, account: &str, id: Uuid, url: String) -> bool {
        let mut catalog = self.catalog.lock().unwrap();
        let Some(active) = catalog
            .entries
            .get_mut(account)
            .and_then(|entry| entry.active.as_mut())
            .filter(|active| {
                active.view.id == id
                    && active.view.phase == Phase::Running
                    && matches!(
                        active.view.stage,
                        None | Some(Stage::Authorizing | Stage::Configuring)
                    )
            })
        else {
            return false;
        };
        active.view.authorization_url = Some(url);
        self.account_changes.send_replace(());
        true
    }

    fn stage(&self, account: &str, id: Uuid, stage: Stage) {
        let mut catalog = self.catalog.lock().unwrap();
        let Some(active) = catalog
            .entries
            .get_mut(account)
            .and_then(|entry| entry.active.as_mut())
            .filter(|active| active.view.id == id && active.view.phase == Phase::Running)
        else {
            return;
        };
        active.view.stage = Some(stage);
        active.view.cancellable = matches!(
            stage,
            Stage::Preparing | Stage::Configuring | Stage::Authorizing
        );
        active.view.authorization_url = None;
        self.account_changes.send_replace(());
    }

    fn finish(&self, account: &str, id: Uuid, result: Result<Option<Observation>, Failure>) {
        let mut catalog = self.catalog.lock().unwrap();
        let Some(entry) = catalog.entries.get_mut(account) else {
            return;
        };
        if entry
            .active
            .as_ref()
            .is_none_or(|active| active.view.id != id)
        {
            return;
        }
        let active = entry.active.take().unwrap();
        let (status, error) = match result {
            _ if active.view.phase == Phase::Cancelling => (Status::Cancelled, None),
            Ok(state) => {
                if let Some(state) = state {
                    entry.observe(state);
                }
                (Status::Succeeded, None)
            }
            Err(error) if error.code == "cancelled" => (Status::Cancelled, None),
            Err(mut error) => {
                if let Some(state) = error.observed.take() {
                    entry.observe(state);
                }
                (Status::Failed, Some(error))
            }
        };
        entry.last = Some(Outcome {
            operation: active.view.operation,
            status,
            error,
        });
        self.account_changes.send_replace(());
    }

    /// Read trusted definitions before checking installations off the async reactor.
    pub fn definitions(&self) -> Vec<(Arc<Account>, Adapter)> {
        self.catalog
            .lock()
            .unwrap()
            .entries
            .values()
            .map(|entry| (Arc::clone(&entry.definition), entry.adapter.clone()))
            .collect()
    }

    pub fn wecom_guides(&self) -> Option<Arc<Guides>> {
        self.catalog
            .lock()
            .unwrap()
            .entries
            .get(WECOM_ID)
            .and_then(|entry| match &entry.adapter {
                Adapter::WeCom(guides) => Some(Arc::clone(guides)),
                _ => None,
            })
    }

    pub fn feishu_installer(&self) -> Option<Arc<Installer>> {
        self.catalog
            .lock()
            .unwrap()
            .entries
            .get(FEISHU_ID)
            .and_then(|entry| match &entry.adapter {
                Adapter::Feishu(installer) => Some(Arc::clone(installer)),
                _ => None,
            })
    }

    /// Withdraw registrations, interrupt operations and wait for owned process trees to stop.
    pub async fn shutdown(&self) {
        let preparing = std::mem::take(&mut *self.prepare.lock().unwrap());
        for (cancel, _) in &preparing {
            cancel.send_replace(true);
        }
        let entries = {
            let mut catalog = self.catalog.lock().unwrap();
            catalog.closed = true;
            std::mem::take(&mut catalog.entries)
        };
        let active: Vec<_> = entries
            .into_values()
            .filter_map(|entry| entry.active)
            .collect();
        for operation in &active {
            operation.cancel.send_replace(true);
        }
        for operation in active {
            let _ = operation.task.await;
        }
        for (_, task) in preparing {
            let _ = task.await;
        }
    }
}

async fn prepare_adapter(
    adapter: &Adapter,
    cancel: &mut watch::Receiver<bool>,
) -> Result<(), &'static str> {
    match adapter {
        Adapter::Declared => Ok(()),
        Adapter::WeCom(guides) => guides.ensure(cancel).await.map(|_| ()),
        Adapter::Feishu(installer) => installer.ensure(cancel).await,
    }
}

async fn execute(
    operation: Run,
    definition: &Account,
    cwd: &Path,
    timeout: Duration,
    mut cancel: watch::Receiver<bool>,
    registry: &Weak<Registry>,
    id: Uuid,
) -> Result<Option<Observation>, Failure> {
    let offer = |line: &str| {
        authorization_url(line, definition).is_some_and(|url| {
            registry
                .upgrade()
                .is_some_and(|registry| registry.offer(&definition.id, id, url))
        })
    };
    match operation {
        Run::Declared(operation) => cli_account_executor::run(
            &definition.executable,
            &operation.args,
            cwd,
            if operation.wait_for_user {
                USER_TIMEOUT
            } else {
                timeout
            },
            &mut cancel,
            |line| {
                if operation.wait_for_user {
                    offer(line);
                }
            },
        )
        .await
        .map_err(|error| Failure::new(error.code, error.exit_code))
        .and_then(|result| result_state(&operation.result, result))
        .map(|state| state.map(Observation::from)),
        Run::WeCom(kind, guides) => {
            guides
                .ensure(&mut cancel)
                .await
                .map_err(|code| Failure::new(code, None))?;
            let stage = |phase| {
                if let Some(registry) = registry.upgrade() {
                    let phase = match phase {
                        wecom_account::Stage::Authorizing => Stage::Authorizing,
                        wecom_account::Stage::Checking => Stage::Checking,
                    };
                    registry.stage(&definition.id, id, phase);
                }
            };
            wecom_account::perform(
                kind,
                &definition.executable,
                cwd,
                timeout,
                &mut cancel,
                stage,
                |line| {
                    offer(line);
                },
            )
            .await
            .map(|state| Some(state.into()))
            .map_err(|failure| Failure {
                code: failure.code,
                exit_code: failure.exit_code,
                command: Some(failure.command),
                observed: failure.state.map(Observation::from),
            })
        }
        Run::Feishu(kind, installer) => {
            installer
                .ensure(&mut cancel)
                .await
                .map_err(|code| Failure {
                    code,
                    exit_code: None,
                    command: None,
                    observed: (code != "cancelled").then(|| AccountState::NotInstalled.into()),
                })?;
            let stage = |phase| {
                if let Some(registry) = registry.upgrade() {
                    let phase = match phase {
                        feishu_account::Stage::Configuring => Stage::Configuring,
                        feishu_account::Stage::Authorizing => Stage::Authorizing,
                        feishu_account::Stage::Verifying => Stage::Verifying,
                        feishu_account::Stage::SigningOut => Stage::SigningOut,
                        feishu_account::Stage::Checking => Stage::Checking,
                    };
                    registry.stage(&definition.id, id, phase);
                }
            };
            feishu_account::perform(
                kind,
                &definition.executable,
                cwd,
                timeout,
                &mut cancel,
                stage,
                offer,
            )
            .await
            .map(|state| Some(state.into()))
            .map_err(|error| Failure {
                code: error.code,
                command: Some(error.command),
                exit_code: error.exit_code,
                observed: error.state.map(Observation::from),
            })
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Offer {
    authorization_url: String,
}

fn authorization_url(line: &str, definition: &Account) -> Option<String> {
    let line = line.trim();
    let offered = match serde_json::from_str::<Offer>(line) {
        Ok(offer) => offer.authorization_url,
        Err(_) if line.starts_with("https://") => line.to_owned(),
        Err(_) => return None,
    };
    if offered.len() > 4096
        || offered
            .chars()
            .any(|char| char.is_control() || char.is_whitespace())
    {
        return None;
    }
    let url = Url::parse(&offered).ok()?;
    let host = url.domain()?;
    if url.scheme() != "https"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
        || offered
            .split_once("://")?
            .1
            .split(['/', '?', '#'])
            .next()?
            .contains('@')
    {
        return None;
    }
    definition
        .authorization_hosts
        .iter()
        .any(|allowed| {
            host == allowed
                || host
                    .strip_suffix(allowed)
                    .is_some_and(|prefix| prefix.ends_with('.'))
        })
        .then(|| url.into())
}

#[derive(Deserialize)]
struct StateReport {
    state: AccountState,
}

fn result_state(mode: &ResultMode, result: CommandResult) -> Result<Option<AccountState>, Failure> {
    let exit_code = result.exit_code;
    if let ResultMode::CheckExitCodes {
        connected,
        disconnected,
    } = mode
    {
        if exit_code == Some(*connected) {
            return Ok(Some(AccountState::Connected));
        }
        if exit_code == Some(*disconnected) {
            return Ok(Some(AccountState::Disconnected));
        }
    }
    if exit_code != Some(0) {
        return Err(Failure::new("command-failed", exit_code));
    }
    match mode {
        ResultMode::Unchanged => Ok(None),
        ResultMode::CheckExitCodes { .. } => Err(Failure::new("command-failed", exit_code)),
        ResultMode::Json => result
            .stdout
            .lines()
            .rev()
            .find_map(|line| serde_json::from_str::<StateReport>(line).ok())
            .and_then(|report| match report.state {
                state @ (AccountState::Connected | AccountState::Disconnected) => Some(state),
                _ => None,
            })
            .map(Some)
            .ok_or(Failure::new("invalid-account-result", exit_code)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn account() -> Account {
        Account {
            id: "fixture".into(),
            package_name: "@example/fixture".into(),
            title: "Fixture".into(),
            hint: "Fixture account".into(),
            program: "fixture".into(),
            executable: PathBuf::new(),
            scripts: false,
            authorization_hosts: ["example.test".into()].into(),
            operations: BTreeMap::new(),
        }
    }

    #[test]
    fn only_https_links_from_the_allowed_domain_and_subdomains_are_offered() {
        let account = account();
        let expected = "https://login.example.test/connect?challenge=one";
        assert_eq!(
            authorization_url(expected, &account).as_deref(),
            Some(expected)
        );
        let json = json!({"authorizationUrl":expected, "raw":"discard"});
        assert_eq!(
            authorization_url(&json.to_string(), &account).as_deref(),
            Some(expected)
        );
        for invalid in [
            "http://example.test/",
            "https://other-example.test/",
            "https://example.test.evil.test/",
            "https://example.test@evil.test/",
            "https://@example.test/",
            "https://user:pass@example.test/",
            "https://example.test:8443/",
            "https://example.test\\@evil.test/",
            "https://example.test./",
            "https://example.test/path\nhttps://example.test/",
            "https://example.test/has space",
        ] {
            assert!(authorization_url(invalid, &account).is_none(), "{invalid}");
        }
    }

    #[test]
    fn results_expose_only_named_account_states_and_safe_failure_fields() {
        let result = |stdout: &str, exit_code| CommandResult {
            stdout: stdout.into(),
            stderr: String::new(),
            exit_code,
        };
        let check = ResultMode::CheckExitCodes {
            connected: 0,
            disconnected: 1,
        };
        assert!(matches!(
            result_state(&check, result("private", Some(1))),
            Ok(Some(AccountState::Disconnected))
        ));
        assert!(matches!(
            result_state(
                &ResultMode::Json,
                result("private\n{\"state\":\"connected\"}", Some(0))
            ),
            Ok(Some(AccountState::Connected))
        ));
        let failure = result_state(&ResultMode::Json, result("secret token", Some(0)))
            .err()
            .unwrap();
        assert_eq!(
            json!(failure),
            json!({"code":"invalid-account-result","exitCode":0})
        );
    }
}

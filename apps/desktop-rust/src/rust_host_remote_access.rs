//! Host-owned authorization for Remote calls and per-principal access projections.
//!
//! Credential issuers fix a principal when creating its Peer. Gateway callers pass
//! validated arguments and every resolved resource before activating a receiver.
//! Policy providers are trusted Rust effects; their callbacks never run under a
//! registry lock. Business streams remain responsible for cancellation and item
//! filtering after admission. Dropping a registration withdraws its policy.

use serde::Serialize;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::{Arc, Mutex, Weak};
use tokio::sync::watch;

pub(super) const FOLLOW_ACTION: &str = "remoteAccess/follow";

/// Credential-free identity assigned by a trusted Host issuer, never a wire field.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Principal(Identity);

#[derive(Clone, Debug, PartialEq, Eq)]
enum Identity {
    Owner,
    Delegated { kind: String, subject: String },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct InvalidInput;

impl Principal {
    pub fn owner() -> Self {
        Self(Identity::Owner)
    }

    /// Preserve the issuer's subject exactly; no normalization merges identities.
    pub fn delegated(kind: &str, subject: &str) -> Result<Self, InvalidInput> {
        if !name(kind) || kind == "owner" || !identity(subject) {
            return Err(InvalidInput);
        }
        Ok(Self(Identity::Delegated {
            kind: kind.to_owned(),
            subject: subject.to_owned(),
        }))
    }

    pub fn is_owner(&self) -> bool {
        matches!(self.0, Identity::Owner)
    }

    pub fn kind(&self) -> &str {
        match &self.0 {
            Identity::Owner => "owner",
            Identity::Delegated { kind, .. } => kind,
        }
    }

    pub fn subject(&self) -> Option<&str> {
        match &self.0 {
            Identity::Owner => None,
            Identity::Delegated { subject, .. } => Some(subject),
        }
    }
}

/// Exact resource identity; global grants never imply grants on named resources.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub(super) struct Resource {
    kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    id: Option<String>,
}

impl Resource {
    pub fn global() -> Self {
        Self {
            kind: "global".into(),
            id: None,
        }
    }

    /// IDs have already been resolved by Gateway and retain their exact identity.
    pub fn named(kind: &str, id: &str) -> Result<Self, InvalidInput> {
        if !name(kind) || kind == "global" || !identity(id) {
            return Err(InvalidInput);
        }
        Ok(Self {
            kind: kind.into(),
            id: Some(id.into()),
        })
    }

    pub fn session(id: &str) -> Result<Self, InvalidInput> {
        Self::named("session", id)
    }

    pub fn workspace(id: &str) -> Result<Self, InvalidInput> {
        Self::named("workspace", id)
    }

    pub fn kind(&self) -> &str {
        &self.kind
    }
    pub fn id(&self) -> Option<&str> {
        self.id.as_deref()
    }
}

/// Exact endpoint (`namespace/method`) or event (`event:name`), without wildcards.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(transparent)]
pub(super) struct Action(String);

impl Action {
    pub fn new(value: &str) -> Result<Self, InvalidInput> {
        let valid = if let Some(event) = value.strip_prefix("event:") {
            !event.is_empty() && action_text(event)
        } else {
            value.split_once('/').is_some_and(|(namespace, method)| {
                !namespace.is_empty()
                    && !method.is_empty()
                    && !method.contains('/')
                    && action_text(namespace)
                    && action_text(method)
            })
        };
        if !valid {
            return Err(InvalidInput);
        }
        Ok(Self(value.into()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
    fn is_event(&self) -> bool {
        self.0.starts_with("event:")
    }
}

fn name(value: &str) -> bool {
    !value.is_empty()
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.$".contains(&b))
}

fn identity(value: &str) -> bool {
    !value.is_empty() && !value.chars().any(char::is_control)
}

fn action_text(value: &str) -> bool {
    value.bytes().all(|b| b.is_ascii_graphic() && b != b'*')
}

/// Failure contains no provider diagnostics or credentials suitable for wire output.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct PolicyError;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Decision {
    Allow,
    Deny { reason: String },
}

impl Decision {
    pub fn deny(reason: &str) -> Self {
        Self::Deny {
            reason: reason.into(),
        }
    }
    pub fn allowed(&self) -> bool {
        matches!(self, Self::Allow)
    }
}

/// Arguments are supplied only after Gateway's validation; snapshots omit them.
pub(super) struct Check<'a> {
    pub principal: &'a Principal,
    pub action: &'a Action,
    pub resource: &'a Resource,
    pub args: Option<&'a Value>,
}

pub(super) type Condition = Arc<dyn Fn(&Check<'_>) -> Result<Decision, PolicyError> + Send + Sync>;

/// A role's exact actions bound to one resource, with an optional dynamic condition.
#[derive(Clone)]
pub(super) struct Binding {
    pub resource: Resource,
    pub actions: BTreeSet<Action>,
    pub condition: Option<Condition>,
}

/// Business-owned bindings are read afresh for every decision and snapshot.
pub(super) trait Policy: Send + Sync {
    fn bindings(&self, principal: &Principal) -> Result<Vec<Binding>, PolicyError>;
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(super) struct Grant {
    pub resource: Resource,
    pub actions: Vec<Action>,
}

/// Principal stays private and is never serialized into another caller's projection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Snapshot {
    principal: Principal,
    pub owner: bool,
    pub grants: Vec<Grant>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub(super) enum Frame {
    Baseline {
        owner: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        grants: Option<Vec<Grant>>,
    },
    Upsert {
        grant: Grant,
    },
    Remove {
        resource: Resource,
    },
}

impl Snapshot {
    pub fn baseline(&self) -> Frame {
        Frame::Baseline {
            owner: self.owner,
            grants: (!self.owner).then(|| self.grants.clone()),
        }
    }

    /// A different recipient starts with its own baseline; never diff across callers.
    pub fn diff(&self, previous: &Self) -> Vec<Frame> {
        if self.principal != previous.principal || self.owner != previous.owner {
            return vec![self.baseline()];
        }
        let mut frames = Vec::new();
        for grant in &self.grants {
            if !previous.grants.iter().any(|old| old == grant) {
                frames.push(Frame::Upsert {
                    grant: grant.clone(),
                });
            }
        }
        for old in &previous.grants {
            if !self
                .grants
                .iter()
                .any(|grant| grant.resource == old.resource)
            {
                frames.push(Frame::Remove {
                    resource: old.resource.clone(),
                });
            }
        }
        frames
    }
}

#[derive(Clone)]
struct Entry {
    id: u64,
    policy: Arc<dyn Policy>,
}

#[derive(Default)]
struct State {
    entries: BTreeMap<String, Entry>,
    next_id: u64,
    generation: u64,
}

struct Inner {
    state: Mutex<State>,
    changes: watch::Sender<u64>,
}

#[derive(Clone)]
pub(super) struct Registry(Arc<Inner>);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum RegisterError {
    InvalidKind,
    AlreadyRegistered,
    Exhausted,
}

/// Non-cloneable effect guard; an old guard cannot remove a replacement policy.
pub(super) struct Registration {
    registry: Weak<Inner>,
    kind: String,
    id: u64,
}

impl Drop for Registration {
    fn drop(&mut self) {
        let Some(inner) = self.registry.upgrade() else {
            return;
        };
        let removed = {
            let mut state = inner.state.lock().unwrap_or_else(|p| p.into_inner());
            if !state
                .entries
                .get(&self.kind)
                .is_some_and(|entry| entry.id == self.id)
            {
                return;
            }
            let removed = state.entries.remove(&self.kind);
            notify(&inner, &mut state);
            removed
        };
        // Provider destructors, like callbacks, must run outside the registry lock.
        drop(removed);
    }
}

fn notify(inner: &Inner, state: &mut State) {
    state.generation = state.generation.wrapping_add(1);
    inner.changes.send_replace(state.generation);
}

impl Default for Registry {
    fn default() -> Self {
        let (changes, _) = watch::channel(0);
        Self(Arc::new(Inner {
            state: Mutex::new(State::default()),
            changes,
        }))
    }
}

impl Registry {
    pub fn register(
        &self,
        kind: &str,
        policy: Arc<dyn Policy>,
    ) -> Result<Registration, RegisterError> {
        if !name(kind) || kind == "owner" {
            return Err(RegisterError::InvalidKind);
        }
        let mut state = self.0.state.lock().unwrap_or_else(|p| p.into_inner());
        if state.entries.contains_key(kind) {
            return Err(RegisterError::AlreadyRegistered);
        }
        let id = state
            .next_id
            .checked_add(1)
            .ok_or(RegisterError::Exhausted)?;
        state.next_id = id;
        state.entries.insert(kind.into(), Entry { id, policy });
        notify(&self.0, &mut state);
        Ok(Registration {
            registry: Arc::downgrade(&self.0),
            kind: kind.into(),
            id,
        })
    }

    /// Providers call this after binding/condition changes, including grant expiry.
    /// Notifications contain only a revision; subscribers recompute their own grants.
    pub fn invalidate(&self) {
        let mut state = self.0.state.lock().unwrap_or_else(|p| p.into_inner());
        notify(&self.0, &mut state);
    }

    fn entry(&self, principal: &Principal) -> Option<Entry> {
        self.0
            .state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .entries
            .get(principal.kind())
            .cloned()
    }

    fn current(&self, principal: &Principal, entry: &Entry) -> bool {
        self.0
            .state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .entries
            .get(principal.kind())
            .is_some_and(|current| current.id == entry.id)
    }

    /// Every resolved resource must allow the action. An empty list means global.
    /// `args` must already have passed the endpoint's wire validation.
    pub fn decide(
        &self,
        principal: &Principal,
        action: &Action,
        resources: &[Resource],
        args: Option<&Value>,
    ) -> Decision {
        if principal.is_owner() || action.as_str() == FOLLOW_ACTION {
            return Decision::Allow;
        }
        let Some(entry) = self.entry(principal) else {
            return Decision::deny("no-allow");
        };
        let result = guarded(|| {
            let bindings = entry.policy.bindings(principal)?;
            let global = [Resource::global()];
            for resource in if resources.is_empty() {
                &global[..]
            } else {
                resources
            } {
                let decision = evaluate(
                    &bindings,
                    &Check {
                        principal,
                        action,
                        resource,
                        args,
                    },
                )?;
                if !decision.allowed() {
                    return Ok(decision);
                }
            }
            Ok(Decision::Allow)
        });
        if !self.current(principal, &entry) {
            return Decision::deny("no-allow");
        }
        result.unwrap_or_else(|_| Decision::deny("policy-failed"))
    }

    /// Rechecks one list item using the endpoint action without call arguments.
    pub fn allows(&self, principal: &Principal, action: &Action, resource: &Resource) -> bool {
        self.decide(principal, action, std::slice::from_ref(resource), None)
            .allowed()
    }

    /// Endpoint grants only; event permissions stay on the Host.
    pub fn snapshot(&self, principal: &Principal) -> Snapshot {
        let mut snapshot = Snapshot {
            principal: principal.clone(),
            owner: principal.is_owner(),
            grants: Vec::new(),
        };
        if snapshot.owner {
            return snapshot;
        }
        let Some(entry) = self.entry(principal) else {
            return snapshot;
        };
        let grants = guarded(|| {
            let bindings = entry.policy.bindings(principal)?;
            let mut candidates: BTreeMap<Resource, BTreeSet<Action>> = BTreeMap::new();
            for binding in &bindings {
                candidates
                    .entry(binding.resource.clone())
                    .or_default()
                    .extend(
                        binding
                            .actions
                            .iter()
                            .filter(|action| !action.is_event())
                            .cloned(),
                    );
            }
            let mut grants = Vec::new();
            for (resource, candidates) in candidates {
                let mut actions = Vec::new();
                for action in candidates {
                    if evaluate(
                        &bindings,
                        &Check {
                            principal,
                            action: &action,
                            resource: &resource,
                            args: None,
                        },
                    )
                    .is_ok_and(|decision| decision.allowed())
                    {
                        actions.push(action);
                    }
                }
                if !actions.is_empty() {
                    grants.push(Grant { resource, actions });
                }
            }
            Ok(grants)
        });
        if self.current(principal, &entry) {
            snapshot.grants = grants.unwrap_or_default();
        }
        snapshot
    }

    /// Subscribe before computing the baseline so intervening invalidations remain pending.
    pub fn subscribe(&self, principal: Principal) -> Subscription {
        Subscription {
            registry: self.clone(),
            principal,
            changes: self.0.changes.subscribe(),
            previous: None,
        }
    }
}

fn guarded<T>(callback: impl FnOnce() -> Result<T, PolicyError>) -> Result<T, PolicyError> {
    catch_unwind(AssertUnwindSafe(callback)).unwrap_or(Err(PolicyError))
}

fn evaluate(bindings: &[Binding], check: &Check<'_>) -> Result<Decision, PolicyError> {
    let mut refusal = None;
    for binding in bindings {
        if binding.resource != *check.resource || !binding.actions.contains(check.action) {
            continue;
        }
        let Some(condition) = &binding.condition else {
            return Ok(Decision::Allow);
        };
        let decision = guarded(|| condition(check))?;
        if decision.allowed() {
            return Ok(decision);
        }
        if refusal.is_none() {
            refusal = Some(decision);
        }
    }
    Ok(refusal.unwrap_or_else(|| Decision::deny("no-allow")))
}

/// Each subscription permanently addresses one recipient and owns no foreign grants.
/// The transport must cancel `next()` when its Peer or service scope ends.
pub(super) struct Subscription {
    registry: Registry,
    principal: Principal,
    changes: watch::Receiver<u64>,
    previous: Option<Snapshot>,
}

impl Subscription {
    /// First call returns baseline; later calls wait for a nonempty projection diff.
    /// An owner receives only its baseline until the transport cancels the stream.
    pub async fn next(&mut self) -> Option<Vec<Frame>> {
        loop {
            if self.previous.is_some() {
                self.changes.changed().await.ok()?;
            }
            let next = self.registry.snapshot(&self.principal);
            let frames = self
                .previous
                .as_ref()
                .map_or_else(|| vec![next.baseline()], |previous| next.diff(previous));
            self.previous = Some(next);
            if !frames.is_empty() {
                return Some(frames);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};

    fn principal(subject: &str) -> Principal {
        Principal::delegated("reader", subject).unwrap()
    }
    fn action(value: &str) -> Action {
        Action::new(value).unwrap()
    }
    fn session(value: &str) -> Resource {
        Resource::session(value).unwrap()
    }
    fn binding(resource: Resource, actions: &[&str]) -> Binding {
        Binding {
            resource,
            actions: actions.iter().map(|value| action(value)).collect(),
            condition: None,
        }
    }
    struct Fixed(Vec<Binding>);
    impl Policy for Fixed {
        fn bindings(&self, _: &Principal) -> Result<Vec<Binding>, PolicyError> {
            Ok(self.0.clone())
        }
    }

    #[test]
    fn exact_actions_all_resources_and_global_independence() {
        let registry = Registry::default();
        let read = action("session/history");
        let guard = registry
            .register(
                "reader",
                Arc::new(Fixed(vec![binding(session("a"), &["session/history"])])),
            )
            .unwrap();
        assert!(registry
            .decide(&principal("alice"), &read, &[session("a")], None)
            .allowed());
        assert!(!registry
            .decide(
                &principal("alice"),
                &read,
                &[session("a"), session("b")],
                None
            )
            .allowed());
        assert!(!registry
            .decide(&principal("alice"), &read, &[], None)
            .allowed());
        assert!(!registry
            .decide(
                &principal("alice"),
                &action("session/write"),
                &[session("a")],
                None
            )
            .allowed());
        drop(guard);
        let _guard = registry
            .register(
                "reader",
                Arc::new(Fixed(vec![binding(
                    Resource::global(),
                    &["session/history"],
                )])),
            )
            .unwrap();
        assert!(registry
            .decide(&principal("alice"), &read, &[], None)
            .allowed());
        assert!(!registry
            .decide(&principal("alice"), &read, &[session("a")], None)
            .allowed());
    }

    #[test]
    fn unknown_denies_owner_and_own_follow_baseline_allow() {
        let registry = Registry::default();
        assert_eq!(
            registry.decide(&principal("alice"), &action("session/history"), &[], None),
            Decision::deny("no-allow")
        );
        assert!(registry
            .decide(
                &Principal::owner(),
                &action("session/history"),
                &[session("any")],
                None
            )
            .allowed());
        assert!(registry
            .decide(&principal("alice"), &action(FOLLOW_ACTION), &[], None)
            .allowed());
        assert_eq!(
            registry.snapshot(&principal("alice")).baseline(),
            Frame::Baseline {
                owner: false,
                grants: Some(vec![])
            }
        );
        assert_eq!(
            registry.snapshot(&Principal::owner()).baseline(),
            Frame::Baseline {
                owner: true,
                grants: None
            }
        );
        assert!(Principal::delegated("owner", "alice").is_err());
        assert!(Action::new("session/*").is_err());
        assert_eq!(session(" a ").id(), Some(" a "));
    }

    #[test]
    fn registration_drop_notifies_and_stale_guard_cannot_remove_replacement() {
        let registry = Registry::default();
        let changes = registry.0.changes.subscribe();
        let first = registry
            .register("reader", Arc::new(Fixed(vec![])))
            .unwrap();
        let old_id = first.id;
        assert!(changes.has_changed().unwrap());
        assert!(matches!(
            registry.register("reader", Arc::new(Fixed(vec![]))),
            Err(RegisterError::AlreadyRegistered)
        ));
        let registered_generation = *changes.borrow();
        drop(first);
        assert_ne!(*changes.borrow(), registered_generation);
        let replacement = registry
            .register(
                "reader",
                Arc::new(Fixed(vec![binding(session("a"), &["session/history"])])),
            )
            .unwrap();
        drop(Registration {
            registry: Arc::downgrade(&registry.0),
            kind: "reader".into(),
            id: old_id,
        });
        assert!(registry
            .decide(
                &principal("alice"),
                &action("session/history"),
                &[session("a")],
                None
            )
            .allowed());
        drop(replacement);
        assert!(!registry
            .decide(
                &principal("alice"),
                &action("session/history"),
                &[session("a")],
                None
            )
            .allowed());
    }

    #[test]
    fn conditions_are_fresh_receive_validated_args_and_fail_closed() {
        let registry = Registry::default();
        let enabled = Arc::new(AtomicBool::new(true));
        let flag = enabled.clone();
        let mut grant = binding(session("a"), &["session/history"]);
        grant.condition = Some(Arc::new(move |check| {
            assert_eq!(check.principal.subject(), Some("alice"));
            if !flag.load(Ordering::SeqCst) {
                return Err(PolicyError);
            }
            Ok(
                if check.args.is_some_and(|args| args["confirmed"] == true) {
                    Decision::Allow
                } else {
                    Decision::deny("confirmation-required")
                },
            )
        }));
        let _guard = registry
            .register(
                "reader",
                Arc::new(Fixed(vec![
                    grant,
                    binding(session("b"), &["session/history"]),
                ])),
            )
            .unwrap();
        let args = serde_json::json!({"confirmed": true});
        assert!(registry
            .decide(
                &principal("alice"),
                &action("session/history"),
                &[session("a")],
                Some(&args)
            )
            .allowed());
        let snapshot = registry.snapshot(&principal("alice"));
        assert_eq!(snapshot.grants.len(), 1);
        assert_eq!(snapshot.grants[0].resource, session("b"));
        enabled.store(false, Ordering::SeqCst);
        assert_eq!(
            registry.decide(
                &principal("alice"),
                &action("session/history"),
                &[session("a")],
                Some(&args)
            ),
            Decision::deny("policy-failed")
        );
    }

    #[test]
    fn callbacks_reenter_registry_without_lock_and_panics_deny() {
        let registry = Registry::default();
        let reentrant = registry.clone();
        let mut grant = binding(session("a"), &["session/history"]);
        grant.condition = Some(Arc::new(move |_| {
            reentrant.invalidate();
            panic!("provider failure")
        }));
        let _guard = registry
            .register("reader", Arc::new(Fixed(vec![grant])))
            .unwrap();
        assert_eq!(
            registry.decide(
                &principal("alice"),
                &action("session/history"),
                &[session("a")],
                None
            ),
            Decision::deny("policy-failed")
        );
        assert!(registry.snapshot(&principal("alice")).grants.is_empty());
    }

    #[test]
    fn snapshots_sort_merge_and_diff_only_recipient_grants() {
        struct PerSubject;
        impl Policy for PerSubject {
            fn bindings(&self, principal: &Principal) -> Result<Vec<Binding>, PolicyError> {
                Ok(vec![
                    binding(
                        session(principal.subject().unwrap()),
                        &["session/history", "event:session/changed"],
                    ),
                    binding(session(principal.subject().unwrap()), &["session/list"]),
                ])
            }
        }
        let registry = Registry::default();
        let guard = registry.register("reader", Arc::new(PerSubject)).unwrap();
        let alice = registry.snapshot(&principal("alice"));
        assert_eq!(
            alice.grants[0].actions,
            vec![action("session/history"), action("session/list")]
        );
        let bob = registry.snapshot(&principal("bob"));
        assert_eq!(bob.diff(&alice), vec![bob.baseline()]);
        let empty = Snapshot {
            principal: principal("alice"),
            owner: false,
            grants: vec![],
        };
        assert_eq!(
            alice.diff(&empty),
            vec![Frame::Upsert {
                grant: alice.grants[0].clone()
            }]
        );
        drop(guard);
        assert_eq!(
            registry.snapshot(&principal("alice")).diff(&alice),
            vec![Frame::Remove {
                resource: session("alice")
            }]
        );
        let wire = serde_json::to_value(bob.baseline()).unwrap();
        assert_eq!(wire["grants"][0]["resource"]["id"], "bob");
        assert!(wire.get("principal").is_none());
    }

    #[tokio::test]
    async fn subscription_has_baseline_and_removal_without_cross_principal_data() {
        let registry = Registry::default();
        let guard = registry
            .register(
                "reader",
                Arc::new(Fixed(vec![binding(session("a"), &["session/history"])])),
            )
            .unwrap();
        let mut subscription = registry.subscribe(principal("alice"));
        assert!(matches!(
            subscription.next().await.unwrap().as_slice(),
            [Frame::Baseline { owner: false, .. }]
        ));
        drop(guard);
        assert_eq!(
            subscription.next().await.unwrap(),
            vec![Frame::Remove {
                resource: session("a")
            }]
        );
    }
}

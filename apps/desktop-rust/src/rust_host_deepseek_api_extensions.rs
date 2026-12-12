//! Effect-owned metadata fields and headers for the dedicated DeepSeek Messages adapter.

use futures_util::future::join_all;
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use serde_json::{Map, Value};
use std::{
    collections::{BTreeMap, HashSet},
    future::Future,
    io,
    pin::Pin,
    sync::{Arc, Mutex, Weak},
};

type Work<T> = Pin<Box<dyn Future<Output = io::Result<T>> + Send>>;
type FieldProvider = dyn Fn(FieldRequest) -> Work<Option<Contribution>> + Send + Sync;
type HeaderProvider = dyn Fn(&RequestIdentity<'_>) -> io::Result<Option<String>> + Send + Sync;
type Acceptance = Box<dyn FnOnce() -> Work<()> + Send>;

/// Request identity supplied by the Session owner, including auxiliary-call classification.
#[derive(Clone, Copy, Default)]
pub(super) struct RequestIdentity<'a> {
    pub session_id: Option<&'a str>,
    pub purpose: Option<&'a str>,
    pub subagent: bool,
    pub parent_session_id: Option<&'a str>,
}

/// Exact serialized request facts borrowed only while creating a preparation snapshot.
pub(super) struct Request<'a> {
    pub identity: RequestIdentity<'a>,
    pub hostname: &'a str,
    pub body: &'a Map<String, Value>,
}

/// Immutable, owned request facts retained by asynchronous field providers.
#[derive(Clone)]
pub(super) struct FieldRequest {
    pub session_id: Option<String>,
    pub purpose: Option<String>,
    pub subagent: bool,
    pub parent_session_id: Option<String>,
    pub hostname: String,
    pub body: Arc<Map<String, Value>>,
}

/// One detached value with an optional endpoint-acceptance operation.
pub(super) struct Contribution {
    value: Value,
    accept: Option<Acceptance>,
}

impl Contribution {
    pub fn new(value: Value) -> Self {
        Self {
            value,
            accept: None,
        }
    }

    /// The callback runs after HTTP success and owns everything it must retain.
    pub fn on_accept<F, Fut>(mut self, callback: F) -> Self
    where
        F: FnOnce() -> Fut + Send + 'static,
        Fut: Future<Output = io::Result<()>> + Send + 'static,
    {
        self.accept = Some(Box::new(move || Box::pin(callback())));
        self
    }
}

#[derive(Default)]
struct State {
    fields: BTreeMap<&'static str, Arc<FieldProvider>>,
    headers: BTreeMap<&'static str, (HeaderName, Arc<HeaderProvider>)>,
    warned_fields: HashSet<&'static str>,
    warned_headers: HashSet<&'static str>,
}

/// One shared registry whose registrations belong to their mounting native effect.
#[derive(Clone, Default)]
pub(super) struct Registry {
    state: Arc<Mutex<State>>,
}

#[derive(Clone, Copy)]
enum Kind {
    Field,
    Header,
}

/// Dropping the effect releases its name without invalidating captured preparations.
pub(super) struct Registration {
    state: Weak<Mutex<State>>,
    name: &'static str,
    kind: Kind,
}

impl Drop for Registration {
    fn drop(&mut self) {
        if let Some(state) = self.state.upgrade() {
            match self.kind {
                Kind::Field => {
                    let removed = state
                        .lock()
                        .expect("DeepSeek extension registry lock")
                        .fields
                        .remove(self.name);
                    drop(removed);
                }
                Kind::Header => {
                    let removed = state
                        .lock()
                        .expect("DeepSeek extension registry lock")
                        .headers
                        .remove(self.name);
                    drop(removed);
                }
            }
        }
    }
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

fn header_name(name: &str) -> bool {
    name.strip_prefix("x-deepseek-harness-")
        .is_some_and(|suffix| {
            suffix.split('-').all(|part| {
                !part.is_empty()
                    && part
                        .bytes()
                        .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
            })
        })
}

fn header_value(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes
        .first()
        .is_some_and(|byte| (0x21..=0x7e).contains(byte))
        && bytes
            .last()
            .is_some_and(|byte| (0x21..=0x7e).contains(byte))
        && bytes
            .iter()
            .all(|byte| *byte == b'\t' || (0x20..=0x7e).contains(byte))
}

impl Registry {
    /// Claim one trimmed top-level field until the returned effect is dropped.
    pub fn register_field<F, Fut>(
        &self,
        name: &'static str,
        provider: F,
    ) -> io::Result<Registration>
    where
        F: Fn(FieldRequest) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = io::Result<Option<Contribution>>> + Send + 'static,
    {
        if name.is_empty() || name.trim() != name {
            return Err(invalid(
                "DeepSeek extension field must be nonempty and trimmed",
            ));
        }
        let mut state = self.state.lock().expect("DeepSeek extension registry lock");
        if state.fields.contains_key(name) {
            return Err(invalid("DeepSeek extension field already has a provider"));
        }
        state
            .fields
            .insert(name, Arc::new(move |request| Box::pin(provider(request))));
        Ok(Registration {
            state: Arc::downgrade(&self.state),
            name,
            kind: Kind::Field,
        })
    }

    /// Claim a validated Harness header whose provider sees only request identity.
    pub fn register_header<F>(&self, name: &'static str, provider: F) -> io::Result<Registration>
    where
        F: Fn(&RequestIdentity<'_>) -> io::Result<Option<String>> + Send + Sync + 'static,
    {
        if !header_name(name) {
            return Err(invalid("DeepSeek extension header name is malformed"));
        }
        let header = HeaderName::from_bytes(name.as_bytes())
            .map_err(|_| invalid("DeepSeek extension header name is too long"))?;
        if matches!(
            name,
            "x-deepseek-harness-user-id"
                | "x-deepseek-harness-session-id"
                | "x-deepseek-harness-compact"
        ) {
            return Err(invalid("DeepSeek extension header is owned by the adapter"));
        }
        let mut state = self.state.lock().expect("DeepSeek extension registry lock");
        if state.headers.contains_key(name) {
            return Err(invalid("DeepSeek extension header already has a provider"));
        }
        state.headers.insert(name, (header, Arc::new(provider)));
        Ok(Registration {
            state: Arc::downgrade(&self.state),
            name,
            kind: Kind::Header,
        })
    }

    /// Snapshot before invoking providers so an effect can dispose or register during a callback.
    pub fn headers(&self, identity: &RequestIdentity<'_>) -> HeaderMap {
        let providers = self
            .state
            .lock()
            .expect("DeepSeek extension registry lock")
            .headers
            .iter()
            .map(|(name, (header, provider))| (*name, header.clone(), Arc::clone(provider)))
            .collect::<Vec<_>>();
        let mut headers = HeaderMap::new();
        for (name, header, provider) in providers {
            let value = match provider(identity) {
                Ok(None) => continue,
                Ok(Some(value)) if header_value(&value) => value,
                _ => {
                    self.warn(Kind::Header, name);
                    continue;
                }
            };
            // Validation admits exactly the bytes that HeaderValue preserves verbatim.
            headers.insert(
                header,
                HeaderValue::from_str(&value).expect("validated DeepSeek header value"),
            );
        }
        headers
    }

    /// Prepare captured providers concurrently. Dropping this future cancels their scoped work.
    pub async fn prepare(&self, request: Request<'_>) -> io::Result<Prepared> {
        let providers = self
            .state
            .lock()
            .expect("DeepSeek extension registry lock")
            .fields
            .iter()
            .map(|(name, provider)| (*name, Arc::clone(provider)))
            .collect::<Vec<_>>();
        if providers.is_empty() {
            return Ok(Prepared {
                fields: Map::new(),
                callbacks: Vec::new(),
            });
        }
        let facts = FieldRequest {
            session_id: request.identity.session_id.map(str::to_owned),
            purpose: request.identity.purpose.map(str::to_owned),
            subagent: request.identity.subagent,
            parent_session_id: request.identity.parent_session_id.map(str::to_owned),
            hostname: request.hostname.to_owned(),
            body: Arc::new(request.body.clone()),
        };
        let outcomes = join_all(providers.into_iter().map(|(name, provider)| {
            let facts = facts.clone();
            async move { (name, provider(facts).await) }
        }))
        .await;
        let mut fields = Map::new();
        let mut callbacks = Vec::new();
        for (name, outcome) in outcomes {
            match outcome {
                Ok(Some(contribution)) => {
                    if request.body.contains_key(name) {
                        return Err(invalid(
                            "DeepSeek extension collides with a base request field",
                        ));
                    }
                    fields.insert(name.into(), contribution.value);
                    callbacks.extend(contribution.accept);
                }
                Ok(None) => {}
                Err(_) => self.warn(Kind::Field, name),
            }
        }
        Ok(Prepared { fields, callbacks })
    }

    fn warn(&self, kind: Kind, name: &'static str) {
        let first = {
            let mut state = self.state.lock().expect("DeepSeek extension registry lock");
            match kind {
                Kind::Field => state.warned_fields.insert(name),
                Kind::Header => state.warned_headers.insert(name),
            }
        };
        if first {
            match kind {
                Kind::Field => eprintln!("DeepSeek request extension field omitted after provider failure"),
                Kind::Header => eprintln!("DeepSeek request extension header omitted after provider failure or invalid value"),
            }
        }
    }
}

/// Fields and callbacks captured for one HTTP attempt, independent of later effect disposal.
pub(super) struct Prepared {
    fields: Map<String, Value>,
    callbacks: Vec<Acceptance>,
}

impl Prepared {
    #[cfg(test)]
    pub fn fields(&self) -> &Map<String, Value> {
        &self.fields
    }

    /// Move prepared values into the outgoing body while retaining their acceptance callbacks.
    pub fn take_fields(&mut self) -> Map<String, Value> {
        std::mem::take(&mut self.fields)
    }

    /// Consume acceptance once, settling every callback before returning a sanitized failure.
    pub async fn accept(self) -> io::Result<()> {
        let outcomes = join_all(
            self.callbacks
                .into_iter()
                .map(|callback| async move { callback().await }),
        )
        .await;
        let failures = outcomes.iter().filter(|outcome| outcome.is_err()).count();
        if failures == 0 {
            Ok(())
        } else {
            Err(io::Error::other(format!(
                "DeepSeek extension acceptance failed for {failures} contributors"
            )))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;
    use tokio::sync::{Barrier, Notify};

    fn request(body: &Map<String, Value>) -> Request<'_> {
        Request {
            identity: RequestIdentity {
                session_id: Some("session"),
                purpose: Some("custom-purpose"),
                subagent: true,
                parent_session_id: Some("parent"),
            },
            hostname: "api.deepseek.com",
            body,
        }
    }

    #[tokio::test]
    async fn snapshots_owned_facts_and_retains_acceptance_after_registration_disposal() {
        let registry = Registry::default();
        let count = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&count);
        let registration = registry
            .register_field("dsh_test", move |facts| {
                let counter = Arc::clone(&counter);
                async move {
                    assert_eq!(facts.session_id.as_deref(), Some("session"));
                    assert_eq!(facts.purpose.as_deref(), Some("custom-purpose"));
                    assert!(facts.subagent);
                    assert_eq!(facts.parent_session_id.as_deref(), Some("parent"));
                    assert_eq!(facts.hostname, "api.deepseek.com");
                    Ok(Some(
                        Contribution::new(json!({"messages":facts.body["messages"]})).on_accept(
                            move || async move {
                                counter.fetch_add(1, Ordering::SeqCst);
                                Ok(())
                            },
                        ),
                    ))
                }
            })
            .unwrap();
        let mut body = json!({"messages":[{"role":"user","content":"original"}]})
            .as_object()
            .unwrap()
            .clone();
        let mut prepared = registry.prepare(request(&body)).await.unwrap();
        body["messages"] = json!([]);
        drop(registration);
        assert_eq!(
            prepared.fields()["dsh_test"]["messages"][0]["content"],
            "original"
        );
        assert!(registry
            .prepare(request(&body))
            .await
            .unwrap()
            .fields()
            .is_empty());
        assert_eq!(prepared.take_fields().len(), 1);
        assert!(prepared.fields().is_empty());
        prepared.accept().await.unwrap();
        assert_eq!(count.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn independent_preparations_are_concurrent_and_do_not_hold_the_registry_lock() {
        let registry = Registry::default();
        let barrier = Arc::new(Barrier::new(2));
        let mut registrations = Vec::new();
        for name in ["dsh_first", "dsh_second"] {
            let barrier = Arc::clone(&barrier);
            let registry = registry.clone();
            registrations.push(
                registry
                    .clone()
                    .register_field(name, move |_| {
                        let barrier = Arc::clone(&barrier);
                        let registry = registry.clone();
                        async move {
                            assert!(registry.headers(&RequestIdentity::default()).is_empty());
                            barrier.wait().await;
                            Ok(Some(Contribution::new(json!(name))))
                        }
                    })
                    .unwrap(),
            );
        }
        let body = Map::new();
        let result = tokio::time::timeout(Duration::from_secs(1), registry.prepare(request(&body)))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(result.fields().len(), 2);
        drop(registrations);
    }

    #[tokio::test]
    async fn failed_fields_are_omitted_and_warned_once_while_collisions_refuse_the_request() {
        let registry = Registry::default();
        let _bad = registry
            .register_field("dsh_bad", |_| async {
                Err(io::Error::other("private failure"))
            })
            .unwrap();
        let _good = registry
            .register_field("dsh_good", |_| async {
                Ok(Some(Contribution::new(json!([1]))))
            })
            .unwrap();
        let _none = registry
            .register_field("dsh_absent", |_| async { Ok(None) })
            .unwrap();
        let body = Map::new();
        for _ in 0..2 {
            let result = registry.prepare(request(&body)).await.unwrap();
            assert_eq!(
                result.fields(),
                &json!({"dsh_good":[1]}).as_object().unwrap().clone()
            );
        }
        assert_eq!(registry.state.lock().unwrap().warned_fields.len(), 1);
        let _collision = registry
            .register_field("messages", |_| async {
                Ok(Some(Contribution::new(json!([]))))
            })
            .unwrap();
        let body = json!({"messages":[]}).as_object().unwrap().clone();
        assert!(registry.prepare(request(&body)).await.is_err());
    }

    #[tokio::test]
    async fn acceptance_settles_every_failure_and_unaccepted_attempts_have_no_effect() {
        let registry = Registry::default();
        let calls = Arc::new(AtomicUsize::new(0));
        let barrier = Arc::new(Barrier::new(2));
        let mut registrations = Vec::new();
        for name in ["dsh_first", "dsh_second"] {
            let calls = Arc::clone(&calls);
            let barrier = Arc::clone(&barrier);
            registrations.push(
                registry
                    .register_field(name, move |_| {
                        let calls = Arc::clone(&calls);
                        let barrier = Arc::clone(&barrier);
                        async move {
                            Ok(Some(Contribution::new(json!(true)).on_accept(
                                move || async move {
                                    calls.fetch_add(1, Ordering::SeqCst);
                                    barrier.wait().await;
                                    Err(io::Error::other("private callback failure"))
                                },
                            )))
                        }
                    })
                    .unwrap(),
            );
        }
        let body = Map::new();
        drop(registry.prepare(request(&body)).await.unwrap());
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        let prepared = registry.prepare(request(&body)).await.unwrap();
        let error = tokio::time::timeout(Duration::from_secs(1), prepared.accept())
            .await
            .unwrap()
            .unwrap_err();
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        assert_eq!(
            error.to_string(),
            "DeepSeek extension acceptance failed for 2 contributors"
        );
        drop(registrations);
    }

    #[tokio::test]
    async fn cancellation_drops_pending_provider_work_without_acceptance_or_warning() {
        struct Dropped(Arc<AtomicUsize>);
        impl Drop for Dropped {
            fn drop(&mut self) {
                self.0.fetch_add(1, Ordering::SeqCst);
            }
        }
        let registry = Registry::default();
        let count = Arc::new(AtomicUsize::new(0));
        let dropped = Arc::clone(&count);
        let started = Arc::new(Notify::new());
        let start = Arc::clone(&started);
        let _registration = registry
            .register_field("dsh_wait", move |_| {
                let guard = Dropped(Arc::clone(&dropped));
                let start = Arc::clone(&start);
                async move {
                    let _guard = guard;
                    start.notify_one();
                    std::future::pending().await
                }
            })
            .unwrap();
        let body = Map::new();
        {
            let prepare = registry.prepare(request(&body));
            tokio::pin!(prepare);
            tokio::select! { _ = &mut prepare => panic!("provider remains pending"), _ = started.notified() => {} }
        }
        assert_eq!(count.load(Ordering::SeqCst), 1);
        assert!(registry.state.lock().unwrap().warned_fields.is_empty());
    }

    #[test]
    fn names_are_unique_within_each_registration_kind_and_release_on_drop() {
        let registry = Registry::default();
        for name in ["", " leading", "trailing "] {
            assert!(registry
                .register_field(name, |_| async { Ok(None) })
                .is_err());
        }
        let first = registry
            .register_field("dsh_test", |_| async { Ok(None) })
            .unwrap();
        assert!(registry
            .register_field("dsh_test", |_| async { Ok(None) })
            .is_err());
        drop(first);
        assert!(registry
            .register_field("dsh_test", |_| async { Ok(None) })
            .is_ok());
        for name in [
            "x-dsh-test",
            "x-deepseek-harness-",
            "X-Deepseek-Harness-Test",
            "x-deepseek-harness-test-",
            "x-deepseek-harness-test--alpha",
            "x-deepseek-harness-test_alpha",
            "x-deepseek-harness-user-id",
            "x-deepseek-harness-session-id",
            "x-deepseek-harness-compact",
        ] {
            assert!(
                registry.register_header(name, |_| Ok(None)).is_err(),
                "{name}"
            );
        }
        let first = registry
            .register_header("x-deepseek-harness-test", |_| Ok(None))
            .unwrap();
        assert!(registry
            .register_header("x-deepseek-harness-test", |_| Ok(None))
            .is_err());
        drop(first);
        assert!(registry
            .register_header("x-deepseek-harness-test", |_| Ok(None))
            .is_ok());
        let overlong =
            Box::leak(format!("x-deepseek-harness-{}", "a".repeat(65_536)).into_boxed_str());
        assert!(registry.register_header(overlong, |_| Ok(None)).is_err());
    }

    #[test]
    fn disposing_a_provider_can_release_another_effect_in_the_same_registry() {
        let registry = Registry::default();
        let header = registry
            .register_header("x-deepseek-harness-inner", |_| Ok(None))
            .unwrap();
        let field = registry
            .register_field("dsh_outer", move |_| {
                let _retained = &header;
                async { Ok(None) }
            })
            .unwrap();
        drop(field);
        assert!(registry.state.lock().unwrap().headers.is_empty());

        let field = registry
            .register_field("dsh_inner", |_| async { Ok(None) })
            .unwrap();
        let header = registry
            .register_header("x-deepseek-harness-outer", move |_| {
                let _retained = &field;
                Ok(None)
            })
            .unwrap();
        drop(header);
        assert!(registry.state.lock().unwrap().fields.is_empty());
    }

    #[test]
    fn headers_preserve_internal_ascii_whitespace_and_omit_invalid_values_once() {
        let registry = Registry::default();
        let _header = registry
            .register_header("x-deepseek-harness-test", |request| {
                Ok(request.session_id.map(str::to_owned))
            })
            .unwrap();
        let _failure = registry
            .register_header("x-deepseek-harness-failure", |_| {
                Err(io::Error::other("private"))
            })
            .unwrap();
        for value in ["", " leading", "trailing\t", "a\r\nb", "nul\0", "父", "é"] {
            assert!(registry
                .headers(&RequestIdentity {
                    session_id: Some(value),
                    ..RequestIdentity::default()
                })
                .is_empty());
        }
        let headers = registry.headers(&RequestIdentity {
            session_id: Some("inner space\tand tab"),
            ..RequestIdentity::default()
        });
        assert_eq!(headers["x-deepseek-harness-test"], "inner space\tand tab");
        assert_eq!(registry.state.lock().unwrap().warned_headers.len(), 2);
    }
}

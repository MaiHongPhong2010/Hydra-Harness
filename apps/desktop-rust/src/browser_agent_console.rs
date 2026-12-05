//! Bounded console evidence from the default top-document context; never expands remote objects.
use serde_json::{json, Value};
use std::{
    collections::VecDeque,
    time::{SystemTime, UNIX_EPOCH},
};

const MAX_ENTRIES: usize = 100;
const MAX_BYTES: usize = 32 * 1024;
const MAX_MESSAGE: usize = 2048;
const MAX_READ: usize = 16 * 1024;
const MAX_EVENT: usize = 64 * 1024;
const MAX_ARGS: usize = 20;
const MAX_ID: usize = 256;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Level {
    Debug,
    Info,
    Warning,
    Error,
}
impl Level {
    fn minimum(value: &str) -> Result<Self, String> {
        match value {
            "error" => Ok(Self::Error),
            "warning" => Ok(Self::Warning),
            "info" => Ok(Self::Info),
            "debug" => Ok(Self::Debug),
            _ => Err("Console level must be error, warning, info or debug".into()),
        }
    }
    fn event(value: &str) -> Option<Self> {
        Some(match value {
            "error" | "assert" => Self::Error,
            "warn" | "warning" => Self::Warning,
            "debug" => Self::Debug,
            "log"
            | "info"
            | "dir"
            | "dirxml"
            | "table"
            | "trace"
            | "count"
            | "timeEnd"
            | "startGroup"
            | "startGroupCollapsed"
            | "endGroup" => Self::Info,
            _ => return None,
        })
    }
    fn name(self) -> &'static str {
        match self {
            Self::Error => "error",
            Self::Warning => "warning",
            Self::Info => "info",
            Self::Debug => "debug",
        }
    }
}

#[derive(Clone)]
struct Context {
    id: i64,
    unique: String,
}
#[derive(Clone)]
struct Entry {
    level: Level,
    text: String,
}

struct Checkpoint {
    document: u32,
    revision: u32,
    origin: String,
    frame: String,
    loader: String,
    context: Context,
    entries: VecDeque<Entry>,
    bytes: usize,
    truncated: bool,
    after: f64,
}

/// One controller's retained evidence. Clear on both control transitions; reset before navigation starts.
#[derive(Default)]
pub(crate) struct State {
    frame: Option<String>,
    loader: Option<String>,
    context: Option<Context>,
    retired: VecDeque<String>,
    awaiting_frame: bool,
    entries: VecDeque<Entry>,
    bytes: usize,
    truncated: bool,
    after: f64,
    epoch: u64,
    pending: usize,
    failure: Option<String>,
    checkpoint: Option<Checkpoint>,
}

impl State {
    /// Remove retained messages and reject delayed messages emitted before this call; keep context authority.
    pub(crate) fn clear(&mut self) {
        self.checkpoint = None;
        self.empty();
        self.after = now();
    }

    /// Drop document authority before navigation. A matching main-frame event must confirm the next document.
    pub(crate) fn reset(&mut self) {
        self.clear();
        self.retire();
        self.awaiting_frame = true;
    }

    /// Retain bounded evidence for a provisional navigation that may leave the document intact.
    pub(crate) fn navigation(&mut self, document: u32, revision: u32, origin: Option<&str>) {
        let checkpoint = origin.and_then(|origin| {
            self.checkpoint.take().filter(|saved| saved.document == document
                && saved.revision == revision && saved.origin == origin).or_else(|| {
                if self.awaiting_frame || self.pending != 0 || self.failure.is_some() { return None; }
                Some(Checkpoint {
                    document, revision, origin: origin.into(),
                    frame: self.frame.clone()?, loader: self.loader.clone()?, context: self.context.clone()?,
                    entries: self.entries.clone(), bytes: self.bytes, truncated: self.truncated, after: self.after,
                })
            })
        });
        self.reset();
        self.checkpoint = checkpoint;
    }

    pub(crate) fn needs_recovery(&self) -> bool {
        self.awaiting_frame && self.pending == 0 && self.failure.is_none() && self.checkpoint.is_some()
    }

    /// Consume one checkpoint after an authoritative current-frame read under the live action guard.
    pub(crate) fn recover(&mut self, document: u32, revision: u32, proof: Option<(&str, &str, &str)>) {
        let Some(saved) = self.checkpoint.take() else { return };
        if !self.awaiting_frame || self.pending != 0 || self.failure.is_some()
            || saved.document != document || saved.revision != revision
            || proof != Some((saved.frame.as_str(), saved.loader.as_str(), saved.origin.as_str())) {
            return;
        }
        self.retired.retain(|unique| *unique != saved.context.unique);
        self.context = Some(saved.context);
        self.entries = saved.entries;
        self.bytes = saved.bytes;
        self.truncated = saved.truncated;
        self.after = saved.after;
        self.awaiting_frame = false;
    }

    /// Return bounded ActionResult text at the requested minimum severity. Initialization errors remain explicit.
    pub(crate) fn read(&self, minimum: &str) -> Result<Value, String> {
        let level = Level::minimum(minimum)?;
        if let Some(failure) = &self.failure {
            return Err(failure.clone());
        }
        if self.pending != 0 {
            return Err("Browser console capture is still initializing. Try again.".into());
        }
        if self.frame.is_none() || self.awaiting_frame {
            return Err("Browser console capture is waiting for the main document.".into());
        }
        let mut message = String::new();
        let mut truncated = self.truncated;
        for entry in self.entries.iter().filter(|entry| entry.level >= level) {
            let line = format!("[{}] {}", entry.level.name(), entry.text);
            if message.len() + line.len() + usize::from(!message.is_empty()) > MAX_READ {
                truncated = true;
                break;
            }
            if !message.is_empty() {
                message.push('\n');
            }
            message.push_str(&line);
        }
        if message.is_empty() {
            message = "No retained console messages.".into();
        }
        if truncated {
            message.push_str("\nConsole evidence truncated.");
        }
        Ok(json!({"success":true,"message":message}))
    }

    fn empty(&mut self) {
        self.entries.clear();
        self.bytes = 0;
        self.truncated = false;
    }
    fn retire(&mut self) {
        if let Some(context) = self.context.take() {
            if self.retired.len() == MAX_ENTRIES {
                self.retired.pop_front();
            }
            self.retired.push_back(context.unique);
        }
    }
    fn begin(&mut self, frame: &str) -> Result<u64, String> {
        if !valid_id(frame) {
            return Err("Console capture needs the current main-frame id".into());
        }
        self.clear();
        self.retire();
        self.frame = Some(frame.into());
        self.loader = None;
        self.awaiting_frame = false;
        self.epoch = self.epoch.wrapping_add(1);
        self.pending = 2;
        self.failure = None;
        Ok(self.epoch)
    }
    fn enable(&mut self, epoch: u64, method: &str, success: bool) {
        if self.epoch != epoch {
            return;
        }
        self.pending = self.pending.saturating_sub(1);
        if !success {
            self.failure = Some(format!("Browser console capture could not enable {method}"));
        }
    }
    fn event(&mut self, epoch: u64, name: &str, value: &Value, paused: bool) {
        if self.epoch != epoch {
            return;
        }
        if paused {
            self.clear();
        }
        match name {
            "Page.frameNavigated" => {
                let frame = &value["frame"];
                if frame.get("parentId").is_some() {
                    return;
                }
                self.checkpoint = None;
                let Some(id) = frame["id"].as_str().filter(|id| valid_id(id)) else {
                    return;
                };
                let Some(loader) = frame["loaderId"].as_str().filter(|id| valid_id(id)) else {
                    return;
                };
                let same_frame = self.frame.as_deref() == Some(id);
                let same_loader = self.loader.as_deref() == Some(loader);
                if !same_frame || (!self.awaiting_frame && self.loader.is_some() && !same_loader) {
                    self.empty();
                    self.retire();
                }
                self.frame = Some(id.into());
                self.loader = Some(loader.into());
                self.awaiting_frame = false;
            }
            "Runtime.executionContextCreated" => {
                let context = &value["context"];
                let aux = &context["auxData"];
                if aux["isDefault"] != true
                    || aux.get("type").is_some_and(|kind| kind != "default")
                    || self.frame.is_none()
                    || aux["frameId"].as_str() != self.frame.as_deref()
                {
                    return;
                }
                let Some(id) = context["id"].as_i64().filter(|id| *id > 0) else {
                    self.checkpoint = None;
                    return;
                };
                let Some(unique) = context["uniqueId"].as_str().filter(|id| valid_id(id)) else {
                    self.checkpoint = None;
                    return;
                };
                if self.checkpoint.as_ref().is_some_and(|saved| saved.context.id != id || saved.context.unique != unique) {
                    self.checkpoint = None;
                }
                if self.retired.iter().any(|old| old == unique) {
                    return;
                }
                if self
                    .context
                    .as_ref()
                    .is_some_and(|current| current.id == id && current.unique == unique)
                {
                    return;
                }
                self.empty();
                self.retire();
                self.context = Some(Context {
                    id,
                    unique: unique.into(),
                });
            }
            "Runtime.executionContextsCleared" => {
                self.checkpoint = None;
                self.empty();
                self.retire();
            }
            "Runtime.executionContextDestroyed" => {
                let id = value["executionContextId"].as_i64();
                let unique = value["executionContextUniqueId"].as_str();
                if id.is_none() || self.checkpoint.as_ref().is_some_and(|saved| Some(saved.context.id) == id
                    && unique.is_none_or(|unique| unique == saved.context.unique)) {
                    self.checkpoint = None;
                }
                if self.context.as_ref().is_some_and(|current| {
                    Some(current.id) == id && unique.is_none_or(|unique| unique == current.unique)
                }) {
                    self.empty();
                    self.retire();
                }
            }
            "Runtime.consoleAPICalled" if !paused => {
                let Some(context) = &self.context else {
                    return;
                };
                if Some(context.id) != value["executionContextId"].as_i64() {
                    return;
                }
                if !value["timestamp"]
                    .as_f64()
                    .is_some_and(|time| time.is_finite() && time >= self.after)
                {
                    return;
                }
                let Some(level) = value["type"].as_str().and_then(Level::event) else {
                    return;
                };
                let Some(args) = value["args"].as_array() else {
                    return;
                };
                let mut text = String::new();
                for (index, arg) in args.iter().take(MAX_ARGS).enumerate() {
                    if !text.is_empty() {
                        text.push(' ');
                    }
                    let (item, truncated) = scalar(arg);
                    self.truncated |= truncated;
                    text.push_str(&item);
                    if text.len() >= MAX_MESSAGE {
                        self.truncated |= index + 1 < args.len();
                        break;
                    }
                }
                if text.len() > MAX_MESSAGE || args.len() > MAX_ARGS {
                    text = bounded(&text, MAX_MESSAGE);
                    self.truncated = true;
                }
                if text.is_empty() {
                    return;
                }
                while self.entries.len() >= MAX_ENTRIES || self.bytes + text.len() > MAX_BYTES {
                    let Some(old) = self.entries.pop_front() else {
                        break;
                    };
                    self.bytes -= old.text.len();
                    self.truncated = true;
                }
                self.bytes += text.len();
                self.entries.push_back(Entry { level, text });
            }
            _ => {}
        }
    }
}

fn valid_id(value: &str) -> bool {
    !value.is_empty() && value.len() <= MAX_ID && !value.chars().any(char::is_control)
}
fn now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |time| time.as_secs_f64() * 1000.0)
}
fn bounded(value: &str, limit: usize) -> String {
    if value.len() <= limit {
        return value.into();
    }
    let mut end = limit.saturating_sub(3);
    while !value.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &value[..end])
}
fn scalar(value: &Value) -> (String, bool) {
    if value["type"] == "string" {
        return value["value"]
            .as_str()
            .map(one_line)
            .unwrap_or_else(|| ("[string]".into(), false));
    }
    let text = match value["type"].as_str() {
        Some("boolean") => value["value"]
            .as_bool()
            .map(|value| value.to_string())
            .unwrap_or_else(|| "[boolean]".into()),
        Some("number") if value["value"].is_number() => value["value"].to_string(),
        Some("number") => match value["unserializableValue"].as_str() {
            Some(text @ ("NaN" | "Infinity" | "-Infinity" | "-0")) => text.into(),
            _ => "[number]".into(),
        },
        Some("bigint") => value["unserializableValue"]
            .as_str()
            .filter(|text| {
                text.len() <= MAX_ID
                    && text.strip_suffix('n').is_some_and(|digits| {
                        !digits.strip_prefix('-').unwrap_or(digits).is_empty()
                            && digits
                                .strip_prefix('-')
                                .unwrap_or(digits)
                                .bytes()
                                .all(|byte| byte.is_ascii_digit())
                    })
            })
            .map(str::to_owned)
            .unwrap_or_else(|| "[bigint]".into()),
        Some("object") if value["subtype"] == "null" && value["value"].is_null() => "null".into(),
        Some("object") => "[object]".into(),
        Some("function") => "[function]".into(),
        Some("symbol") => "[symbol]".into(),
        Some("undefined") => "[undefined]".into(),
        _ => "[value]".into(),
    };
    (text, false)
}

fn one_line(value: &str) -> (String, bool) {
    let mut output = String::new();
    for ch in value.chars() {
        match ch {
            '\n' => output.push_str("\\n"),
            '\r' => output.push_str("\\r"),
            '\t' => output.push_str("\\t"),
            ch if ch.is_control() || matches!(ch, '\u{2028}' | '\u{2029}') => {
                output.push_str(&format!("\\u{{{:x}}}", u32::from(ch)))
            }
            ch => output.push(ch),
        }
        if output.len() > MAX_MESSAGE {
            return (bounded(&output, MAX_MESSAGE), true);
        }
    }
    (output, false)
}

#[cfg(windows)]
mod native {
    use super::*;
    use std::{
        cell::RefCell,
        rc::{Rc, Weak},
    };
    use webview2_com::{
        CallDevToolsProtocolMethodCompletedHandler, CoTaskMemPWSTR,
        DevToolsProtocolEventReceivedEventHandler,
        Microsoft::Web::WebView2::Win32::{
            ICoreWebView2, ICoreWebView2DevToolsProtocolEventReceiver,
        },
    };
    use windows::core::{HSTRING, PWSTR};

    /// Removes its fixed event registrations before the owning controller is destroyed.
    pub(crate) struct Subscription {
        state: Weak<RefCell<State>>,
        epoch: u64,
        receivers: Vec<(ICoreWebView2DevToolsProtocolEventReceiver, i64)>,
    }
    impl Drop for Subscription {
        fn drop(&mut self) {
            if let Some(state) = self.state.upgrade() {
                let mut state = state.borrow_mut();
                if state.epoch == self.epoch {
                    state.reset();
                    state.epoch = state.epoch.wrapping_add(1);
                }
            }
            for (receiver, token) in self.receivers.drain(..) {
                if let Err(error) = unsafe { receiver.remove_DevToolsProtocolEventReceived(token) }
                {
                    eprintln!("hydra desktop: console event teardown failed: {error}");
                }
            }
        }
    }

    /// Subscribe to the pinned main frame and verify fixed Page/Runtime enables asynchronously.
    /// Keep the subscription ahead of the WebView field; paused closures must not capture the subscription owner strongly.
    pub(crate) fn attach(
        browser: &ICoreWebView2,
        state: Rc<RefCell<State>>,
        initial_top_frame: &str,
        is_paused: impl Fn() -> bool + 'static,
    ) -> Result<Subscription, String> {
        let epoch = state.borrow_mut().begin(initial_top_frame)?;
        let weak = Rc::downgrade(&state);
        let paused: Rc<dyn Fn() -> bool> = Rc::new(is_paused);
        let mut subscription = Subscription {
            state: weak.clone(),
            epoch,
            receivers: Vec::new(),
        };
        for event in [
            "Page.frameNavigated",
            "Runtime.executionContextCreated",
            "Runtime.executionContextsCleared",
            "Runtime.executionContextDestroyed",
            "Runtime.consoleAPICalled",
        ] {
            let receiver =
                unsafe { browser.GetDevToolsProtocolEventReceiver(&HSTRING::from(event)) }
                    .map_err(|error| error.to_string())?;
            let weak = weak.clone();
            let paused = Rc::clone(&paused);
            let handler =
                DevToolsProtocolEventReceivedEventHandler::create(Box::new(move |_, args| {
                    let (Some(state), Some(args)) = (weak.upgrade(), args) else {
                        return Ok(());
                    };
                    if state.borrow().epoch != epoch {
                        return Ok(());
                    }
                    let paused = paused();
                    if event == "Runtime.consoleAPICalled" && paused {
                        state.borrow_mut().clear();
                        return Ok(());
                    }
                    let mut raw = PWSTR::null();
                    unsafe {
                        args.ParameterObjectAsJson(&mut raw)?;
                    }
                    let _memory = CoTaskMemPWSTR::from(raw);
                    if raw.is_null() {
                        return Ok(());
                    }
                    let wide = unsafe { raw.as_wide() };
                    if wide.len() > MAX_EVENT {
                        return Ok(());
                    }
                    let payload = String::from_utf16_lossy(wide);
                    if payload.len() <= MAX_EVENT {
                        if let Ok(value) = serde_json::from_str::<Value>(&payload) {
                            state.borrow_mut().event(epoch, event, &value, paused);
                        }
                    }
                    Ok(())
                }));
            let mut token = 0;
            unsafe { receiver.add_DevToolsProtocolEventReceived(&handler, &mut token) }
                .map_err(|error| error.to_string())?;
            subscription.receivers.push((receiver, token));
        }
        for method in ["Page.enable", "Runtime.enable"] {
            let weak = weak.clone();
            let handler = CallDevToolsProtocolMethodCompletedHandler::create(Box::new(
                move |status, payload| {
                    if let Some(state) = weak.upgrade() {
                        let success = status.is_ok()
                            && payload.len() <= MAX_ID
                            && serde_json::from_str::<Value>(&payload).is_ok_and(|value| {
                                value.is_object() && value.get("error").is_none()
                            });
                        state.borrow_mut().enable(epoch, method, success);
                    }
                    Ok(())
                },
            ));
            unsafe {
                browser.CallDevToolsProtocolMethod(
                    &HSTRING::from(method),
                    &HSTRING::from("{}"),
                    &handler,
                )
            }
            .map_err(|error| error.to_string())?;
        }
        Ok(subscription)
    }
}
#[cfg(windows)]
pub(crate) use native::{attach, Subscription};

#[cfg(test)]
mod tests {
    use super::*;
    fn state() -> State {
        let mut state = State::default();
        let epoch = state.begin("top").unwrap();
        state.enable(epoch, "Page.enable", true);
        state.enable(epoch, "Runtime.enable", true);
        context(&mut state, 1, "first", "top", true);
        state
    }
    fn event(state: &mut State, name: &str, value: Value) {
        state.event(state.epoch, name, &value, false);
    }
    fn context(state: &mut State, id: i64, unique: &str, frame: &str, default: bool) {
        event(
            state,
            "Runtime.executionContextCreated",
            json!({"context":{"id":id,"uniqueId":unique,"auxData":{"isDefault":default,"frameId":frame}}}),
        );
    }
    fn log(state: &mut State, context: i64, kind: &str, text: &str) {
        event(
            state,
            "Runtime.consoleAPICalled",
            json!({"executionContextId":context,"type":kind,"timestamp":now()+1000.0,
            "args":[{"type":"string","value":text}]}),
        );
    }
    fn text(state: &State, level: &str) -> String {
        state.read(level).unwrap()["message"]
            .as_str()
            .unwrap()
            .into()
    }
    fn navigable() -> State {
        let mut state = state();
        event(&mut state, "Page.frameNavigated", json!({"frame":{"id":"top","loaderId":"loader"}}));
        log(&mut state, 1, "info", "before attachment");
        state
    }
    #[test]
    fn cancelled_navigation_recovers_prior_logs_only_after_exact_current_document_proof() {
        let mut state = navigable();
        state.navigation(7, 3, Some("https://site.test"));
        state.navigation(7, 3, Some("https://site.test"));
        assert!(state.needs_recovery());
        assert!(state.read("info").is_err());
        context(&mut state, 1, "first", "top", true);
        state.recover(7, 3, Some(("top", "loader", "https://site.test")));
        assert_eq!(text(&state, "info"), "[info] before attachment");
        log(&mut state, 1, "info", "after attachment");
        assert!(text(&state, "info").contains("after attachment"));
        assert!(!state.needs_recovery());
    }
    #[test]
    fn recovery_consumes_stale_and_unknown_proofs_without_restoring_prior_logs() {
        for (document, revision, proof) in [
            (8, 3, Some(("top", "loader", "https://site.test"))),
            (7, 4, Some(("top", "loader", "https://site.test"))),
            (7, 3, Some(("other", "loader", "https://site.test"))),
            (7, 3, Some(("top", "next", "https://site.test"))),
            (7, 3, Some(("top", "loader", "https://other.test"))),
            (7, 3, None),
        ] {
            let mut state = navigable();
            state.navigation(7, 3, Some("https://site.test"));
            state.recover(document, revision, proof);
            assert!(state.checkpoint.is_none());
            assert!(state.entries.is_empty());
            assert!(state.read("info").is_err());
        }
        let mut state = navigable();
        state.navigation(7, 3, None);
        assert!(!state.needs_recovery());
    }
    #[test]
    fn committed_navigation_discards_the_checkpoint_and_retains_early_new_document_logs() {
        let mut state = navigable();
        state.navigation(7, 3, Some("https://site.test"));
        context(&mut state, 2, "next", "top", true);
        log(&mut state, 2, "info", "early new document");
        event(&mut state, "Page.frameNavigated", json!({"frame":{"id":"top","loaderId":"next-loader"}}));
        state.recover(7, 3, Some(("top", "loader", "https://site.test")));
        assert_eq!(text(&state, "info"), "[info] early new document");
        log(&mut state, 1, "error", "late old document");
        assert!(!text(&state, "info").contains("late old"));
    }
    #[test]
    fn context_destruction_commit_and_unknown_main_frame_prevent_recovery() {
        for (name, payload) in [
            ("Runtime.executionContextDestroyed", json!({"executionContextId":1,"executionContextUniqueId":"first"})),
            ("Runtime.executionContextDestroyed", json!({})),
            ("Runtime.executionContextCreated", json!({"context":{"auxData":{"isDefault":true,"frameId":"top"}}})),
            ("Runtime.executionContextsCleared", json!({})),
            ("Page.frameNavigated", json!({"frame":{"id":"top","loaderId":"next-loader"}})),
            ("Page.frameNavigated", json!({"frame":{"id":"top"}})),
        ] {
            let mut state = navigable();
            state.navigation(7, 3, Some("https://site.test"));
            event(&mut state, name, payload);
            state.recover(7, 3, Some(("top", "loader", "https://site.test")));
            assert!(state.checkpoint.is_none());
            assert!(state.entries.is_empty());
        }
    }
    #[test]
    fn takeover_clear_and_subscription_restart_discard_saved_console_evidence() {
        for operation in ["clear", "paused", "restart"] {
            let mut state = navigable();
            state.navigation(7, 3, Some("https://site.test"));
            match operation {
                "clear" => state.clear(),
                "paused" => state.event(state.epoch, "Runtime.consoleAPICalled", &json!({}), true),
                _ => { state.begin("top").unwrap(); }
            }
            state.recover(7, 3, Some(("top", "loader", "https://site.test")));
            assert!(state.checkpoint.is_none());
            assert!(state.entries.is_empty());
            assert!(state.context.is_none());
        }
    }
    #[test]
    fn keeps_only_the_default_top_document_and_requested_severity_or_higher() {
        let mut state = state();
        context(&mut state, 2, "iframe", "child", true);
        context(&mut state, 3, "world", "top", false);
        log(&mut state, 2, "error", "private child");
        log(&mut state, 3, "error", "isolated world");
        for kind in ["debug", "log", "warn", "error"] {
            log(&mut state, 1, kind, kind);
        }
        assert_eq!(text(&state, "warning"), "[warning] warn\n[error] error");
        assert!(!text(&state, "debug").contains("private"));
        assert!(!text(&state, "debug").contains("isolated"));
        assert!(text(&state, "debug").contains("[info] log"));
        assert!(state.read("trace").is_err());
    }
    #[test]
    fn navigation_drops_old_contexts_and_keeps_early_inline_messages_until_frame_confirmation() {
        let mut state = state();
        log(&mut state, 1, "error", "old");
        state.reset();
        log(&mut state, 1, "error", "late old");
        context(&mut state, 1, "first", "top", true);
        assert!(state.context.is_none());
        context(&mut state, 4, "next", "top", true);
        log(&mut state, 4, "info", "first inline");
        assert!(state.read("debug").is_err());
        event(
            &mut state,
            "Page.frameNavigated",
            json!({"frame":{"id":"top","loaderId":"next-loader"}}),
        );
        assert_eq!(text(&state, "debug"), "[info] first inline");
        log(&mut state, 1, "error", "stale");
        assert!(!text(&state, "debug").contains("stale"));
    }
    #[test]
    fn missing_provenance_new_frames_and_destroyed_contexts_cannot_keep_old_evidence() {
        let mut missing = State::default();
        context(&mut missing, 1, "unknown", "top", true);
        log(&mut missing, 1, "error", "secret");
        assert!(missing.read("debug").is_err());
        assert!(missing.entries.is_empty());
        let mut state = state();
        log(&mut state, 1, "error", "previous");
        event(
            &mut state,
            "Page.frameNavigated",
            json!({"frame":{"id":"new-top","loaderId":"new-loader"}}),
        );
        context(&mut state, 2, "next", "top", true);
        log(&mut state, 1, "error", "late");
        assert!(state.entries.is_empty());
        context(&mut state, 3, "current", "new-top", true);
        log(&mut state, 3, "info", "current");
        event(
            &mut state,
            "Runtime.executionContextDestroyed",
            json!({"executionContextId":3,"executionContextUniqueId":"old-unique"}),
        );
        assert!(text(&state, "debug").contains("current"));
        event(
            &mut state,
            "Runtime.executionContextDestroyed",
            json!({"executionContextId":3,"executionContextUniqueId":"current"}),
        );
        assert!(state.entries.is_empty());
        log(&mut state, 3, "error", "destroyed");
        assert!(state.entries.is_empty());
    }
    #[test]
    fn takeover_discards_private_logs_and_clear_rejects_delayed_pre_return_messages() {
        let mut state = state();
        log(&mut state, 1, "error", "before takeover");
        let epoch = state.epoch;
        state.event(
            epoch,
            "Runtime.consoleAPICalled",
            &json!({"executionContextId":1,"type":"error","timestamp":now()+1000.0,
            "args":[{"type":"string","value":"private takeover"}]}),
            true,
        );
        assert!(state.entries.is_empty());
        assert!(state.context.is_some());
        let private_time = now() - 1.0;
        state.clear();
        event(
            &mut state,
            "Runtime.consoleAPICalled",
            json!({"executionContextId":1,"type":"error","timestamp":private_time,
            "args":[{"type":"string","value":"delayed private"}]}),
        );
        log(&mut state, 1, "info", "returned");
        assert_eq!(text(&state, "debug"), "[info] returned");
    }
    #[test]
    fn object_previews_and_descriptions_never_expand_into_evidence() {
        let mut state = state();
        event(
            &mut state,
            "Runtime.consoleAPICalled",
            json!({"executionContextId":1,"type":"log","timestamp":now()+1000.0,"args":[
            {"type":"object","description":"SECRET","preview":{"properties":[{"value":"SECRET"}]}},
            {"type":"function","description":"SECRET"},{"type":"symbol","description":"SECRET"},
            {"type":"object","subtype":"null","value":null},{"type":"boolean","value":true},
            {"type":"number","unserializableValue":"NaN"},{"type":"bigint","unserializableValue":"123n"}]}),
        );
        assert_eq!(
            text(&state, "debug"),
            "[info] [object] [function] [symbol] null true NaN 123n"
        );
    }
    #[test]
    fn ring_messages_and_reads_are_utf8_bounded() {
        let mut state = state();
        for _ in 0..200 {
            log(&mut state, 1, "error", &"🦀".repeat(2048));
        }
        assert!(state.entries.len() <= MAX_ENTRIES);
        assert!(state.bytes <= MAX_BYTES);
        assert!(state
            .entries
            .iter()
            .all(|entry| entry.text.len() <= MAX_MESSAGE));
        let text = text(&state, "debug");
        assert!(text.len() <= MAX_READ + 64);
        assert!(text.contains("truncated"));
    }
    #[test]
    fn attachment_epochs_and_async_enable_failures_remain_fail_closed() {
        let mut state = state();
        let old = state.epoch;
        let current = state.begin("top").unwrap();
        state.event(old,"Runtime.executionContextCreated",&json!({"context":{"id":7,"uniqueId":"stale","auxData":{"isDefault":true,"frameId":"top"}}}),false);
        assert!(state.context.is_none());
        assert!(state.read("debug").unwrap_err().contains("initializing"));
        state.enable(old, "Page.enable", true);
        assert_eq!(state.pending, 2);
        state.enable(current, "Page.enable", true);
        state.enable(current, "Runtime.enable", false);
        assert!(state.read("debug").unwrap_err().contains("Runtime.enable"));
    }
    #[test]
    fn missing_context_ids_and_isolated_context_metadata_cannot_admit_console_events() {
        let mut state = state();
        event(&mut state, "Runtime.executionContextsCleared", json!({}));
        event(
            &mut state,
            "Runtime.consoleAPICalled",
            json!({"type":"error","timestamp":now()+1000.0,
            "args":[{"type":"string","value":"missing context"}]}),
        );
        event(
            &mut state,
            "Runtime.executionContextCreated",
            json!({"context":{"id":2,"uniqueId":"isolated", "auxData":{
            "isDefault":true,"type":"isolated","frameId":"top"}}}),
        );
        log(&mut state, 2, "error", "isolated");
        assert!(state.entries.is_empty());
        assert_eq!(text(&state, "debug"), "No retained console messages.");
    }
    #[test]
    fn control_bytes_cannot_inject_extra_records_or_terminal_controls() {
        let mut state = state();
        log(
            &mut state,
            1,
            "info",
            "line\n[error] forged\r\t\u{1b}\u{85}\u{2028}\u{2029}",
        );
        assert_eq!(
            text(&state, "debug"),
            "[info] line\\n[error] forged\\r\\t\\u{1b}\\u{85}\\u{2028}\\u{2029}"
        );
        assert_eq!(text(&state, "debug").lines().count(), 1);
    }
}

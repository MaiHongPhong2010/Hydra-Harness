//! The current Agent call remains revocable while WebView2 pumps nested events.
use super::{Request, Signals};
use std::{cell::RefCell, rc::Rc};

#[path = "browser_action_authority.rs"]
mod authority;
use authority::{Authority, Identity, Intervention, Registry, Revoked};

struct Active {
    signals: Rc<Signals>,
    wakeup: RefCell<Option<Box<dyn FnOnce(String)>>>,
}

thread_local! {
    static RUNNING: RefCell<Registry<Rc<Active>>> = RefCell::default();
}

pub(super) struct WindowLease(String);
impl WindowLease {
    pub fn new(window: &str) -> Result<Self, String> {
        RUNNING
            .with_borrow_mut(|running| running.begin(window))
            .map_err(str::to_owned)?;
        Ok(Self(window.into()))
    }
}
impl Drop for WindowLease {
    fn drop(&mut self) {
        let finished = RUNNING.with_borrow_mut(|running| running.finish(&self.0));
        for action in finished {
            action();
        }
    }
}

pub(super) fn bind(
    window: &str,
    session: &str,
    connection: &str,
    call: u64,
    tab: u32,
    signals: Rc<Signals>,
) -> Result<(), String> {
    let identity = Identity {
        window: window.into(),
        session: session.into(),
        connection: connection.into(),
        call,
        tab,
        document: signals.document.get(),
    };
    RUNNING
        .with_borrow_mut(|running| {
            running.bind(
                identity,
                Rc::new(Active {
                    signals,
                    wakeup: RefCell::new(None),
                }),
            )
        })
        .map(|_| ())
        .map_err(str::to_owned)
}

fn current(signals: &Signals) -> Option<(Rc<Authority>, Rc<Active>)> {
    RUNNING.with_borrow(|running| {
        running
            .values()
            .find(|running| std::ptr::eq(running.data.signals.as_ref(), signals))
            .map(|running| (running.authority.clone(), running.data.clone()))
    })
}

pub(super) const TAKEOVER_MESSAGE: &str = "The user took over this Browser. Wait for them to return control.";

fn message(reason: Revoked) -> &'static str {
    match reason {
        Revoked::Takeover => TAKEOVER_MESSAGE,
        Revoked::SessionChanged => "The owning conversation changed. Observe its Browser again.",
        Revoked::TabClosed | Revoked::WindowClosed => "Agent Browser tab has closed",
        Revoked::Disconnected => "The Agent Browser connection has closed",
        Revoked::Cancelled => "Browser action cancelled",
        Revoked::Finished => "Browser action is no longer running",
    }
}

pub(super) struct Guard {
    authority: Rc<Authority>,
    active: Rc<Active>,
}
impl Guard {
    pub fn check_control(&self) -> Result<(), String> {
        if let Some(reason) = self.authority.reason() {
            return Err(message(reason).into());
        }
        if self.active.signals.paused.get() {
            return Err(message(Revoked::Takeover).into());
        }
        Ok(())
    }

    pub fn check(&self) -> Result<(), String> {
        self.check_control()?;
        if self.authority.identity.document != self.active.signals.document.get() {
            return Err("Browser document changed; observe the page again".into());
        }
        Ok(())
    }
}

pub(super) fn guard(signals: &Signals) -> Result<Guard, String> {
    current(signals)
        .map(|(authority, active)| Guard { authority, active })
        .ok_or_else(|| message(Revoked::Finished).into())
}

pub(super) fn check(signals: &Signals) -> Result<(), String> {
    guard(signals)?.check()
}

// Revoked calls can still deliver native callbacks before their registry entry finishes.
pub(super) fn blocks_native_menu(signals: &Signals, agent: bool) -> bool {
    agent && (!signals.paused.get() || current(signals).is_some())
}

pub(super) fn check_window(window: &str) -> Result<(), String> {
    let target = RUNNING.with_borrow(|running| {
        running
            .get(window)
            .map(|running| (running.authority.clone(), running.data.signals.clone()))
    });
    if let Some((authority, signals)) = target {
        if let Some(reason) = authority.reason() {
            return Err(message(reason).into());
        }
        if signals.paused.get() {
            return Err(message(Revoked::Takeover).into());
        }
    }
    Ok(())
}

pub(super) fn wake_on_revoke(signals: &Signals, wakeup: Option<Box<dyn FnOnce(String)>>) {
    if let Some((_, active)) = current(signals) {
        *active.wakeup.borrow_mut() = wakeup;
    }
}

fn revoke(authority: Rc<Authority>, active: Rc<Active>, reason: Revoked) {
    authority.revoke(reason);
    if reason == Revoked::Takeover {
        if !active.signals.paused.replace(true) {
            active.signals.clear_agent_console();
            active.signals.dialog.cancel();
        }
    } else if !active.signals.paused.get() {
        active.signals.dialog.cancel();
    }
    let wakeup = active.wakeup.borrow_mut().take();
    if let Some(wakeup) = wakeup {
        wakeup(message(reason).into());
    }
}

pub(super) fn cancel(window: &str, session: &str, connection: &str, call: Option<u64>) {
    let target = RUNNING.with_borrow(|running| {
        running
            .get(window)
            .filter(|running| {
                call.is_some_and(|call| {
                    running
                        .authority
                        .matches_cancel(window, session, connection, call)
                })
            })
            .map(|running| (running.authority.clone(), running.data.clone()))
    });
    if let Some((authority, active)) = target {
        revoke(authority, active, Revoked::Cancelled);
    }
}

pub(super) fn disconnect(window: &str, session: &str, connection: &str) {
    let target = RUNNING.with_borrow(|running| {
        running
            .get(window)
            .filter(|running| {
                running.authority.identity.session == session
                    && running.authority.identity.connection == connection
            })
            .map(|running| (running.authority.clone(), running.data.clone()))
    });
    if let Some((authority, active)) = target {
        revoke(authority, active, Revoked::Disconnected);
    }
}

pub(super) fn close_window(window: &str) {
    let target = RUNNING.with_borrow(|running| {
        running
            .get(window)
            .map(|running| (running.authority.clone(), running.data.clone()))
    });
    if let Some((authority, active)) = target {
        revoke(authority, active, Revoked::WindowClosed);
    }
}

pub(super) fn intercept_ui(window: &str, request: &Request) {
    let target = RUNNING.with_borrow(|running| {
        running
            .get(window)
            .map(|running| (running.authority.clone(), running.data.clone()))
    });
    if let Some((authority, active)) = target {
        let intervention = match request {
            Request::AgentPaused { tab, paused: true } => Intervention::Takeover(*tab),
            Request::BindSession { session } => Intervention::Session(session.as_deref()),
            Request::Close { tab } => Intervention::CloseTab(*tab),
            _ => Intervention::Other,
        };
        let reason = authority.intervention(intervention);
        if let Some(reason) = reason {
            revoke(authority, active, reason);
        }
    }
}

pub(super) fn defer(window: &str, action: Box<dyn FnOnce()>) -> Result<(), Box<dyn FnOnce()>> {
    RUNNING.with_borrow_mut(|running| running.defer(window, action))
}

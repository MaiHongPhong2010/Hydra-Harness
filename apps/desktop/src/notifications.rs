//! Native Linux notification delivery and session activation.
use crate::{notification_request::{self, Delivery, Request, HISTORY_LIMIT}, session_windows};
use gtk::{gio, glib, prelude::*};
use std::{collections::{HashMap, VecDeque}, sync::{Arc, Mutex}};
use tauri::{AppHandle, Manager, State, WebviewWindow, Wry};

const SERVICE: &str = "org.freedesktop.Notifications";
const OBJECT: &str = "/org/freedesktop/Notifications";
struct Record {
    id: String,
    session: String,
    notice: Option<(String, u32)>,
}

#[derive(Default)]
struct Runtime {
    proxy: Mutex<Option<(gio::DBusProxy, glib::SignalHandlerId)>>,
    deliveries: Mutex<VecDeque<Record>>,
}

pub struct Notifications(Arc<Runtime>);

pub fn initialize(app: &AppHandle<Wry>) -> tauri::Result<()> {
    notification_request::authorize(app)?;
    let runtime = Arc::new(Runtime::default());
    app.manage(Notifications(runtime.clone()));
    let app = app.clone();
    glib::MainContext::default().spawn_local(async move {
        let Ok(proxy) = gio::DBusProxy::for_bus_future(
            gio::BusType::Session,
            gio::DBusProxyFlags::DO_NOT_AUTO_START | gio::DBusProxyFlags::DO_NOT_LOAD_PROPERTIES,
            None, SERVICE, OBJECT, SERVICE,
        ).await else { return };
        let weak = Arc::downgrade(&runtime);
        let signal = proxy.connect_g_signal(move |_, sender, member, message| {
            let (Some(runtime), Some(sender)) = (weak.upgrade(), sender) else { return };
            if let Some(session) = runtime.signal(sender, member, message) {
                if let Err(error) = session_windows::open(&app, &session) {
                    eprintln!("hydra desktop: cannot open notification chat: {error}");
                }
            }
        });
        if let Ok(mut owner) = runtime.proxy.lock() {
            *owner = Some((proxy, signal));
        };
    });
    Ok(())
}

pub fn available(app: &AppHandle<Wry>) -> bool {
    app.state::<Notifications>().0.proxy.lock().ok()
        .and_then(|entry| entry.as_ref()?.0.name_owner()).is_some()
}

#[tauri::command]
pub async fn native_notify(window: WebviewWindow, state: State<'_, Notifications>, request: Request) -> Result<Delivery, String> {
    request.validate(&window)?;
    if request.suppressed(&window) {
        return Ok(Delivery::skipped("Completion policy"));
    }
    let runtime = state.0.clone();
    tauri::async_runtime::spawn_blocking(move || runtime.deliver(request))
        .await.map_err(|error| error.to_string())?
}

impl Runtime {
    fn signal(&self, sender: &str, member: &str, message: &glib::Variant) -> Option<String> {
        let (id, clicked) = match member {
            "ActionInvoked" => {
                let (id, action) = message.get::<(u32, String)>()?;
                if action != "default" { return None }
                (id, true)
            }
            "NotificationClosed" => (message.get::<(u32, u32)>()?.0, false),
            _ => return None,
        };
        let mut deliveries = self.deliveries.lock().ok()?;
        let record = deliveries.iter_mut().find(|record| record.notice.as_ref()
            .is_some_and(|(owner, notice)| owner == sender && *notice == id))?;
        record.notice = None;
        let session = std::mem::take(&mut record.session);
        clicked.then_some(session)
    }

    fn deliver(&self, request: Request) -> Result<Delivery, String> {
        let proxy = self.proxy.lock().map_err(|_| "notifications are unavailable")?
            .as_ref().map(|(proxy, _)| proxy.clone());
        let Some(proxy) = proxy else { return Ok(Delivery::skipped("Notifications are unavailable")) };
        let Some(owner) = proxy.name_owner() else { return Ok(Delivery::skipped("Notifications are unavailable")) };
        {
            let mut deliveries = self.deliveries.lock().map_err(|_| "notifications are unavailable")?;
            if deliveries.iter().any(|record| record.id == request.id) {
                return Ok(Delivery::skipped("Already delivered"));
            }
            // Retire completed records first. Keep live dialog targets and in-flight claims.
            if deliveries.len() == HISTORY_LIMIT {
                let stale = deliveries.iter().position(|record| record.session.is_empty()
                    || record.notice.as_ref().is_some_and(|(sender, _)| sender != owner.as_str()));
                let Some(stale) = stale else { return Err("Too many outstanding notifications".into()) };
                deliveries.remove(stale);
            }
            deliveries.push_back(Record { id: request.id.clone(), session: request.session_id, notice: None });
        }
        let connection = proxy.connection();
        // Pin both calls and the click target to this daemon instance.
        let call = |method, args: Option<&glib::Variant>| connection.call_sync(
            Some(owner.as_str()), OBJECT, SERVICE, method, args, None,
            gio::DBusCallFlags::NO_AUTO_START, 5000, gio::Cancellable::NONE,
        ).map_err(|error| format!("Notification delivery failed: {error}"));
        let result = (|| {
            let (capabilities,) = call("GetCapabilities", None)?.get::<(Vec<String>,)>()
                .ok_or("Invalid notification capability response")?;
            let body = if capabilities.iter().any(|capability| capability == "body-markup") {
                glib::markup_escape_text(&request.body).to_string()
            } else { request.body };
            let hints: HashMap<&str, glib::Variant> = HashMap::from([("suppress-sound", request.silent.to_variant())]);
            let args = (
                "Hydra Harness", 0u32, "", request.title, body,
                vec!["default", "Open chat"], hints, -1i32,
            ).to_variant();
            let (id,) = call("Notify", Some(&args))?.get::<(u32,)>().ok_or("Invalid notification reply")?;
            if id == 0 { return Err("Invalid notification ID".into()) }
            Ok((owner.to_string(), id))
        })();
        let mut deliveries = self.deliveries.lock().map_err(|_| "notifications are unavailable")?;
        if let Some(record) = deliveries.iter_mut().find(|record| record.id == request.id) {
            match &result {
                Ok(notice) => record.notice = Some(notice.clone()),
                Err(_) => record.session.clear(),
            }
        }
        result.map(|_| Delivery::accepted())
    }
}

pub fn close_all(app: &AppHandle<Wry>) {
    let runtime = &app.state::<Notifications>().inner().0;
    let proxy = runtime.proxy.lock().ok().and_then(|mut entry| entry.take());
    let Some((proxy, signal)) = proxy else { return };
    proxy.disconnect(signal);
    let Some(owner) = proxy.name_owner() else { return };
    let Ok(mut deliveries) = runtime.deliveries.lock() else { return };
    let connection = proxy.connection();
    let mut queued = false;
    for (sender, id) in deliveries.drain(..).filter_map(|record| record.notice) {
        if sender != owner.as_str() { continue }
        let message = gio::DBusMessage::new_method_call(Some(&sender), OBJECT, Some(SERVICE), "CloseNotification");
        message.set_body(&(id,).to_variant());
        message.set_flags(gio::DBusMessageFlags::NO_REPLY_EXPECTED | gio::DBusMessageFlags::NO_AUTO_START);
        queued |= connection.send_message(&message, gio::DBusSendMessageFlags::NONE).is_ok();
    }
    // Wait at most 500ms for the bus to receive the queued close messages.
    if queued {
        let _ = connection.call_sync(Some("org.freedesktop.DBus"), "/org/freedesktop/DBus", "org.freedesktop.DBus",
            "GetId", None, None, gio::DBusCallFlags::NONE, 500, gio::Cancellable::NONE);
    }
}

pub fn smoke_activation(app: AppHandle<Wry>, session_id: String) {
    glib::MainContext::default().spawn_local(async move {
        for _ in 0..150 {
            let opened = app.webview_windows().into_values()
                .filter(|window| window.label().starts_with("session-popout-"))
                .any(|window| window.url().is_ok_and(|url| url.query_pairs()
                    .any(|(key, value)| key == "session" && value == session_id)));
            if opened {
                println!("hydra desktop rust: native notification delivery and chat activation passed");
                app.exit(0);
                return;
            }
            glib::timeout_future(std::time::Duration::from_millis(50)).await;
        }
        eprintln!("hydra desktop rust: notification default action did not open its chat");
        app.exit(1);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_retained_daemon_and_default_action_can_consume_a_click() {
        let runtime = Runtime::default();
        runtime.deliveries.lock().unwrap().push_back(Record {
            id: "test".into(), session: "session-test".into(), notice: Some((":1.20".into(), 1)),
        });
        let click = (1u32, "default").to_variant();
        assert_eq!(runtime.signal(":1.30", "ActionInvoked", &click), None);
        assert_eq!(runtime.signal(":1.20", "ActionInvoked", &(1u32, "other").to_variant()), None);
        assert_eq!(runtime.signal(":1.20", "ActionInvoked", &click).as_deref(), Some("session-test"));
        assert_eq!(runtime.signal(":1.20", "ActionInvoked", &click), None);
    }
}

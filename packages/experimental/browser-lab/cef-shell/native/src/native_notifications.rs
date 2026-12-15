use crate::DesktopEvent;
use serde_json::{Value, json};
use std::io;
use tao::event_loop::EventLoopProxy;

pub(crate) struct NativeNotifications {
    #[cfg(windows)]
    platform: windows_toasts::Toasts,
}

impl NativeNotifications {
    pub(crate) fn new(events: EventLoopProxy<DesktopEvent>) -> Self {
        #[cfg(not(windows))]
        let _ = events;
        Self {
            #[cfg(windows)]
            platform: windows_toasts::Toasts::new(events),
        }
    }

    pub(crate) fn supported(&self) -> bool {
        #[cfg(windows)]
        return crate::windows_identity::toast_shortcut_exists();
        #[cfg(not(windows))]
        false
    }

    pub(crate) fn deliver(&mut self, value: &Value, foreground: bool) -> io::Result<Value> {
        let incoming = Notification::parse(value)?;
        if incoming.completion
            && (incoming.policy == "never" || (incoming.policy == "background" && foreground))
        {
            return Ok(json!({"delivered":false,"reason":"Completion policy"}));
        }
        #[cfg(windows)]
        {
            if !self.supported() {
                return Ok(
                    json!({"delivered":false,"reason":"Windows needs the installed Hydra Start menu shortcut"}),
                );
            }
            self.platform.deliver(incoming)
        }
        #[cfg(not(windows))]
        Ok(json!({"delivered":false,"reason":"Notifications are unavailable"}))
    }

    pub(crate) fn closed(&mut self, id: &str) {
        #[cfg(windows)]
        self.platform.closed(id);
        #[cfg(not(windows))]
        let _ = id;
    }
}

#[cfg_attr(not(windows), allow(dead_code))]
struct Notification<'a> {
    id: &'a str,
    session: &'a str,
    title: &'a str,
    body: &'a str,
    silent: bool,
    completion: bool,
    policy: &'a str,
}

impl<'a> Notification<'a> {
    fn parse(value: &'a Value) -> io::Result<Self> {
        let invalid = || io::Error::other("Invalid notification");
        let field = |name: &str, max| {
            value[name]
                .as_str()
                .filter(|s| !s.contains('\0') && s.encode_utf16().count() <= max)
                .ok_or_else(invalid)
        };
        let completion = match value["kind"].as_str() {
            Some("completion") => true,
            Some("question") => false,
            _ => return Err(invalid()),
        };
        let policy = value["completionPolicy"]
            .as_str()
            .filter(|policy| matches!(*policy, "never" | "background" | "always"))
            .ok_or_else(invalid)?;
        let id = field("id", 512)?;
        let session = field("sessionId", 256)?;
        if id.is_empty() || session.is_empty() {
            return Err(invalid());
        }
        Ok(Self {
            id,
            session,
            title: field("title", 256)?,
            body: field("body", 2048)?,
            completion,
            policy,
            silent: value["silent"].as_bool().ok_or_else(invalid)?,
        })
    }
}

#[cfg(windows)]
mod windows_toasts {
    use super::Notification;
    use crate::{DesktopEvent, windows_identity::APP_ID};
    use serde_json::{Value, json};
    use std::{
        collections::{HashMap, HashSet, VecDeque},
        io,
    };
    use tao::event_loop::EventLoopProxy;
    use windows::Data::Xml::Dom::XmlDocument;
    use windows::Foundation::TypedEventHandler;
    use windows::UI::Notifications::{
        ToastDismissedEventArgs, ToastFailedEventArgs, ToastNotification, ToastNotificationManager,
        ToastNotifier,
    };
    use windows::Win32::System::WinRT::{RO_INIT_SINGLETHREADED, RoInitialize, RoUninitialize};
    use windows::core::{HSTRING, IInspectable};

    const MAX_DELIVERED: usize = 4096;

    pub(super) struct Toasts {
        events: EventLoopProxy<DesktopEvent>,
        active: HashMap<String, ActiveToast>,
        delivered: HashSet<String>,
        order: VecDeque<String>,
        notifier: Option<ToastNotifier>,
        apartment: Option<Apartment>,
    }

    struct ActiveToast {
        toast: ToastNotification,
        active: i64,
        dismissed: i64,
        failed: i64,
    }

    struct Apartment;

    impl Drop for Apartment {
        fn drop(&mut self) {
            unsafe { RoUninitialize() }
        }
    }

    impl Toasts {
        pub(super) fn new(events: EventLoopProxy<DesktopEvent>) -> Self {
            Self {
                events,
                active: HashMap::new(),
                delivered: HashSet::new(),
                order: VecDeque::new(),
                notifier: None,
                apartment: None,
            }
        }

        pub(super) fn deliver(&mut self, notification: Notification<'_>) -> io::Result<Value> {
            if self.delivered.contains(notification.id) {
                return Ok(json!({"delivered":false,"reason":"Already delivered"}));
            }
            if self.notifier.is_none() {
                if self.apartment.is_none() {
                    unsafe { RoInitialize(RO_INIT_SINGLETHREADED) }.map_err(io::Error::other)?;
                    self.apartment = Some(Apartment);
                }
                self.notifier = Some(
                    ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(APP_ID))
                        .map_err(|error| {
                            io::Error::other(format!("Create Windows toast notifier: {error}"))
                        })?,
                );
            }
            let notifier = self
                .notifier
                .as_ref()
                .expect("toast notifier was initialized");
            let document = XmlDocument::new().map_err(io::Error::other)?;
            let audio = if notification.silent {
                "<audio silent=\"true\"/>"
            } else {
                ""
            };
            let xml = HSTRING::from(format!(
                "<toast><visual><binding template=\"ToastGeneric\"><text>{}</text><text>{}</text></binding></visual>{audio}</toast>",
                escape(notification.title),
                escape(notification.body)
            ));
            document.LoadXml(&xml).map_err(io::Error::other)?;
            let toast =
                ToastNotification::CreateToastNotification(&document).map_err(io::Error::other)?;
            let events = self.events.clone();
            let id = notification.id.to_owned();
            let session = notification.session.to_owned();
            let clicked = toast
                .Activated(&TypedEventHandler::<ToastNotification, IInspectable>::new(
                    move |_, _| {
                        let _ = events.send_event(DesktopEvent::ToastActivated {
                            id: id.clone(),
                            session: session.clone(),
                        });
                        Ok(())
                    },
                ))
                .map_err(io::Error::other)?;
            let events = self.events.clone();
            let id = notification.id.to_owned();
            let dismissed = toast
                .Dismissed(&TypedEventHandler::<
                    ToastNotification,
                    ToastDismissedEventArgs,
                >::new(move |_, _| {
                    let _ = events.send_event(DesktopEvent::ToastClosed(id.clone()));
                    Ok(())
                }))
                .map_err(io::Error::other)?;
            let events = self.events.clone();
            let id = notification.id.to_owned();
            let failed = toast
                .Failed(
                    &TypedEventHandler::<ToastNotification, ToastFailedEventArgs>::new(
                        move |_, _| {
                            let _ = events.send_event(DesktopEvent::ToastClosed(id.clone()));
                            Ok(())
                        },
                    ),
                )
                .map_err(io::Error::other)?;
            let toast = ActiveToast {
                toast,
                active: clicked,
                dismissed,
                failed,
            };
            notifier
                .Show(&toast.toast)
                .map_err(|error| io::Error::other(format!("Show Windows toast: {error}")))?;
            self.active.insert(notification.id.to_owned(), toast);
            self.delivered.insert(notification.id.to_owned());
            self.order.push_back(notification.id.to_owned());
            if self.order.len() > MAX_DELIVERED
                && let Some(old) = self.order.pop_front()
            {
                if let Some(toast) = self.active.remove(&old) {
                    let _ = notifier.Hide(&toast.toast);
                }
                self.delivered.remove(&old);
            }
            Ok(json!({"delivered":true}))
        }

        pub(super) fn closed(&mut self, id: &str) {
            self.active.remove(id);
        }
    }

    impl Drop for Toasts {
        fn drop(&mut self) {
            if let Some(notifier) = &self.notifier {
                for (_, toast) in self.active.drain() {
                    let _ = notifier.Hide(&toast.toast);
                }
            }
        }
    }

    impl Drop for ActiveToast {
        fn drop(&mut self) {
            let _ = self.toast.RemoveActivated(self.active);
            let _ = self.toast.RemoveDismissed(self.dismissed);
            let _ = self.toast.RemoveFailed(self.failed);
        }
    }

    fn escape(value: &str) -> String {
        value
            .chars()
            .filter(|ch| !ch.is_control() || matches!(ch, '\t' | '\n' | '\r'))
            .collect::<String>()
            .replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
    }

    #[cfg(test)]
    mod tests {
        #[test]
        fn notification_text_cannot_inject_toast_elements() {
            assert_eq!(
                super::escape("<action>&green\u{001b}\n"),
                "&lt;action&gt;&amp;green\n"
            );
        }
    }
}

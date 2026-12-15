//! Notification Center delivery for the bundled desktop app.

use crate::{
    notification_request::{self, Delivery, Request, HISTORY_LIMIT},
    session_windows,
};
use block2::{DynBlock, RcBlock};
use dispatch2::DispatchQueue;
use objc2::{
    define_class,
    rc::Retained,
    runtime::{Bool, ProtocolObject},
    ClassType,
};
use objc2_foundation::{NSArray, NSBundle, NSError, NSObject, NSObjectProtocol, NSString};
use objc2_user_notifications::{
    UNAuthorizationOptions, UNAuthorizationStatus, UNMutableNotificationContent, UNNotification,
    UNNotificationDefaultActionIdentifier, UNNotificationPresentationOptions,
    UNNotificationRequest, UNNotificationResponse, UNNotificationSettings, UNNotificationSound,
    UNUserNotificationCenter, UNUserNotificationCenterDelegate,
};
use std::{cell::RefCell, collections::VecDeque, ptr::NonNull, time::Duration};
use tauri::{AppHandle, Manager, Url, WebviewWindow, Wry};
use tokio::sync::mpsc;

thread_local! {
    static BACKEND: RefCell<Option<Backend>> = const { RefCell::new(None) };
}

struct Notifications(bool);
struct Backend {
    app: AppHandle<Wry>,
    center: Retained<UNUserNotificationCenter>,
    _delegate: Retained<NotificationDelegate>,
    notices: VecDeque<Record>,
}

struct Record {
    event: String,
    identifier: String,
    session: Option<String>,
}

define_class!(
    #[unsafe(super = NSObject)]
    #[name = "HydraNotificationCenterDelegate"]
    struct NotificationDelegate;

    unsafe impl NSObjectProtocol for NotificationDelegate {}

    unsafe impl UNUserNotificationCenterDelegate for NotificationDelegate {
        #[unsafe(method(userNotificationCenter:willPresentNotification:withCompletionHandler:))]
        fn present(
            &self,
            _center: &UNUserNotificationCenter,
            notice: &UNNotification,
            completion: &DynBlock<dyn Fn(UNNotificationPresentationOptions)>,
        ) {
            let mut options =
                UNNotificationPresentationOptions::Banner | UNNotificationPresentationOptions::List;
            if notice.request().content().sound().is_some() {
                options |= UNNotificationPresentationOptions::Sound;
            }
            completion.call((options,));
        }

        #[unsafe(method(userNotificationCenter:didReceiveNotificationResponse:withCompletionHandler:))]
        fn respond(
            &self,
            _center: &UNUserNotificationCenter,
            response: &UNNotificationResponse,
            completion: &DynBlock<dyn Fn()>,
        ) {
            if response
                .actionIdentifier()
                .isEqualToString(unsafe { UNNotificationDefaultActionIdentifier })
            {
                let identifier = response.notification().request().identifier().to_string();
                DispatchQueue::main().exec_async(move || {
                    let target = BACKEND.with_borrow_mut(|backend| {
                        let backend = backend.as_mut()?;
                        let session = take_session(&mut backend.notices, &identifier)?;
                        backend.remove([identifier]);
                        Some((backend.app.clone(), session))
                    });
                    if let Some((app, session)) = target {
                        if let Err(error) = session_windows::open(&app, &session) {
                            eprintln!("hydra desktop: cannot open notification chat: {error}");
                        }
                    }
                });
            }
            completion.call(());
        }
    }
);

fn take_session(notices: &mut VecDeque<Record>, identifier: &str) -> Option<String> {
    notices
        .iter_mut()
        .find(|record| record.identifier == identifier)?
        .session
        .take()
}

pub fn initialize(app: &AppHandle<Wry>) -> tauri::Result<()> {
    let bundle = NSBundle::mainBundle();
    // Notification Center requires a bundle identity. The CLI's bare binary uses the WebView.
    let bundled = bundle.bundlePath().to_string().ends_with(".app")
        && bundle
            .bundleIdentifier()
            .is_some_and(|id| id.to_string() == app.config().identifier);
    if bundled {
        notification_request::authorize(app)?;
        let delegate: Retained<NotificationDelegate> =
            unsafe { objc2::msg_send![NotificationDelegate::class(), new] };
        let center = UNUserNotificationCenter::currentNotificationCenter();
        center.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
        BACKEND.with_borrow_mut(|backend| {
            *backend = Some(Backend {
                app: app.clone(),
                center,
                _delegate: delegate,
                notices: VecDeque::new(),
            })
        });
    }
    app.manage(Notifications(bundled));
    Ok(())
}

pub fn available(app: &AppHandle<Wry>) -> bool {
    app.state::<Notifications>().0
}

#[tauri::command]
pub async fn native_notify(window: WebviewWindow, request: Request) -> Result<Delivery, String> {
    request.validate(&window)?;
    if request.suppressed(&window) {
        return Ok(Delivery::skipped("Completion policy"));
    }
    on_center(&window, Duration::from_secs(10), move |backend, reply| {
        backend.deliver(request, reply)
    })
    .await
}

impl Backend {
    fn deliver(&mut self, request: Request, reply: mpsc::Sender<Result<Delivery, String>>) {
        if self.notices.iter().any(|record| record.event == request.id) {
            let _ = reply.try_send(Ok(Delivery::skipped("Already delivered")));
            return;
        }
        if self.notices.len() == HISTORY_LIMIT {
            if let Some(old) = self.notices.pop_front() {
                self.remove([old.identifier]);
            }
        }
        let identifier = uuid::Uuid::new_v4().to_string();
        let content = UNMutableNotificationContent::new();
        content.setTitle(&NSString::from_str(&request.title));
        content.setBody(&NSString::from_str(&request.body));
        if !request.silent {
            content.setSound(Some(&UNNotificationSound::defaultSound()));
        }
        let notice = UNNotificationRequest::requestWithIdentifier_content_trigger(
            &NSString::from_str(&identifier),
            &content,
            None,
        );
        self.notices.push_back(Record {
            event: request.id,
            identifier,
            session: Some(request.session_id),
        });
        let completion = RcBlock::new(move |error: *mut NSError| {
            let _ = reply.try_send(notification_result(error, Delivery::accepted()));
        });
        self.center
            .addNotificationRequest_withCompletionHandler(&notice, Some(&completion));
    }

    fn remove(&self, identifiers: impl IntoIterator<Item = String>) {
        let identifiers = identifiers
            .into_iter()
            .map(|id| NSString::from_str(&id))
            .collect::<Vec<_>>();
        if !identifiers.is_empty() {
            let identifiers = NSArray::from_retained_slice(&identifiers);
            self.center
                .removePendingNotificationRequestsWithIdentifiers(&identifiers);
            self.center
                .removeDeliveredNotificationsWithIdentifiers(&identifiers);
        }
    }
}

fn notification_result<T>(error: *mut NSError, value: T) -> Result<T, String> {
    // The framework retains a non-null error for the duration of the callback.
    match unsafe { error.as_ref() } {
        Some(error) => Err(error.localizedDescription().to_string()),
        None => Ok(value),
    }
}

async fn on_center<T: Send + 'static>(
    window: &WebviewWindow,
    timeout: Duration,
    operation: impl FnOnce(&mut Backend, mpsc::Sender<Result<T, String>>) + Send + 'static,
) -> Result<T, String> {
    let (reply, mut result) = mpsc::channel(1);
    window
        .run_on_main_thread(move || {
            BACKEND.with_borrow_mut(|backend| {
                if let Some(backend) = backend.as_mut() {
                    operation(backend, reply);
                }
            })
        })
        .map_err(|error| error.to_string())?;
    tokio::time::timeout(timeout, result.recv())
        .await
        .map_err(|_| "Notification Center did not reply".to_owned())?
        .ok_or_else(|| "Notifications are unavailable".to_owned())?
}

pub async fn open_settings(window: &WebviewWindow) -> Result<(), String> {
    let status = on_center(window, Duration::from_secs(10), |backend, reply| {
        let completion = RcBlock::new(move |settings: NonNull<UNNotificationSettings>| {
            let _ = reply.try_send(Ok(unsafe { settings.as_ref() }.authorizationStatus()));
        });
        backend
            .center
            .getNotificationSettingsWithCompletionHandler(&completion);
    })
    .await?;
    if status == UNAuthorizationStatus::NotDetermined {
        on_center(window, Duration::from_secs(120), |backend, reply| {
            let completion = RcBlock::new(move |_: Bool, error: *mut NSError| {
                let _ = reply.try_send(notification_result(error, ()));
            });
            backend
                .center
                .requestAuthorizationWithOptions_completionHandler(
                    UNAuthorizationOptions::Alert | UNAuthorizationOptions::Sound,
                    &completion,
                );
        })
        .await
    } else {
        tauri::async_runtime::spawn_blocking(|| {
            let url =
                Url::parse("x-apple.systempreferences:com.apple.Notifications-Settings.extension")
                    .expect("fixed macOS notification settings URL");
            crate::sign_in::open_system_url(&url).map_err(|error| error.to_string())
        })
        .await
        .map_err(|error| error.to_string())?
    }
}

pub fn close_all(_app: &AppHandle<Wry>) {
    if let Some(mut backend) = BACKEND.with_borrow_mut(Option::take) {
        backend.center.setDelegate(None);
        let notices = std::mem::take(&mut backend.notices);
        backend.remove(notices.into_iter().map(|record| record.identifier));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_live_notification_identifier_can_open_a_chat_once() {
        let mut notices = VecDeque::from([Record {
            event: "host-event".into(),
            identifier: "native-identifier".into(),
            session: Some("chat".into()),
        }]);
        assert_eq!(take_session(&mut notices, "host-event"), None);
        assert_eq!(
            take_session(&mut notices, "native-identifier").as_deref(),
            Some("chat")
        );
        assert_eq!(take_session(&mut notices, "native-identifier"), None);
    }
}

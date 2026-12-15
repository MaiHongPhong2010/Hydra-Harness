//! Windows toast delivery for the registered Rust Desktop shortcut.

use crate::{
    notification_request::{self, Delivery, Request, HISTORY_LIMIT},
    session_windows, windows_identity,
};
use std::{
    cell::RefCell,
    collections::VecDeque,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Duration,
};
use tauri::{AppHandle, Manager, Url, WebviewWindow, Wry};
use windows::{
    core::{IInspectable, HSTRING},
    Data::Xml::Dom::XmlDocument,
    Foundation::TypedEventHandler,
    Win32::System::WinRT::{RoInitialize, RoUninitialize, RO_INIT_SINGLETHREADED},
    UI::Notifications::{
        NotificationSetting, ToastNotification, ToastNotificationManager, ToastNotifier,
    },
};

thread_local! {
    static BACKEND: RefCell<Option<Backend>> = const { RefCell::new(None) };
}

struct Notifications(bool);
struct Backend {
    app: AppHandle<Wry>,
    notifier: ToastNotifier,
    app_id: HSTRING,
    deliveries: VecDeque<(String, Option<Notice>)>,
    _apartment: WinRtApartment,
}

struct Notice {
    toast: ToastNotification,
    activation: i64,
    tag: HSTRING,
    live: Arc<AtomicBool>,
}

struct WinRtApartment;

impl WinRtApartment {
    fn initialize() -> windows::core::Result<Self> {
        unsafe { RoInitialize(RO_INIT_SINGLETHREADED)? };
        Ok(Self)
    }
}

impl Drop for WinRtApartment {
    fn drop(&mut self) {
        unsafe { RoUninitialize() };
    }
}

pub fn initialize(app: &AppHandle<Wry>) -> tauri::Result<()> {
    let app_id = &app.config().identifier;
    let initialized = match windows_identity::is_registered(app_id) {
        Ok(true) => Backend::new(app, app_id)
            .map(Some)
            .map_err(|error| error.to_string()),
        Ok(false) => Ok(None),
        Err(error) => Err(error.to_string()),
    };
    let backend = match initialized {
        Ok(backend) => backend,
        Err(error) => {
            eprintln!("hydra desktop: Windows notifications are unavailable: {error}");
            None
        }
    };
    let available = backend.is_some();
    if available {
        notification_request::authorize(app)?;
    }
    BACKEND.with_borrow_mut(|state| *state = backend);
    app.manage(Notifications(available));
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
    let (reply, result) = tokio::sync::oneshot::channel();
    window
        .run_on_main_thread(move || {
            if !reply.is_closed() {
                let outcome = BACKEND.with_borrow_mut(|backend| match backend.as_mut() {
                    Some(backend) => backend.deliver(request),
                    None => Ok(Delivery::skipped("Notifications are unavailable")),
                });
                let _ = reply.send(outcome);
            }
        })
        .map_err(|error| error.to_string())?;
    tokio::time::timeout(Duration::from_secs(10), result)
        .await
        .map_err(|_| "Windows notifications did not reply".to_owned())?
        .map_err(|_| "Notifications are unavailable".to_owned())?
}

impl Backend {
    fn new(app: &AppHandle<Wry>, app_id: &str) -> windows::core::Result<Self> {
        let apartment = WinRtApartment::initialize()?;
        let app_id = HSTRING::from(app_id);
        let notifier = ToastNotificationManager::CreateToastNotifierWithId(&app_id)?;
        Ok(Self {
            app: app.clone(),
            notifier,
            app_id,
            deliveries: VecDeque::new(),
            _apartment: apartment,
        })
    }

    fn deliver(&mut self, request: Request) -> Result<Delivery, String> {
        if self
            .deliveries
            .iter()
            .any(|(event, _)| *event == request.id)
        {
            return Ok(Delivery::skipped("Already delivered"));
        }
        if self.deliveries.len() == HISTORY_LIMIT {
            if let Some((_, Some(notice))) = self.deliveries.pop_front() {
                notice.withdraw(&self.notifier, &self.app_id);
            }
        }
        let result = self.show(&request);
        let (notice, delivery) = match result {
            Ok(notice) => (Some(notice), Ok(Delivery::accepted())),
            Err(error) => (
                None,
                Err(format!("Windows notification delivery failed: {error}")),
            ),
        };
        self.deliveries.push_back((request.id, notice));
        delivery
    }

    fn show(&self, request: &Request) -> windows::core::Result<Notice> {
        if self.notifier.Setting()? != NotificationSetting::Enabled {
            return Err(windows::core::Error::new(
                windows::Win32::Foundation::E_ACCESSDENIED,
                "Check Hydra's notification permissions in Windows Settings",
            ));
        }
        let toast = ToastNotification::CreateToastNotification(&toast_xml(
            &request.title,
            &request.body,
            request.silent,
        )?)?;
        let tag = HSTRING::from(format!("{:016x}", uuid::Uuid::new_v4().as_u128() as u64));
        toast.SetTag(&tag)?;
        toast.SetGroup(&HSTRING::from("Hydra"))?;
        let live = Arc::new(AtomicBool::new(true));
        let target = Arc::downgrade(&live);
        let app = self.app.clone();
        let session = request.session_id.clone();
        let activation = toast.Activated(
            &TypedEventHandler::<ToastNotification, IInspectable>::new(move |_, _| {
                let target = target.clone();
                let session = session.clone();
                let handle = app.clone();
                let _ = app.run_on_main_thread(move || {
                    if target
                        .upgrade()
                        .is_some_and(|live| live.swap(false, Ordering::Relaxed))
                    {
                        if let Err(error) = session_windows::open(&handle, &session) {
                            eprintln!("hydra desktop: cannot open notification chat: {error}");
                        }
                    }
                });
                Ok(())
            }),
        )?;
        if let Err(error) = self.notifier.Show(&toast) {
            let _ = toast.RemoveActivated(activation);
            return Err(error);
        }
        Ok(Notice {
            toast,
            activation,
            tag,
            live,
        })
    }
}

impl Notice {
    fn withdraw(self, notifier: &ToastNotifier, app_id: &HSTRING) {
        self.live.store(false, Ordering::Relaxed);
        let _ = self.toast.RemoveActivated(self.activation);
        let _ = notifier.Hide(&self.toast);
        if let Ok(history) = ToastNotificationManager::History() {
            let _ = history.RemoveGroupedTagWithId(&self.tag, &HSTRING::from("Hydra"), app_id);
        }
    }
}

fn toast_xml(title: &str, body: &str, silent: bool) -> windows::core::Result<XmlDocument> {
    let audio = if silent {
        "<audio silent=\"true\"/>"
    } else {
        ""
    };
    let template = format!(
        "<toast><visual><binding template=\"ToastGeneric\"><text/><text/></binding></visual>{audio}</toast>"
    );
    let document = XmlDocument::new()?;
    document.LoadXml(&HSTRING::from(template))?;
    let nodes = document.GetElementsByTagName(&HSTRING::from("text"))?;
    for (index, value) in [title, body].into_iter().enumerate() {
        let xml_text: String = value
            .chars()
            .map(|ch| match ch {
                '\0'..='\u{8}'
                | '\u{b}'
                | '\u{c}'
                | '\u{e}'..='\u{1f}'
                | '\u{fffe}'
                | '\u{ffff}' => '\u{fffd}',
                ch => ch,
            })
            .collect();
        nodes
            .Item(index as u32)?
            .SetInnerText(&HSTRING::from(xml_text))?;
    }
    Ok(document)
}

pub async fn open_settings(_window: &WebviewWindow) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(|| {
        let url = Url::parse("ms-settings:notifications")
            .expect("fixed Windows notifications settings URL");
        crate::sign_in::open_system_url(&url).map_err(|error| error.to_string())
    })
    .await
    .map_err(|error| error.to_string())?
}

pub fn close_all(_app: &AppHandle<Wry>) {
    if let Some(mut backend) = BACKEND.with_borrow_mut(Option::take) {
        for (_, notice) in backend.deliveries.drain(..) {
            if let Some(notice) = notice {
                notice.withdraw(&backend.notifier, &backend.app_id);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toast_content_keeps_markup_literal_and_controls_audio() -> windows::core::Result<()> {
        let _apartment = WinRtApartment::initialize()?;
        for silent in [false, true] {
            let title = "</text><audio src=\"file\"/>";
            let document = toast_xml(title, "Host & chat\u{1}", silent)?;
            let text = document.GetElementsByTagName(&HSTRING::from("text"))?;
            assert_eq!(text.Length()?, 2);
            assert_eq!(text.Item(0)?.InnerText()?, HSTRING::from(title));
            assert_eq!(text.Item(1)?.InnerText()?, HSTRING::from("Host & chat�"));
            assert_eq!(
                document
                    .GetElementsByTagName(&HSTRING::from("audio"))?
                    .Length()?,
                u32::from(silent)
            );
        }
        Ok(())
    }
}

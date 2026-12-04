//! Data scopes for the personal Browser profile and its saved visits.
use serde::Deserialize;
use std::{sync::mpsc::sync_channel, time::Duration};
use webview2_com::{
    ClearBrowsingDataCompletedHandler,
    Microsoft::Web::WebView2::Win32::{
        ICoreWebView2Profile2, ICoreWebView2_13, COREWEBVIEW2_BROWSING_DATA_KINDS,
        COREWEBVIEW2_BROWSING_DATA_KINDS_ALL_SITE, COREWEBVIEW2_BROWSING_DATA_KINDS_CACHE_STORAGE,
        COREWEBVIEW2_BROWSING_DATA_KINDS_DISK_CACHE, COREWEBVIEW2_BROWSING_DATA_KINDS_SERVICE_WORKERS,
    },
};
use windows::core::Interface;
use windows_sys::Win32::{
    System::Threading::GetCurrentThreadId,
    UI::WindowsAndMessaging::{PostThreadMessageW, WM_APP},
};
use wry::{WebView, WebViewExtWindows};

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum Scope {
    History,
    SiteData,
    Cache,
}

impl Scope {
    fn kinds(self) -> Option<COREWEBVIEW2_BROWSING_DATA_KINDS> {
        match self {
            Self::History => None,
            Self::SiteData => Some(COREWEBVIEW2_BROWSING_DATA_KINDS_ALL_SITE
                | COREWEBVIEW2_BROWSING_DATA_KINDS_SERVICE_WORKERS),
            Self::Cache => Some(COREWEBVIEW2_BROWSING_DATA_KINDS_DISK_CACHE
                | COREWEBVIEW2_BROWSING_DATA_KINDS_CACHE_STORAGE),
        }
    }
}

pub(super) fn clear(view: &WebView, scope: Scope) -> Result<(), String> {
    let kinds = scope.kinds().ok_or("Saved history must be cleared from the Browser visit store")?;
    // The controller, profile and callback stay on the WebView2 UI thread.
    let profile = (|| unsafe {
        view.controller().CoreWebView2()?.cast::<ICoreWebView2_13>()?
            .Profile()?.cast::<ICoreWebView2Profile2>()
    })().map_err(|error| error.to_string())?;
    let (send, receive) = sync_channel(1);
    let handler = ClearBrowsingDataCompletedHandler::create(Box::new(move |status| {
        let _ = send.send(status.map_err(|error| error.to_string()));
        Ok(())
    }));
    unsafe { profile.ClearBrowsingData(kinds, &handler) }
        .map_err(|error| error.to_string())?;
    drop(handler);
    let (completed, completion) = sync_channel(1);
    let ui_thread = unsafe { GetCurrentThreadId() };
    std::thread::spawn(move || {
        let result = receive.recv_timeout(Duration::from_secs(20))
            .map_err(|_| "The Browser data clear did not finish".to_owned())
            .and_then(|result| result);
        let _ = completed.send(result);
        // The bounded wait completes on this thread while WebView2 pumps UI messages.
        unsafe { PostThreadMessageW(ui_thread, WM_APP, 0, 0); }
    });
    webview2_com::wait_with_pump(completion).map_err(|error| error.to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;
    use webview2_com::Microsoft::Web::WebView2::Win32::{
        COREWEBVIEW2_BROWSING_DATA_KINDS_BROWSING_HISTORY,
        COREWEBVIEW2_BROWSING_DATA_KINDS_DOWNLOAD_HISTORY,
        COREWEBVIEW2_BROWSING_DATA_KINDS_PASSWORD_AUTOSAVE,
        COREWEBVIEW2_BROWSING_DATA_KINDS_SETTINGS,
    };

    #[test]
    fn scopes_preserve_passwords_settings_and_app_owned_ledgers() {
        let excluded = COREWEBVIEW2_BROWSING_DATA_KINDS_PASSWORD_AUTOSAVE
            | COREWEBVIEW2_BROWSING_DATA_KINDS_SETTINGS
            | COREWEBVIEW2_BROWSING_DATA_KINDS_BROWSING_HISTORY
            | COREWEBVIEW2_BROWSING_DATA_KINDS_DOWNLOAD_HISTORY;
        for scope in [Scope::SiteData, Scope::Cache] {
            assert_eq!(scope.kinds().unwrap().0 & excluded.0, 0);
        }
        assert!(serde_json::from_value::<Scope>(serde_json::json!("history")).unwrap().kinds().is_none());
        for rejected in ["all", "downloads", "cookies"] {
            assert!(serde_json::from_value::<Scope>(serde_json::json!(rejected)).is_err());
        }
    }
}

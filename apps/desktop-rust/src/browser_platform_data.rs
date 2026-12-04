//! Data scopes for the personal Browser profile and its saved history records.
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
    All,
    History,
    SiteData,
    Cache,
    Downloads,
}

impl Scope {
    fn kinds(self) -> Option<COREWEBVIEW2_BROWSING_DATA_KINDS> {
        match self {
            Self::History | Self::Downloads => None,
            Self::All => Some(Self::SiteData.kinds().unwrap() | Self::Cache.kinds().unwrap()),
            Self::SiteData => Some(COREWEBVIEW2_BROWSING_DATA_KINDS_ALL_SITE
                | COREWEBVIEW2_BROWSING_DATA_KINDS_SERVICE_WORKERS),
            Self::Cache => Some(COREWEBVIEW2_BROWSING_DATA_KINDS_DISK_CACHE
                | COREWEBVIEW2_BROWSING_DATA_KINDS_CACHE_STORAGE),
        }
    }
}

pub(super) fn clear(
    scope: Scope,
    profile: impl FnOnce(Scope) -> Result<(), String>,
    visits: impl FnOnce() -> Result<(), String>,
    downloads: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    match scope {
        Scope::History => visits(),
        Scope::Downloads => downloads(),
        Scope::SiteData | Scope::Cache => profile(scope),
        Scope::All => {
            let results = [
                ("website data and cache", profile(scope)),
                ("saved browsing history", visits()),
                ("download history", downloads()),
            ];
            let failures = results.into_iter().filter_map(|(name, result)|
                result.err().map(|error| format!("{name}: {error}"))).collect::<Vec<_>>();
            if failures.is_empty() { Ok(()) } else {
                Err(format!("Browser data clearing was incomplete: {}. Other selected data may already be cleared.", failures.join("; ")))
            }
        }
    }
}

pub(super) fn clear_profile(view: &WebView, scope: Scope) -> Result<(), String> {
    let kinds = scope.kinds().ok_or("Saved history must be cleared from its Browser record store")?;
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
        for scope in [Scope::All, Scope::SiteData, Scope::Cache] {
            assert_eq!(scope.kinds().unwrap().0 & excluded.0, 0);
        }
        assert_eq!(Scope::All.kinds().unwrap().0, (Scope::SiteData.kinds().unwrap() | Scope::Cache.kinds().unwrap()).0);
        for records in ["history", "downloads"] {
            assert!(serde_json::from_value::<Scope>(serde_json::json!(records)).unwrap().kinds().is_none());
        }
        for rejected in ["cookies", "passwords", "settings"] {
            assert!(serde_json::from_value::<Scope>(serde_json::json!(rejected)).is_err());
        }
    }

    #[test]
    fn download_history_scope_does_not_clear_profile_or_visit_data() {
        let root = tempfile::tempdir().unwrap();
        let unrelated = root.path().join("synthetic-profile-data");
        std::fs::write(&unrelated, b"preserve").unwrap();
        let receipt = root.path().join("synthetic-download-history");
        std::fs::write(&receipt, b"receipt").unwrap();
        clear(Scope::Downloads, |_| panic!("profile clearing was requested"),
            || panic!("visit clearing was requested"),
            || std::fs::write(&receipt, b"").map_err(|error| error.to_string())).unwrap();
        assert!(std::fs::read(receipt).unwrap().is_empty());
        assert_eq!(std::fs::read(unrelated).unwrap(), b"preserve");
    }

    #[test]
    fn all_attempts_every_store_and_reports_each_failure() {
        for failed in 0..3 {
            let calls = std::cell::RefCell::new(Vec::new());
            let stage = |index| {
                calls.borrow_mut().push(index);
                if index == failed { Err(format!("fixture failure {index}")) } else { Ok(()) }
            };
            let error = clear(Scope::All, |scope| {
                assert!(matches!(scope, Scope::All));
                stage(0)
            }, || stage(1), || stage(2)).unwrap_err();
            assert_eq!(*calls.borrow(), [0, 1, 2]);
            assert!(error.contains(&format!("fixture failure {failed}")));
            assert!(error.contains("incomplete"));
        }
        assert!(clear(Scope::All, |_| Ok(()), || Ok(()), || Ok(())).is_ok());
    }

    #[test]
    fn all_clears_real_ledgers_and_preserves_site_rules_vault_and_downloaded_files() {
        use super::super::{downloads, history, sites, vault};
        use serde_json::json;
        let root = tempfile::tempdir().unwrap();
        let directory = root.path();
        let visits = history::History::new(directory.into(), tauri::Url::parse("http://127.0.0.1:3030/").unwrap());
        visits.record("https://fixture.invalid/page", "Fixture").unwrap();
        let saved = directory.join("report.txt");
        std::fs::write(&saved, b"synthetic downloaded bytes").unwrap();
        let download_rows = serde_json::to_vec(&json!({"entries":[{
            "id":"fixture", "url":"https://fixture.invalid/report", "filename":"report.txt",
            "path":saved, "state":"completed", "startedAt":"2026-12-05T00:00:00Z"
        }]})).unwrap();
        std::fs::write(directory.join("downloads.json"), &download_rows).unwrap();
        let receipts = downloads::History::new(directory.into());
        sites::set(directory, sites::Site {
            origin: "https://fixture.invalid".into(), access: sites::Access::Block, media: sites::Access::Block, location: sites::Access::Block, notifications: sites::Access::Block,
        }).unwrap();
        for request in [json!({"operation":"saveLogin","login":{
            "origin":"https://fixture.invalid","username":"synthetic-user","password":"Synthetic password"
        }}), json!({"operation":"saveContact","contact":{
            "label":"Synthetic contact","fields":{"email":"synthetic@example.invalid"}
        }})] {
            vault::execute(directory, serde_json::from_value(request).unwrap()).unwrap();
        }
        let vault_before = std::fs::read(directory.join("autofill-vault.dpapi")).unwrap();
        let sites_before = std::fs::read(directory.join("site-permissions.json")).unwrap();
        clear(Scope::All, |_| Ok(()), || visits.clear().map_err(|error| error.to_string()),
            || receipts.clear().map_err(|error| error.to_string())).unwrap();
        assert_eq!(visits.list().unwrap(), json!([]));
        assert_eq!(receipts.list().unwrap(), json!([]));
        assert_eq!(std::fs::read(saved).unwrap(), b"synthetic downloaded bytes");
        assert_eq!(std::fs::read(directory.join("autofill-vault.dpapi")).unwrap(), vault_before);
        assert_eq!(std::fs::read(directory.join("site-permissions.json")).unwrap(), sites_before);
        std::fs::write(directory.join("visits.json"), b"invalid fixture history").unwrap();
        std::fs::write(directory.join("downloads.json"), &download_rows).unwrap();
        let error = clear(Scope::All, |_| Ok(()), || visits.clear().map_err(|error| error.to_string()),
            || receipts.clear().map_err(|error| error.to_string())).unwrap_err();
        assert!(error.contains("saved browsing history"));
        assert_eq!(std::fs::read(directory.join("visits.json")).unwrap(), b"invalid fixture history");
        assert_eq!(receipts.list().unwrap(), json!([]));
    }
}

//! Reports the connection used by the currently displayed main document.

use super::{Json, STATE, http_url, json, tab_argument, tab_url};
use cef::{Browser, CefString, ImplBrowser, ImplBrowserHost, ImplNavigationEntry, ImplSslstatus};

pub(super) fn read(args: &Json) -> Result<Json, String> {
    let window = args["windowKey"].as_u64();
    let tab = tab_argument(args);
    STATE.with_borrow(|state| {
        let Some(tab) = tab
            .filter(|id| {
                !state.closing
                    && state.panel_visible
                    && window.is_some()
                    && state.panel_window == window
                    && state.visible_tab == Some(*id)
            })
            .and_then(|id| state.tabs.get(&id))
        else {
            return Err("The selected Browser tab is unavailable".into());
        };
        let url = tab_url(tab);
        if args["url"].as_str() != Some(url.as_str()) || tab.browser.is_loading() != 0 {
            return Err("The page changed before reading its site information".into());
        }
        if tab.source.is_some() || url == "about:blank" {
            return Ok(json!({"connection":"internal"}));
        }
        let Some(address) = http_url(&url) else {
            return Ok(json!({"connection":"unavailable"}));
        };
        let connection = if address.scheme() == "http" {
            "http"
        } else if connected_over_tls(&tab.browser, &url) {
            "https"
        } else {
            "unavailable"
        };
        Ok(json!({"connection":connection,"origin":address.origin().ascii_serialization()}))
    })
}

fn connected_over_tls(browser: &Browser, url: &str) -> bool {
    browser
        .host()
        .and_then(|host| host.visible_navigation_entry())
        .filter(|entry| {
            entry.is_valid() != 0
                && entry.http_status_code() > 0
                && CefString::from(&entry.url()).to_string() == url
        })
        .and_then(|entry| entry.sslstatus())
        .is_some_and(|ssl| ssl.is_secure_connection() != 0)
}

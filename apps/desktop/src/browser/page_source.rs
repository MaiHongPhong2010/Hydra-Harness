//! Serve captured main responses as text inside the tabs that own them.
use super::{external_link, open_from_tab, Request, GTK_BROWSER};
use gtk::{gio, glib, prelude::*};
use javascriptcore::ValueExt;
use tauri::{Url, WebviewWindow};
use webkit2gtk::{
    SecurityManagerExt, URIResponseExt, URISchemeRequestExt, WebContext, WebContextExt,
    WebResourceExt, WebView, WebViewExt,
};

const SCHEME: &str = "view-source";
const MAX_BYTES: usize = 8 * 1024 * 1024;

#[derive(Clone)]
pub struct Document {
    pub(super) address: String,
    bytes: glib::Bytes,
    content_type: String,
}

pub(super) fn register(context: &WebContext) -> Result<(), &'static str> {
    let security = context
        .security_manager()
        .ok_or("Browser scheme isolation is unavailable")?;
    security.register_uri_scheme_as_display_isolated(SCHEME);
    security.register_uri_scheme_as_no_access(SCHEME);
    context.register_uri_scheme(SCHEME, |request| {
        let document = request
            .web_view()
            .zip(request.uri())
            .and_then(|(view, uri)| {
                GTK_BROWSER.with(|browser| {
                    let browser = browser.try_borrow().ok()?;
                    browser
                        .windows
                        .values()
                        .flat_map(|tabs| &tabs.items)
                        .find_map(|page| {
                            page.source
                                .as_ref()
                                .filter(|source| page.view == view && source.address == uri)
                        })
                        .cloned()
                })
            });
        if let Some(document) = document.filter(|_| request.http_method().as_deref() == Some("GET"))
        {
            let stream = gio::MemoryInputStream::from_bytes(&document.bytes);
            request.finish(
                &stream,
                document.bytes.len() as i64,
                Some(&document.content_type),
            );
        } else {
            request.finish_error(&mut glib::Error::new(
                gio::IOErrorEnum::PermissionDenied,
                "Page source is private to its tab",
            ));
        }
    });
    Ok(())
}

pub(super) fn address(view: &WebView, host: &Url) -> Option<String> {
    let uri = view.uri()?;
    let url = external_link(&uri, host).ok()?;
    let response = view.main_resource()?.response()?;
    (!view.is_loading() && response.content_length() <= MAX_BYTES as u64)
        .then(|| format!("{SCHEME}:{url}"))
}

pub(super) fn open(window: &WebviewWindow, tab: u32, view: &WebView, address: String) {
    let Some(resource) = view.main_resource() else {
        return;
    };
    let weak_view = view.downgrade();
    let encoding =
        view.evaluate_javascript_future("document.characterSet", Some("hydra-page-source"), None);
    let window = window.clone();
    glib::MainContext::default().spawn_local(async move {
        let charset = encoding
            .await
            .ok()
            .filter(|value| value.is_string())
            .map(|value| value.to_str())
            .filter(|name| {
                !name.is_empty()
                    && name.len() <= 64
                    && name
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
            });
        let Ok(bytes) = resource.data_future().await else {
            return;
        };
        if bytes.len() > MAX_BYTES {
            eprintln!("hydra desktop: Browser page source exceeds 8 MiB");
            return;
        }
        let Some(view) = weak_view
            .upgrade()
            .filter(|view| view.main_resource().as_ref() == Some(&resource))
        else {
            return;
        };
        let document = Document {
            address,
            bytes: glib::Bytes::from_owned(bytes),
            content_type: format!(
                "text/plain; charset={}",
                charset.as_deref().unwrap_or("UTF-8")
            ),
        };
        open_from_tab(&window, tab, &view, Request::OpenPageSource { document });
    });
}

//! Decodes site icons in Chromium and publishes only bounded PNG data to Desktop.

use super::{STATE, browser_for, http_url, publish_tabs, strings_from_cef_list};
use base64::{Engine, engine::general_purpose::STANDARD};
use cef::rc::Rc;
use cef::{
    Browser, CefString, CefStringList, DownloadImageCallback, Image, ImplBinaryValue, ImplBrowser,
    ImplBrowserHost, ImplDownloadImageCallback, ImplFrame, ImplImage, WrapDownloadImageCallback,
    wrap_download_image_callback,
};

const ICON_DIP: u32 = 16;
const MAX_PNG_BYTES: usize = 2048;

#[derive(Default)]
pub(super) struct Favicon {
    candidates: Vec<String>,
    generation: u64,
    fetching: bool,
    pub(super) png: Option<String>,
}

#[derive(Clone, Copy)]
struct Ticket {
    tab: i32,
    document: u64,
    generation: u64,
}

pub(super) fn update(browser: &Browser, urls: Option<&mut CefStringList>) {
    let Some(page) = browser
        .main_frame()
        .and_then(|frame| http_url(&CefString::from(&frame.url()).to_string()))
    else {
        return;
    };
    let origin = page.origin();
    let mut candidates = Vec::new();
    for url in strings_from_cef_list(urls, 8) {
        let admitted = if let Some(blob) = url.strip_prefix("blob:") {
            url.len() <= 2048 && http_url(blob).is_some_and(|url| url.origin() == origin)
        } else {
            (url.len() <= 2048 && http_url(&url).is_some())
                || (url.len() <= 256 * 1024 && url.starts_with("data:image/"))
        };
        if admitted && !candidates.contains(&url) {
            candidates.push(url);
        }
    }
    let id = browser.identifier();
    let Some((cleared, ticket)) = STATE.with_borrow_mut(|state| {
        if state.closing {
            return None;
        }
        let tab = state.tabs.get_mut(&id)?;
        let icon = &mut tab.favicon;
        if tab.source.is_some()
            || tab.origin.as_deref() != Some(origin.ascii_serialization().as_str())
            || icon.candidates == candidates
        {
            return None;
        }
        icon.generation += 1;
        icon.candidates = candidates;
        let cleared = icon.png.take().is_some();
        let ticket = (!icon.fetching && !icon.candidates.is_empty()).then(|| {
            icon.fetching = true;
            Ticket {
                tab: id,
                document: tab.document_instance,
                generation: icon.generation,
            }
        });
        Some((cleared, ticket))
    }) else {
        return;
    };
    if cleared {
        publish_tabs();
    }
    if let Some(ticket) = ticket {
        load(ticket, 0);
    }
}

fn load(ticket: Ticket, index: usize) {
    let url = STATE.with_borrow(|state| {
        let tab = state.tabs.get(&ticket.tab)?;
        (!state.closing
            && tab.document_instance == ticket.document
            && tab.favicon.generation == ticket.generation)
            .then(|| tab.favicon.candidates.get(index).cloned())
            .flatten()
    });
    if let Some((url, host)) = url.zip(browser_for(ticket.tab).and_then(|browser| browser.host())) {
        host.download_image(
            Some(&CefString::from(url.as_str())),
            1,
            ICON_DIP,
            0,
            Some(&mut IconDownload::new(ticket, index)),
        );
    }
}

fn png_data(image: &Image) -> Option<String> {
    let (mut width, mut height) = (0, 0);
    let png = image.as_png(1.0, 1, Some(&mut width), Some(&mut height))?;
    let size = png.size();
    if !(1..=32).contains(&width)
        || !(1..=32).contains(&height)
        || !(1..=MAX_PNG_BYTES).contains(&size)
    {
        return None;
    }
    let mut bytes = vec![0; size];
    (png.data(Some(&mut bytes), 0) == size)
        .then(|| format!("data:image/png;base64,{}", STANDARD.encode(bytes)))
}

wrap_download_image_callback! {
    struct IconDownload { ticket: Ticket, index: usize }
    impl DownloadImageCallback {
        fn on_download_image_finished(&self, _url: Option<&CefString>, status: i32, image: Option<&mut Image>) {
            let png = image.filter(|_| status == 0 || (200..300).contains(&status)).as_deref().and_then(png_data);
            let ticket = self.ticket;
            let Some((changed, next)) = STATE.with_borrow_mut(|state| {
                if state.closing { return None; }
                let tab = state.tabs.get_mut(&ticket.tab)?;
                if tab.document_instance != ticket.document { return None; }
                let icon = &mut tab.favicon;
                if icon.generation != ticket.generation {
                    icon.fetching = !icon.candidates.is_empty();
                    let current = Ticket { generation: icon.generation, ..ticket };
                    return Some((false, icon.fetching.then_some((current, 0))));
                }
                if let Some(png) = png {
                    icon.png = Some(png);
                    icon.fetching = false;
                    return Some((true, None));
                }
                let index = self.index + 1;
                icon.fetching = index < icon.candidates.len();
                Some((false, icon.fetching.then_some((ticket, index))))
            }) else { return };
            if changed { publish_tabs(); }
            if let Some((ticket, index)) = next { load(ticket, index); }
        }
    }
}

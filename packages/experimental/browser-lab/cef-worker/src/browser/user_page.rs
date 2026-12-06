//! Identifies the visible document available for direct user interaction.

use super::{STATE, browser_for, http_url};
use cef::{Browser, CefString, Frame, ImplBrowser, ImplFrame};

#[derive(Clone, Eq, PartialEq)]
pub(super) struct UserPage {
    pub(super) tab: i32,
    document: u64,
    view: u64,
    pub(super) window: Option<u64>,
    pub(super) origin: String,
    pub(super) url: String,
    source: bool,
}

impl UserPage {
    pub(super) fn capture(browser: &Browser, frame: &Frame) -> Option<Self> {
        Self::capture_view(browser, frame, false)
    }

    fn capture_view(browser: &Browser, frame: &Frame, allow_source: bool) -> Option<Self> {
        if frame.is_main() != 1 || browser.is_loading() != 0 {
            return None;
        }
        let id = browser.identifier();
        STATE.with_borrow(|state| {
            let tab = state.visible_user_tab(id)?;
            if tab.dialog.is_some() {
                return None;
            }
            let (url, origin) = if let Some(source) = &tab.source {
                if !allow_source || !source.ready {
                    return None;
                }
                (
                    source.display.clone(),
                    http_url(&source.address)?.origin().ascii_serialization(),
                )
            } else {
                let url = CefString::from(&frame.url()).to_string();
                let origin = http_url(&url)?.origin().ascii_serialization();
                if tab.origin.as_deref() != Some(&origin) {
                    return None;
                }
                (url, origin)
            };
            Some(Self {
                tab: id,
                document: tab.document_instance,
                view: state.view_revision,
                window: state.panel_window,
                origin,
                url,
                source: tab.source.is_some(),
            })
        })
    }

    pub(super) fn for_tab(id: i32) -> Option<Self> {
        let browser = browser_for(id)?;
        Self::capture(&browser, &browser.main_frame()?)
    }

    pub(super) fn current(&self) -> bool {
        let candidate = if self.source {
            Self::find_tab(self.tab)
        } else {
            Self::for_tab(self.tab)
        };
        candidate.as_ref() == Some(self)
    }

    pub(super) fn find_tab(id: i32) -> Option<Self> {
        let browser = browser_for(id)?;
        Self::capture_view(&browser, &browser.main_frame()?, true)
    }
}

//! User-only document commands for the selected CEF page.

use super::{
    Json, Reply, STATE, browser_for, download, json, navigation, new_tab, publish_tabs, select_tab,
    user_page::UserPage,
};
use cef::rc::Rc;
use cef::*;
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc as Shared;
use std::time::{Duration, Instant};
use tempfile::TempPath;

pub(super) const PRINT: i32 = 27_302;
pub(super) const VIEW_SOURCE: i32 = 27_303;

pub(super) struct SourceTab {
    pub(super) address: String,
    pub(super) display: String,
    admitted: bool,
    pub(super) ready: bool,
    done: Option<Reply>,
}

pub(super) fn is_source(tab: i32) -> bool {
    STATE.with_borrow(|state| state.tabs.get(&tab).is_some_and(|tab| tab.source.is_some()))
}

pub(super) fn print(page: &UserPage) -> Result<(), String> {
    if !page.current() {
        return Err("The page changed before printing".into());
    }
    let host = browser_for(page.tab)
        .and_then(|browser| browser.host())
        .ok_or("The Browser tab is unavailable")?;
    super::print_dialog::begin(STATE.with_borrow(|state| state.parent));
    host.print();
    Ok(())
}

fn prepare_pdf(page: &UserPage) -> Result<Option<(BrowserHost, TempPath, PathBuf)>, String> {
    if !page.current() {
        return Err("The page changed before saving a PDF".into());
    }
    let Some(destination) = download::choose_document_save("page.pdf")
        .map_err(|error| format!("Could not choose a PDF destination: {error}"))?
    else {
        return Ok(None);
    };
    if !page.current() {
        return Err("The page changed while choosing the PDF destination".into());
    }
    let host = browser_for(page.tab)
        .and_then(|browser| browser.host())
        .ok_or("The Browser tab is unavailable")?;
    let directory = destination
        .parent()
        .ok_or("The PDF destination has no folder")?;
    let temporary = tempfile::Builder::new()
        .suffix(".pdf")
        .tempfile_in(directory)
        .map_err(|error| format!("Could not prepare the PDF file: {error}"))?
        .into_temp_path();
    Ok(Some((host, temporary, destination)))
}

pub(super) fn save_pdf(page: UserPage, done: Reply) {
    let (host, temporary, destination) = match prepare_pdf(&page) {
        Ok(Some(output)) => output,
        Ok(None) => return done(Ok(Json::Null)),
        Err(error) => return done(Err(error)),
    };
    let Some(path) = temporary.to_str() else {
        return done(Err(
            "The PDF destination path cannot be represented in CEF".into()
        ));
    };
    let path = CefString::from(path);
    let pending = Shared::new(RefCell::new(Some(PdfJob {
        page,
        temporary,
        destination,
        done,
    })));
    host.print_to_pdf(
        Some(&path),
        Some(&PdfPrintSettings::default()),
        Some(&mut PdfWritten::new(pending)),
    );
}

struct PdfJob {
    page: UserPage,
    temporary: TempPath,
    destination: PathBuf,
    done: Reply,
}

wrap_pdf_print_callback! {
    struct PdfWritten { pending: Shared<RefCell<Option<PdfJob>>> }
    impl PdfPrintCallback {
        fn on_pdf_print_finished(&self, _path: Option<&CefString>, ok: i32) {
            let Some(PdfJob { page, temporary, destination, done }) = self.pending.take() else {
                return;
            };
            if ok == 0 {
                return done(Err("CEF could not create a PDF for this page".into()));
            }
            if !page.current() {
                return done(Err("The page changed before the PDF was saved".into()));
            }
            done(temporary.persist(destination)
                .map(|()| Json::Null)
                .map_err(|error| format!("Could not save the PDF: {error}")));
        }
    }
}

pub(super) fn menu_command(page: UserPage, command: i32) {
    let window = page.window;
    let tab = page.tab;
    let report = move |result: Result<Json, String>| {
        if let Err(message) = result {
            super::send(
                json!({"type":"event","event":"hydra-desktop:cef-page-error","value":{"windowKey":window,"tabId":tab,"message":message}}),
            );
        }
    };
    if command == PRINT {
        report(print(&page).map(|()| Json::Null));
    } else {
        open_source(page, Box::new(report));
    }
}

pub(super) fn open_source(page: UserPage, done: Reply) {
    if !page.current() {
        done(Err("The page changed before opening its source".into()));
        return;
    }
    let title = STATE
        .with_borrow(|state| state.tabs.get(&page.tab).map(|tab| tab.title.clone()))
        .unwrap_or_default();
    open_source_address(page.url, format!("Source · {title}"), done);
}

pub(super) fn duplicate_source(tab: i32, done: Reply) {
    let source = STATE.with_borrow(|state| {
        let tab = state.tabs.get(&tab)?;
        let source = tab.source.as_ref().filter(|source| source.ready)?;
        Some((source.address.clone(), tab.title.clone()))
    });
    let Some((address, title)) = source else {
        done(Err("The page source has not finished loading".into()));
        return;
    };
    open_source_address(address, title, done);
}

fn open_source_address(mut address: String, title: String, done: Reply) {
    if let Some(fragment) = address.find('#') {
        address.truncate(fragment);
    }
    let Ok(tab) = new_tab(false) else {
        done(Err("Could not create the source tab".into()));
        return;
    };
    let Some(frame) = browser_for(tab).and_then(|browser| browser.main_frame()) else {
        let _ = super::close_tab(Some(tab));
        done(Err("The source tab is unavailable".into()));
        return;
    };
    let display = format!("view-source:{address}");
    STATE.with_borrow_mut(|state| {
        let tab = state
            .tabs
            .get_mut(&tab)
            .expect("New source tab is registered");
        tab.title = title;
        tab.source = Some(SourceTab {
            address,
            display: display.clone(),
            admitted: false,
            ready: false,
            done: Some(done),
        });
    });
    if select_tab(Some(tab)).is_err() {
        cancel(Some(tab), "Could not start the source tab");
        let _ = super::close_tab(Some(tab));
        return;
    }
    frame.load_url(Some(&CefString::from(display.as_str())));
    poll_source(tab, Instant::now() + Duration::from_secs(25));
}

fn display_url(browser: &Browser) -> Option<String> {
    browser
        .host()
        .and_then(|host| host.visible_navigation_entry())
        .map(|entry| CefString::from(&entry.display_url()).to_string())
}

pub(super) fn before_browse(
    browser: &Browser,
    url: &str,
    main: bool,
    redirect: bool,
) -> Option<bool> {
    let tab = browser.identifier();
    if !is_source(tab) {
        return None;
    }
    let display = display_url(browser);
    STATE.with_borrow_mut(|state| {
        let source = state.tabs.get_mut(&tab)?.source.as_mut()?;
        if main && url == "about:blank" && !source.admitted {
            return Some(true);
        }
        let allowed = main
            && !redirect
            && !source.admitted
            && source.done.is_some()
            && (url == source.display || navigation::same_network_url(url, &source.address))
            && (url == source.display || display.as_deref() == Some(source.display.as_str()));
        if allowed {
            source.admitted = true;
        }
        Some(allowed)
    })
}

pub(super) fn source_request(tab: i32, url: &str) -> Option<bool> {
    STATE.with_borrow(|state| {
        let source = state.tabs.get(&tab)?.source.as_ref()?;
        Some(
            source.admitted
                && source.done.is_some()
                && (url == source.display || navigation::same_network_url(url, &source.address)),
        )
    })
}

fn poll_source(tab: i32, deadline: Instant) {
    let pending = STATE.with_borrow(|state| {
        let owner = state.tabs.get(&tab)?;
        let source = owner
            .source
            .as_ref()
            .filter(|source| source.done.is_some())?;
        Some((
            owner.browser.clone(),
            source.admitted,
            source.address.clone(),
            source.display.clone(),
        ))
    });
    let Some((browser, admitted, address, display)) = pending else {
        return;
    };
    let loaded = admitted
        && browser.is_loading() == 0
        && display_url(&browser).as_deref() == Some(display.as_str())
        && browser.main_frame().is_some_and(|frame| {
            let url = CefString::from(&frame.url()).to_string();
            url == display || navigation::same_network_url(&url, &address)
        });
    if loaded {
        let done = STATE.with_borrow_mut(|state| {
            let source = state.tabs.get_mut(&tab)?.source.as_mut()?;
            source.ready = true;
            source.done.take()
        });
        publish_tabs();
        if let Some(done) = done {
            done(Ok(json!({"tabId":tab,"url":display})));
        }
    } else if Instant::now() >= deadline
        || post_delayed_task(ThreadId::UI, Some(&mut SourcePoll::new(tab, deadline)), 80) == 0
    {
        cancel(Some(tab), "CEF could not finish loading the page source");
        browser.stop_load();
    }
}

pub(super) fn cancel(tab: Option<i32>, message: &str) {
    let pending = STATE.with_borrow_mut(|state| {
        state
            .tabs
            .iter_mut()
            .filter_map(|(id, entry)| {
                if tab.is_some_and(|tab| *id != tab) {
                    return None;
                }
                entry.source.as_mut()?.done.take()
            })
            .collect::<Vec<_>>()
    });
    for done in pending {
        done(Err(message.to_owned()));
    }
}

wrap_task! {
    struct SourcePoll { tab: i32, deadline: Instant }
    impl Task {
        fn execute(&self) { poll_source(self.tab, self.deadline); }
    }
}

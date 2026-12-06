//! Track committed WebView2 documents and persist visits to actual websites.
use super::{history::History, Signals};
use std::{cell::Cell, rc::Rc};
use webview2_com::{
    take_pwstr, ContentLoadingEventHandler, NavigationCompletedEventHandler,
    NavigationStartingEventHandler,
    Microsoft::Web::WebView2::Win32::{
        COREWEBVIEW2_WEB_ERROR_STATUS, COREWEBVIEW2_WEB_ERROR_STATUS_OPERATION_CANCELED,
    },
};
use windows::core::{BOOL, PWSTR};
use wry::{WebView, WebViewExtWindows};

pub(super) const FAILED_PAGE: &str = "Page could not load. Reload or navigate to try again.";

pub(super) fn attach(view: &WebView, signals: Rc<Signals>, visits: Option<History>) -> windows::core::Result<()> {
    let navigation = Rc::new(Cell::new(None));
    let committed = Rc::new(Cell::new(None));
    let starting = Rc::clone(&navigation);
    let starting_signals = Rc::clone(&signals);
    let content = Rc::clone(&committed);
    let content_signals = Rc::clone(&signals);
    unsafe {
        let core = view.controller().CoreWebView2()?;
        core.add_NavigationStarting(&NavigationStartingEventHandler::create(Box::new(move |_, args| {
            let Some(args) = args else { return Ok(()) };
            let mut cancelled = BOOL::default();
            args.Cancel(&mut cancelled)?;
            if cancelled.as_bool() {
                if starting.get().is_none() { starting_signals.loading.set(false); }
                return Ok(());
            }
            let mut id = 0;
            args.NavigationId(&mut id)?;
            starting.set(Some(id));
            starting_signals.loading.set(true);
            Ok(())
        })), &mut 0)?;
        core.add_ContentLoading(&ContentLoadingEventHandler::create(Box::new(move |_, args| {
            let Some(args) = args else { return Ok(()) };
            let mut id = 0;
            let mut error_page = BOOL::default();
            args.NavigationId(&mut id)?;
            args.IsErrorPage(&mut error_page)?;
            content.set(Some(id));
            content_signals.load_failed.set(error_page.as_bool());
            Ok(())
        })), &mut 0)?;
        core.add_NavigationCompleted(&NavigationCompletedEventHandler::create(Box::new(move |source, args| {
            let (Some(source), Some(args)) = (source, args) else { return Ok(()) };
            let mut id = 0;
            args.NavigationId(&mut id)?;
            if navigation.get() != Some(id) { return Ok(()); }
            navigation.set(None);
            signals.loading.set(false);
            let Some(visits) = &visits else { return Ok(()) };
            if committed.get() != Some(id) || signals.load_failed.get() { return Ok(()); }
            let mut status = COREWEBVIEW2_WEB_ERROR_STATUS::default();
            args.WebErrorStatus(&mut status)?;
            if status == COREWEBVIEW2_WEB_ERROR_STATUS_OPERATION_CANCELED { return Ok(()); }
            let mut address = PWSTR::null();
            source.Source(&mut address)?;
            if let Err(error) = visits.record(&take_pwstr(address), &signals.title.borrow()) {
                eprintln!("hydra desktop: could not save Browser history ({:?})", error.kind());
            }
            Ok(())
        })), &mut 0)
    }
}

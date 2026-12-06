//! Route native website menu actions through the owning Browser tab registry.
use super::{external_link, open_in_tab, page_source, selection};
use crate::browser_address::google_search;
use gtk::{gio, glib, prelude::*};
use std::{cell::Cell, rc::Rc};
use tauri::{Url, WebviewWindow};
use webkit2gtk::{
    ContextMenuAction, ContextMenuExt, ContextMenuItem, ContextMenuItemExt, HitTestResultExt,
    PrintOperation, PrintOperationExt, WebView, WebViewExt,
};

pub(super) fn attach(view: &WebView, window: WebviewWindow, host: Url, tab: u32) {
    let selection = selection::Capture::attach(view);
    view.connect_context_menu(move |view, menu, _, hit| {
        use ContextMenuAction::{OpenImageInNewWindow, OpenLinkInNewWindow};
        for item in menu.items() {
            if matches!(
                item.stock_action(),
                OpenImageInNewWindow | OpenLinkInNewWindow
            ) {
                menu.remove(&item);
            }
        }
        for (address, id, label) in [
            (
                hit.image_uri(),
                "open-image-in-tab",
                "Open image in new tab",
            ),
            (hit.link_uri(), "open-link-in-tab", "Open link in new tab"),
        ] {
            let Some(url) = address.and_then(|uri| external_link(&uri, &host).ok()) else {
                continue;
            };
            let source = view.downgrade();
            let document_url = view.uri();
            let owner = window.clone();
            let action = gio::SimpleAction::new(id, None);
            action.connect_activate(move |_, _| {
                if let Some(view) = source.upgrade().filter(|view| view.uri() == document_url) {
                    open_in_tab(&owner, tab, &view, url.clone());
                }
            });
            menu.prepend(&ContextMenuItem::from_gaction(&action, label, None));
        }
        if let Some(text) = selection.take(menu).filter(|_| hit.context_is_selection()) {
            add_selection_search(view, menu, &window, tab, google_search(&text));
        }
        let source = view.downgrade();
        let document_url = view.uri();
        let owner = window.clone();
        let print = gio::SimpleAction::new("print-page", None);
        print.connect_activate(move |_, _| {
            let Some(view) = source
                .upgrade()
                .filter(|view| view.is_mapped() && view.uri() == document_url)
            else {
                return;
            };
            let Ok(parent) = owner.gtk_window() else {
                return;
            };
            let operation = PrintOperation::new(&view);
            operation.connect_failed(|_, error| {
                eprintln!("hydra desktop: could not print Browser page: {error}")
            });
            operation.run_dialog(Some(&parent));
        });
        if menu.items().last().is_some_and(|item| !item.is_separator()) {
            menu.append(&ContextMenuItem::new_separator());
        }
        if let Some(address) = page_source::address(view, &host) {
            let source = view.downgrade();
            let document_url = view.uri();
            let owner = window.clone();
            let action = gio::SimpleAction::new("view-page-source", None);
            action.connect_activate(move |_, _| {
                if let Some(view) = source.upgrade().filter(|view| view.is_mapped() && view.uri() == document_url) {
                    page_source::open(&owner, tab, &view, address.clone());
                }
            });
            menu.append(&ContextMenuItem::from_gaction(&action, "View page source", None));
        }
        menu.append(&ContextMenuItem::from_gaction(&print, "Print…", None));
        false
    });
}

fn add_selection_search(view: &WebView, menu: &webkit2gtk::ContextMenu, window: &WebviewWindow, tab: u32, target: Url) {
    let source = view.downgrade();
    let document_url = view.uri();
    let document = view.main_resource();
    let owner = window.clone();
    let action = gio::SimpleAction::new("search-selection", None);
    action.connect_activate(move |_, _| {
        if let Some(view) = source.upgrade().filter(|view| view.is_mapped()
            && view.uri() == document_url && view.main_resource() == document)
        {
            open_in_tab(&owner, tab, &view, target.clone());
        }
    });
    menu.prepend(&ContextMenuItem::from_gaction(&action, "Search Google for selected text", None));
}

pub(super) fn smoke_menu_item(view: &WebView, matches: fn(&ContextMenuItem) -> bool) {
    let handler = Rc::new(Cell::new(None));
    let captured = handler.clone();
    handler.set(Some(view.connect_context_menu(move |view, menu, _, _| {
        if let Some(handler) = captured.take() {
            view.disconnect(handler);
        }
        let index = menu
            .items()
            .into_iter()
            .filter(|item| {
                !item.is_separator() && item.gaction().is_none_or(|action| action.is_enabled())
            })
            .position(|item| matches(&item));
        if let Some(index) = index {
            println!("hydra browser smoke: website-menu-item:{index}");
        } else {
            println!("hydra browser smoke: website-menu-item:missing");
        }
        false
    })));
}

pub(super) fn smoke_print_dialog(window: &WebviewWindow, confirm: bool) {
    let owner = window.clone();
    let _ = window.run_on_main_thread(move || {
        glib::MainContext::default().spawn_local(async move {
            let Ok(parent) = owner.gtk_window() else { return };
            for _ in 0..100 {
                let dialog = gtk::Window::list_toplevels().into_iter()
                    .filter_map(|widget| widget.downcast::<gtk::Dialog>().ok())
                    .find(|dialog| dialog.is_visible()
                        && dialog.type_().name() == "GtkPrintUnixDialog"
                        && dialog.transient_for().as_ref() == Some(parent.upcast_ref()));
                if let Some(dialog) = dialog {
                    let response = if confirm {
                        let Some(filename) = std::env::var_os("HYDRA_DESKTOP_PRINT_FIXTURE") else { return };
                        let Ok(uri) = Url::from_file_path(filename) else { return };
                        let settings = gtk::PrintSettings::new();
                        settings.set_printer("Print to File");
                        settings.set("output-file-format", Some("pdf"));
                        settings.set("output-uri", Some(uri.as_str()));
                        dialog.set_property("print-settings", &settings);
                        glib::timeout_future(std::time::Duration::from_millis(250)).await;
                        gtk::ResponseType::Ok
                    } else {
                        gtk::ResponseType::Cancel
                    };
                    if let Some(button) = dialog.widget_for_response(response).and_downcast::<gtk::Button>() {
                        if button.is_sensitive() {
                            button.emit_clicked();
                            let _ = owner.eval("window.dispatchEvent(new Event('hydra-browser-smoke-print-closed'))");
                        }
                    }
                    return;
                }
                glib::timeout_future(std::time::Duration::from_millis(50)).await;
            }
        });
    });
}

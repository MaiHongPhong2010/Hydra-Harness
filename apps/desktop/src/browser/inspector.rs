//! Keep WebKit's local inspector attached to the lifetime of its Browser tab.
use gtk::{gdk, glib, prelude::*};
use std::{cell::Cell, rc::Rc};
use webkit2gtk::{SettingsExt, WebInspectorExt, WebView, WebViewExt};

pub(super) fn attach(view: &WebView) {
    let Some(settings) = WebViewExt::settings(view) else {
        return;
    };
    settings.set_enable_developer_extras(true);
    let Some(inspector) = view.inspector() else {
        return;
    };

    let opened_detached = Rc::new(Cell::new(false));
    let opened = opened_detached.clone();
    inspector.connect_attach(move |inspector| {
        if !opened.get() {
            // Let WebKit finish attaching before requesting the initial detached window.
            let inspector = inspector.downgrade();
            glib::idle_add_local_once(move || {
                if let Some(inspector) = inspector.upgrade() {
                    inspector.detach();
                }
            });
        }
        false
    });
    let opened = opened_detached.clone();
    inspector.connect_closed(move |_| opened.set(false));
    let inspected = view.downgrade();
    inspector.connect_open_window(move |inspector| {
        opened_detached.set(true);
        let inspector = inspector.downgrade();
        let inspected = inspected.clone();
        glib::idle_add_local_once(move || {
            let Some(tools) = inspector
                .upgrade()
                .and_then(|inspector| inspector.web_view())
            else {
                return;
            };
            let Some(window) = tools.toplevel().and_downcast::<gtk::Window>() else {
                return;
            };
            if let Some(owner) = inspected
                .upgrade()
                .and_then(|view| view.toplevel())
                .and_downcast::<gtk::Window>()
            {
                window.set_transient_for(Some(&owner));
            }
            window.connect_key_press_event(move |_, event| {
                let modifiers = gdk::ModifierType::CONTROL_MASK
                    | gdk::ModifierType::SHIFT_MASK
                    | gdk::ModifierType::MOD1_MASK
                    | gdk::ModifierType::MOD4_MASK
                    | gdk::ModifierType::SUPER_MASK
                    | gdk::ModifierType::META_MASK;
                if event.keyval() == gdk::keys::constants::F12
                    && !event.state().intersects(modifiers)
                {
                    if let Some(inspector) = inspector.upgrade() {
                        inspector.close();
                        return glib::Propagation::Stop;
                    }
                }
                glib::Propagation::Proceed
            });
        });
        false
    });
}

pub(super) fn toggle(view: &WebView) -> bool {
    let Some(inspector) = view.inspector() else {
        return false;
    };
    if inspector.web_view().is_some() {
        inspector.close();
    } else {
        inspector.show();
    }
    true
}

pub(super) fn close(view: &WebView) {
    if let Some(inspector) = view
        .inspector()
        .filter(|inspector| inspector.web_view().is_some())
    {
        inspector.close();
    }
}

//! Holds Chromium's continuation while Windows selects files for a user-controlled tab.

use super::{STATE, browser_for, http_url, strings_from_cef_list};
use cef::*;
use raw_window_handle::{
    DisplayHandle, HandleError, HasDisplayHandle, HasWindowHandle, Win32WindowHandle, WindowHandle,
};
use rfd::FileDialog;
use std::{
    cell::RefCell,
    num::NonZeroIsize,
    path::PathBuf,
    sync::{
        Mutex,
        atomic::{AtomicU64, Ordering},
    },
};
use windows_sys::Win32::UI::WindowsAndMessaging::{GA_ROOT, GetAncestor};

static DISPATCH: Mutex<bool> = Mutex::new(true);
static NEXT_ID: AtomicU64 = AtomicU64::new(1);

struct Parent(NonZeroIsize);

impl HasWindowHandle for Parent {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        // The Desktop owns this HWND for the lifetime of the picker request.
        Ok(unsafe { WindowHandle::borrow_raw(Win32WindowHandle::new(self.0).into()) })
    }
}

impl HasDisplayHandle for Parent {
    fn display_handle(&self) -> Result<DisplayHandle<'_>, HandleError> {
        Ok(DisplayHandle::windows())
    }
}

#[derive(Eq, PartialEq)]
struct Page {
    id: i32,
    document: u64,
    url: String,
    view: u64,
    parent: NonZeroIsize,
}

impl Page {
    fn capture(browser: &Browser) -> Option<Self> {
        let id = browser.identifier();
        let url = CefString::from(&browser.main_frame()?.url()).to_string();
        http_url(&url)?;
        STATE.with_borrow(|state| {
            let tab = state.visible_user_tab(id)?;
            let parent = NonZeroIsize::new(unsafe { GetAncestor(state.parent, GA_ROOT) } as isize)?;
            Some(Self {
                id,
                document: tab.document,
                url,
                view: state.view_revision,
                parent,
            })
        })
    }

    fn current(&self) -> bool {
        browser_for(self.id)
            .and_then(|browser| Self::capture(&browser))
            .as_ref()
            == Some(self)
    }
}

struct Pending {
    id: u64,
    page: Page,
    callback: Option<FileDialogCallback>,
}

thread_local! { static PENDING: RefCell<Option<Pending>> = const { RefCell::new(None) }; }

pub(super) fn is_open(tab: i32) -> bool {
    PENDING.with_borrow(|pending| {
        pending
            .as_ref()
            .is_some_and(|pending| pending.page.id == tab)
    })
}

fn cancel_matching(matches: impl Fn(&Page) -> bool) {
    let callback = PENDING.with_borrow_mut(|pending| {
        pending
            .as_mut()
            .filter(|pending| matches(&pending.page))
            .and_then(|pending| pending.callback.take())
    });
    if let Some(callback) = callback {
        callback.cancel();
    }
}

pub(super) fn cancel_tab(id: i32) {
    cancel_matching(|page| page.id == id);
}

pub(super) fn changed_url(id: i32, url: &str) {
    cancel_matching(|page| page.id == id && page.url != url);
}

pub(super) fn shutdown() {
    *DISPATCH.lock().expect("file picker dispatch lock") = false;
    cancel_matching(|_| true);
}

fn options(
    parent: NonZeroIsize,
    title: Option<&CefString>,
    path: Option<&CefString>,
    extensions: Vec<String>,
    descriptions: Vec<String>,
) -> FileDialog {
    let mut dialog = FileDialog::new().set_parent(&Parent(parent));
    if let Some(title) = title
        .map(ToString::to_string)
        .filter(|title| !title.is_empty() && title.len() <= 256)
    {
        dialog = dialog.set_title(&title);
    }
    if let Some(path) = path
        .map(|path| PathBuf::from(path.to_string()))
        .filter(|path| path.is_absolute())
    {
        if path.is_dir() {
            dialog = dialog.set_directory(path);
        } else if let Some(directory) = path.parent() {
            dialog = dialog.set_directory(directory);
            if let Some(name) = path.file_name().and_then(|name| name.to_str()) {
                dialog = dialog.set_file_name(name);
            }
        }
    }
    let mut has_filter = false;
    for (index, group) in extensions.iter().enumerate() {
        let extensions = group
            .split(';')
            .map(|value| value.trim().trim_start_matches(['*', '.']))
            .filter(|value| {
                !value.is_empty()
                    && value.len() < 48
                    && value
                        .chars()
                        .all(|c| c.is_alphanumeric() || matches!(c, '.' | '+' | '_' | '-'))
            })
            .take(64)
            .collect::<Vec<_>>();
        if extensions.is_empty() {
            continue;
        }
        has_filter = true;
        let name = descriptions
            .get(index)
            .filter(|name| !name.is_empty() && name.len() <= 128)
            .map(String::as_str)
            .unwrap_or("Accepted files");
        dialog = dialog.add_filter(name, &extensions);
    }
    if has_filter {
        dialog = dialog.add_filter("All files", &["*"]);
    }
    dialog
}

wrap_dialog_handler! {
    pub(super) struct Handler;
    impl DialogHandler {
        fn on_file_dialog(&self, browser: Option<&mut Browser>, mode: FileDialogMode, title: Option<&CefString>, path: Option<&CefString>, filters: Option<&mut CefStringList>, extensions: Option<&mut CefStringList>, descriptions: Option<&mut CefStringList>, callback: Option<&mut FileDialogCallback>) -> i32 {
            let Some(callback) = callback else { return 1; };
            let Some(page) = browser.and_then(|browser| Page::capture(browser)).filter(|_| {
                matches!(mode, FileDialogMode::OPEN | FileDialogMode::OPEN_MULTIPLE | FileDialogMode::OPEN_FOLDER)
                    && PENDING.with_borrow(Option::is_none)
            }) else { callback.cancel(); return 1; };
            let filters = strings_from_cef_list(filters, 32);
            if extensions.is_none() && filters.iter().any(|filter| filter.contains('/')) { return 0; }
            let extensions = if extensions.is_some() { strings_from_cef_list(extensions, 32) } else { filters };
            let dialog = options(page.parent, title, path, extensions, strings_from_cef_list(descriptions, 32));
            let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
            PENDING.with_borrow_mut(|pending| *pending = Some(Pending { id, page, callback: Some(callback.clone()) }));
            if std::thread::Builder::new().name("browser-file-picker".into()).spawn(move || {
                let paths = match mode {
                    FileDialogMode::OPEN => dialog.pick_file().map(|path| vec![path]),
                    FileDialogMode::OPEN_MULTIPLE => dialog.pick_files(),
                    FileDialogMode::OPEN_FOLDER => dialog.pick_folder().map(|path| vec![path]),
                    _ => None,
                };
                let accepting = DISPATCH.lock().expect("file picker dispatch lock");
                if *accepting { let _ = post_task(ThreadId::UI, Some(&mut Selected::new(id, paths))); }
            }).is_err() { complete(id, None); }
            1
        }
    }
}

wrap_task! {
    struct Selected { id: u64, paths: Option<Vec<PathBuf>>, }
    impl Task {
        fn execute(&self) { complete(self.id, self.paths.as_deref()); }
    }
}

fn complete(id: u64, paths: Option<&[PathBuf]>) {
    let pending = PENDING.with_borrow_mut(|pending| {
        if pending.as_ref().is_some_and(|pending| pending.id == id) {
            pending.take()
        } else {
            None
        }
    });
    let Some(Pending {
        page,
        callback: Some(callback),
        ..
    }) = pending
    else {
        return;
    };
    let Some(paths) = paths.filter(|paths| !paths.is_empty() && page.current()) else {
        callback.cancel();
        return;
    };
    let mut cef_paths = CefStringList::new();
    for path in paths {
        let Some(path) = path.to_str().filter(|_| path.is_absolute()) else {
            callback.cancel();
            return;
        };
        if !cef_paths.append(path) {
            callback.cancel();
            return;
        }
    }
    callback.cont(Some(&mut cef_paths));
}

//! Local files are selected by the operator in the window owning a website.
use super::{
    downloads::{self, Policy},
    external_link, Browser,
};
use gtk::{glib, prelude::*};
use std::{
    cell::{Cell, RefCell},
    fs,
    path::PathBuf,
    rc::Rc,
};
use tauri::Url;
use webkit2gtk::{FileChooserRequest, FileChooserRequestExt, LoadEvent, WebView, WebViewExt};

#[derive(Default)]
struct Choice {
    cancelled: Cell<bool>,
    dialog: RefCell<Option<gtk::Dialog>>,
}

impl Choice {
    fn cancel(&self) {
        self.cancelled.set(true);
        if let Some(dialog) = self.dialog.borrow().as_ref() {
            dialog.response(gtk::ResponseType::Cancel);
        }
    }

    async fn answer(&self, dialog: &impl IsA<gtk::Dialog>) -> gtk::ResponseType {
        self.dialog.replace(Some(dialog.as_ref().clone()));
        let answer = downloads::answer(dialog).await;
        self.dialog.take();
        answer
    }
}

async fn choose(
    parent: &gtk::Window,
    source: &Url,
    request: &FileChooserRequest,
    state: &Choice,
    policy: Policy,
) -> Result<Vec<PathBuf>, &'static str> {
    if policy == Policy::Block {
        return Err("Uploads are blocked in Browser settings");
    }
    if policy == Policy::Ask {
        let detail = format!(
            "The page can read the files you select.\n{}",
            source.origin().ascii_serialization()
        );
        let dialog = downloads::approval_dialog(parent, "Allow file selection?", &detail);
        let response = state.answer(&dialog).await;
        downloads::dismiss(&dialog, response);
        if response != gtk::ResponseType::Accept || state.cancelled.get() {
            return Ok(Vec::new());
        }
    }
    let dialog = downloads::chooser(
        parent,
        "Choose files to upload",
        gtk::FileChooserAction::Open,
        "Select",
        &glib::home_dir(),
    );
    dialog.set_local_only(true);
    dialog.set_select_multiple(request.selects_multiple());
    if let Some(filter) = request.mime_types_filter() {
        dialog.add_filter(filter);
    }
    let response = state.answer(&dialog).await;
    let paths = if response == gtk::ResponseType::Accept {
        dialog.filenames()
    } else {
        Vec::new()
    };
    downloads::dismiss(&dialog, response);
    Ok(paths)
}

pub(super) fn attach(view: &WebView, browser: Browser, host: Url) {
    view.connect_run_file_chooser(move |view, request| {
        let Some(source) = view.uri().and_then(|uri| external_link(&uri, &host).ok()) else {
            request.cancel();
            return true;
        };
        let Some((parent, ui)) = downloads::owner(view) else {
            request.cancel();
            return true;
        };
        if ui.choosing.replace(true) {
            request.cancel();
            return true;
        }
        *ui.status.borrow_mut() = None;
        *ui.upload_status.borrow_mut() = None;
        let state = Rc::new(Choice::default());
        let navigation = state.clone();
        let load = view.connect_load_changed(move |_, event| {
            if event == LoadEvent::Started {
                navigation.cancel();
            }
        });
        let visibility = state.clone();
        let unmap = view.connect_unmap(move |_| visibility.cancel());
        let (view, request, browser, host) =
            (view.clone(), request.clone(), browser.clone(), host.clone());
        glib::MainContext::default().spawn_local(async move {
            let chosen = async {
                let settings = tauri::async_runtime::spawn(async move {
                    downloads::settings(&browser, &host).await
                })
                .await
                .map_err(|_| "Could not read upload settings")?
                .map_err(|_| "Could not read upload settings")?;
                if state.cancelled.get() {
                    return Ok(Vec::new());
                }
                choose(&parent, &source, &request, &state, settings.upload_policy()).await
            }
            .await;
            view.disconnect(load);
            view.disconnect(unmap);
            ui.choosing.set(false);
            let paths = match chosen {
                Ok(paths) if !state.cancelled.get() && view.is_mapped() && !paths.is_empty() => {
                    paths
                }
                Ok(_) => {
                    *ui.upload_status.borrow_mut() = Some("Upload selection cancelled".into());
                    request.cancel();
                    return;
                }
                Err(error) => {
                    *ui.upload_status.borrow_mut() = Some(error.into());
                    request.cancel();
                    return;
                }
            };
            let files = paths
                .iter()
                .map(|path| {
                    fs::metadata(path)
                        .ok()
                        .filter(|metadata| metadata.is_file())
                        .and_then(|_| path.to_str())
                })
                .collect::<Option<Vec<_>>>();
            if let Some(files) = files {
                request.select_files(&files);
            } else {
                *ui.upload_status.borrow_mut() = Some("A selected file cannot be opened".into());
                request.cancel();
            }
        });
        true
    });
}

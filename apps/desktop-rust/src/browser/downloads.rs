use super::{
    download_history::{History, State},
    external_link, Browser, GTK_BROWSER,
};
use gtk::{glib, prelude::*};
use serde::Deserialize;
use std::{
    cell::{Cell, RefCell},
    collections::HashSet,
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
    rc::Rc,
    sync::Arc,
};
use tauri::Url;
use webkit2gtk::{
    Download, DownloadExt, URIRequestExt, URIResponseExt, WebContext, WebContextExt, WebView,
};

#[derive(Default)]
pub(super) struct Ui {
    pub(super) choosing: Cell<bool>,
    pub(super) status: RefCell<Option<String>>,
    pub(super) upload_status: RefCell<Option<String>>,
}

#[derive(Clone, Copy, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub(super) enum Policy {
    Allow,
    Ask,
    Block,
}

#[derive(Deserialize)]
struct Permissions {
    downloads: Policy,
    uploads: Policy,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Settings {
    download_directory: PathBuf,
    ask_where_to_save: bool,
    download_policy: Policy,
    upload_policy: Policy,
    browser_permissions: Option<Permissions>,
}

impl Settings {
    fn policy(&self) -> Policy {
        self.browser_permissions
            .as_ref()
            .map_or(self.download_policy, |value| value.downloads)
    }

    pub(super) fn upload_policy(&self) -> Policy {
        self.browser_permissions
            .as_ref()
            .map_or(self.upload_policy, |value| value.uploads)
    }

    fn directory(&self) -> PathBuf {
        if self.download_directory.as_os_str().is_empty() {
            glib::user_special_dir(glib::UserDirectory::Downloads)
                .unwrap_or_else(|| glib::home_dir().join("Downloads"))
        } else {
            self.download_directory.clone()
        }
    }
}

pub(super) async fn settings(browser: &Browser, host: &Url) -> Result<Settings, String> {
    serde_json::from_value(browser.settings(host).await?)
        .map_err(|_| "The Host returned invalid download settings".into())
}

fn suggested_name(name: &str) -> String {
    name.rsplit(['/', '\\'])
        .next()
        .filter(|name| !matches!(*name, "" | "." | ".."))
        .map(|name| {
            name.chars()
                .map(|ch| if ch.is_control() { '_' } else { ch })
                .collect()
        })
        .unwrap_or_else(|| "download".into())
}

fn available_path(
    directory: &Path,
    name: &str,
    reserved: &HashSet<PathBuf>,
) -> Result<PathBuf, String> {
    let (stem, extension) = name
        .rsplit_once('.')
        .filter(|(stem, _)| !stem.is_empty())
        .map_or((name, String::new()), |(stem, extension)| {
            (stem, format!(".{extension}"))
        });
    for suffix in 0..10_000 {
        let path = if suffix == 0 {
            directory.join(name)
        } else {
            directory.join(format!("{stem} ({suffix}){extension}"))
        };
        if reserved.contains(&path) {
            continue;
        }
        match fs::symlink_metadata(&path) {
            Ok(_) => continue,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(path),
            Err(_) => return Err("The download folder is unavailable".into()),
        }
    }
    Err("No unused download filename is available".into())
}

pub(super) fn chooser(
    parent: &gtk::Window,
    title: &str,
    action: gtk::FileChooserAction,
    button: &str,
    directory: &Path,
) -> gtk::FileChooserDialog {
    let dialog = gtk::FileChooserDialog::new(Some(title), Some(parent), action);
    dialog.set_modal(true);
    dialog.set_destroy_with_parent(true);
    dialog.add_button("Cancel", gtk::ResponseType::Cancel);
    dialog.add_button(button, gtk::ResponseType::Accept);
    dialog.set_default_response(gtk::ResponseType::Accept);
    dialog.set_current_folder(directory);
    dialog
}

pub(super) async fn answer(dialog: &impl IsA<gtk::Dialog>) -> gtk::ResponseType {
    let dialog: &gtk::Dialog = dialog.as_ref();
    let destroy = dialog.connect_destroy(|dialog| dialog.response(gtk::ResponseType::DeleteEvent));
    let result = dialog.run_future().await;
    if result != gtk::ResponseType::DeleteEvent {
        dialog.disconnect(destroy);
    }
    result
}

pub(super) fn dismiss(dialog: &impl IsA<gtk::Window>, response: gtk::ResponseType) {
    if response != gtk::ResponseType::DeleteEvent {
        // Release the modal grab before the Browser handles another click.
        let dialog: &gtk::Window = dialog.as_ref();
        dialog.hide();
        dialog.close();
    }
}

pub(super) async fn pick_directory(
    parent: &gtk::Window,
    settings: &Settings,
) -> Result<Option<String>, String> {
    let dialog = chooser(
        parent,
        "Download folder",
        gtk::FileChooserAction::SelectFolder,
        "Select",
        &settings.directory(),
    );
    let response = answer(&dialog).await;
    let path = (response == gtk::ResponseType::Accept)
        .then(|| dialog.filename())
        .flatten();
    dismiss(&dialog, response);
    path.map(|path| {
        path.into_os_string()
            .into_string()
            .map_err(|_| "The folder name is not UTF-8".into())
    })
    .transpose()
}

async fn confirm(parent: &gtk::Window, name: &str, source: &Url) -> bool {
    let dialog = approval_dialog(
        parent,
        "Allow download?",
        &format!("{name}\n{}", source.origin().ascii_serialization()),
    );
    let response = answer(&dialog).await;
    dismiss(&dialog, response);
    response == gtk::ResponseType::Accept
}

pub(super) fn approval_dialog(
    parent: &gtk::Window,
    title: &str,
    detail: &str,
) -> gtk::MessageDialog {
    let dialog = gtk::MessageDialog::builder()
        .title(title)
        .transient_for(parent)
        .modal(true)
        .destroy_with_parent(true)
        .message_type(gtk::MessageType::Question)
        .text(title)
        .secondary_text(detail)
        .build();
    dialog.add_button("Cancel", gtk::ResponseType::Cancel);
    dialog.add_button("Allow", gtk::ResponseType::Accept);
    dialog.set_default_response(gtk::ResponseType::Cancel);
    dialog
}

async fn destination(
    parent: &gtk::Window,
    settings: &Settings,
    name: &str,
    reserved: &RefCell<HashSet<PathBuf>>,
) -> Result<Option<(PathBuf, bool)>, String> {
    let directory = settings.directory();
    if !directory.is_absolute() || fs::create_dir_all(&directory).is_err() {
        return Err("The download folder is unavailable".into());
    }
    let proposed = available_path(&directory, name, &reserved.borrow())?;
    if !settings.ask_where_to_save {
        return Ok(Some((proposed, false)));
    }
    let dialog = chooser(
        parent,
        "Save download",
        gtk::FileChooserAction::Save,
        "Save",
        &directory,
    );
    dialog.set_current_name(
        proposed
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or(name),
    );
    dialog.set_do_overwrite_confirmation(true);
    let confirmed = Rc::new(RefCell::new(None));
    let requested = confirmed.clone();
    dialog.connect_confirm_overwrite(move |dialog| {
        *requested.borrow_mut() = dialog.filename();
        gtk::FileChooserConfirmation::Confirm
    });
    let response = answer(&dialog).await;
    let path = (response == gtk::ResponseType::Accept)
        .then(|| dialog.filename())
        .flatten();
    dismiss(&dialog, response);
    Ok(path.map(|path| {
        let overwrite = confirmed.borrow().as_ref() == Some(&path);
        (path, overwrite)
    }))
}

pub(super) fn owner(view: &WebView) -> Option<(gtk::Window, Rc<Ui>)> {
    if !view.is_mapped() {
        return None;
    }
    let window = view.toplevel().and_downcast::<gtk::Window>()?;
    let ui = GTK_BROWSER.with(|browser| {
        browser
            .try_borrow()
            .ok()?
            .windows
            .values()
            .find(|tabs| tabs.items.iter().any(|page| &page.view == view))
            .map(|tabs| tabs.downloads.clone())
    })?;
    Some((window, ui))
}

fn receive(download: &Download, host: &Url) -> Option<Url> {
    let uri = download.response()?.uri()?;
    external_link(&uri, host).ok()
}

pub(super) fn attach(context: &WebContext, browser: Browser, host: Url) {
    let reserved = Rc::new(RefCell::new(HashSet::new()));
    context.connect_download_started(move |_, download| {
        let Some(view) = download.web_view() else {
            download.cancel();
            return;
        };
        let Some((parent, ui)) = owner(&view) else {
            download.cancel();
            return;
        };
        if download
            .request()
            .and_then(|request| request.uri())
            .is_none_or(|uri| external_link(&uri, &host).is_err())
        {
            download.cancel();
            return;
        }
        let (browser, host, reserved) = (browser.clone(), host.clone(), reserved.clone());
        download.connect_decide_destination(move |download, filename| {
            let Some(source) = receive(download, &host) else {
                download.cancel();
                return true;
            };
            let name = suggested_name(filename);
            let history = browser.history.clone();
            let id = history.start(&name, &source);
            if ui.choosing.replace(true) {
                history.finish(&id, State::Cancelled, None);
                download.cancel();
                return true;
            }
            *ui.status.borrow_mut() = None;
            *ui.upload_status.borrow_mut() = None;
            let (download, browser, host, reserved, view, parent, ui) = (
                download.clone(),
                browser.clone(),
                host.clone(),
                reserved.clone(),
                view.clone(),
                parent.clone(),
                ui.clone(),
            );
            glib::MainContext::default().spawn_local(async move {
                let result = async {
                    let settings =
                        tauri::async_runtime::spawn(async move { settings(&browser, &host).await })
                            .await
                            .map_err(|_| "Could not read download settings")??;
                    if !view.is_mapped() {
                        return Ok(None);
                    }
                    match settings.policy() {
                        Policy::Block => {
                            return Err("Downloads are blocked in Browser settings".to_owned())
                        }
                        Policy::Ask if !confirm(&parent, &name, &source).await => return Ok(None),
                        _ => {}
                    }
                    destination(&parent, &settings, &name, &reserved).await
                }
                .await;
                ui.choosing.set(false);
                match result {
                    Ok(Some((path, overwrite))) if view.is_mapped() => {
                        start_transfer(&download, path, overwrite, &reserved, &ui, history, id)
                    }
                    Ok(_) => {
                        history.finish(&id, State::Cancelled, None);
                        *ui.status.borrow_mut() = Some("Download cancelled".into());
                        download.cancel();
                    }
                    Err(error) => {
                        history.finish(&id, State::Cancelled, None);
                        *ui.status.borrow_mut() = Some(error);
                        download.cancel();
                    }
                }
            });
            true
        });
    });
}

pub(super) fn smoke_dialog(window: &tauri::WebviewWindow, action: &str) {
    let (title, response) = match action {
        "deny" => ("Allow download?", gtk::ResponseType::Cancel),
        "allow" => ("Allow download?", gtk::ResponseType::Accept),
        "cancel-save" => ("Save download", gtk::ResponseType::Cancel),
        "save" => ("Save download", gtk::ResponseType::Accept),
        "folder" => ("Download folder", gtk::ResponseType::Accept),
        "upload-deny" => ("Allow file selection?", gtk::ResponseType::Cancel),
        "upload-allow" => ("Allow file selection?", gtk::ResponseType::Accept),
        "upload-cancel" | "upload-wait" => ("Choose files to upload", gtk::ResponseType::Cancel),
        "upload-one" | "upload-both" => ("Choose files to upload", gtk::ResponseType::Accept),
        _ => return,
    };
    let action = action.to_owned();
    let caller = window.clone();
    let _ = window.run_on_main_thread(move || {
        glib::MainContext::default().spawn_local(async move {
            let Ok(parent) = caller.gtk_window() else {
                return;
            };
            for _ in 0..100 {
                let dialog = gtk::Window::list_toplevels()
                    .into_iter()
                    .filter_map(|widget| widget.downcast::<gtk::Dialog>().ok())
                    .find(|dialog| {
                        dialog.is_visible()
                            && dialog.title().as_deref() == Some(title)
                            && dialog.transient_for().as_ref()
                                == Some(parent.upcast_ref::<gtk::Window>())
                    });
                if let Some(dialog) = dialog {
                    if action == "upload-wait" {
                        let _ = caller
                            .eval("window.dispatchEvent(new Event('hydra-browser-smoke-dialog'))");
                        return;
                    }
                    if title == "Download folder" {
                        let Some(path) = std::env::var_os("HYDRA_DESKTOP_DOWNLOAD_FOLDER_FIXTURE")
                        else {
                            return;
                        };
                        let Some(chooser) = dialog.downcast_ref::<gtk::FileChooserDialog>() else {
                            return;
                        };
                        if !chooser.set_filename(PathBuf::from(path)) {
                            return;
                        }
                        glib::timeout_future(std::time::Duration::from_millis(250)).await;
                    }
                    if matches!(action.as_str(), "upload-one" | "upload-both") {
                        let Some(path) = std::env::var_os("HYDRA_DESKTOP_UPLOAD_DIRECTORY_FIXTURE")
                        else {
                            return;
                        };
                        let directory = PathBuf::from(path);
                        let Some(chooser) = dialog.downcast_ref::<gtk::FileChooserDialog>() else {
                            return;
                        };
                        let multiple = action == "upload-both";
                        if chooser.selects_multiple() != multiple
                            || chooser.filter().is_none()
                            || !chooser.set_current_folder(&directory)
                        {
                            return;
                        }
                        glib::timeout_future(std::time::Duration::from_millis(250)).await;
                        if multiple {
                            chooser.select_all();
                        } else if !chooser.select_filename(directory.join("upload one.txt")) {
                            return;
                        }
                        glib::timeout_future(std::time::Duration::from_millis(250)).await;
                        if chooser.filenames().len() != if multiple { 2 } else { 1 } {
                            return;
                        }
                    }
                    if let Some(button) = dialog
                        .widget_for_response(response)
                        .and_downcast::<gtk::Button>()
                    {
                        button.emit_clicked();
                        let _ = caller
                            .eval("window.dispatchEvent(new Event('hydra-browser-smoke-dialog'))");
                    }
                    return;
                }
                glib::timeout_future(std::time::Duration::from_millis(50)).await;
            }
        });
    });
}

fn start_transfer(
    download: &Download,
    path: PathBuf,
    overwrite: bool,
    reserved: &Rc<RefCell<HashSet<PathBuf>>>,
    ui: &Rc<Ui>,
    history: Arc<History>,
    id: String,
) {
    let Ok(uri) = Url::from_file_path(&path) else {
        history.finish(&id, State::Interrupted, None);
        *ui.status.borrow_mut() = Some("The download destination is invalid".into());
        download.cancel();
        return;
    };
    if !reserved.borrow_mut().insert(path.clone()) {
        history.finish(&id, State::Interrupted, None);
        *ui.status.borrow_mut() = Some("Another download is using that filename".into());
        download.cancel();
        return;
    }
    let failed = Rc::new(Cell::new(false));
    let failure = failed.clone();
    download.connect_failed(move |_, _| failure.set(true));
    let (reserved, ui) = (reserved.clone(), ui.clone());
    let destination = uri.clone();
    *ui.status.borrow_mut() = Some("Downloading…".into());
    download.connect_finished(move |_| {
        reserved.borrow_mut().remove(&path);
        if failed.get() {
            history.finish(&id, State::Interrupted, None);
        } else {
            history.finish(&id, State::Completed, Some(&destination));
        }
        *ui.status.borrow_mut() = Some(if failed.get() {
            "Download failed".into()
        } else {
            format!(
                "Saved {}",
                path.file_name().unwrap_or_default().to_string_lossy()
            )
        });
    });
    download.set_allow_overwrite(overwrite);
    download.set_destination(uri.as_str());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upload_uses_the_saved_group_then_the_legacy_setting() {
        let mut values = serde_json::json!({
            "downloadDirectory": "", "askWhereToSave": false, "downloadPolicy": "allow", "uploadPolicy": "block",
        });
        let settings: Settings = serde_json::from_value(values.clone()).unwrap();
        assert!(settings.upload_policy() == Policy::Block);
        values["browserPermissions"] =
            serde_json::json!({ "downloads": "allow", "uploads": "ask" });
        let settings: Settings = serde_json::from_value(values).unwrap();
        assert!(settings.upload_policy() == Policy::Ask);
    }

    #[test]
    fn filenames_cannot_escape_or_share_reserved_paths() {
        let name = suggested_name("..\\elsewhere/report.txt");
        assert_eq!(name, "report.txt");
        assert_eq!(suggested_name("../.."), "download");
        let directory = Path::new("/not-a-download-fixture");
        let reserved = HashSet::from([
            directory.join("report.txt"),
            directory.join("report (1).txt"),
        ]);
        assert_eq!(
            available_path(directory, &name, &reserved).unwrap(),
            directory.join("report (2).txt")
        );
    }
}

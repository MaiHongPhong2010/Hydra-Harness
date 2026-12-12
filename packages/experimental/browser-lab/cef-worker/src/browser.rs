use cef::*;
use serde_json::{Value as Json, json};
use std::{
    cell::RefCell,
    collections::BTreeMap,
    io::{self, BufRead, Write},
    ptr,
    time::Instant,
};
use url::Url;
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM},
    System::LibraryLoader::GetModuleHandleW,
    UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, GetClientRect, IsWindowVisible, MoveWindow,
        PostMessageW, RegisterClassW, SW_HIDE, SW_SHOWNA, ShowWindow, WM_CLOSE, WM_SIZE, WNDCLASSW, WS_CHILD,
        WS_CLIPCHILDREN, WS_CLIPSIBLINGS, WS_EX_NOACTIVATE, WS_OVERLAPPEDWINDOW,
    },
};

mod activity;
mod agent_tabs;
mod annotation;
mod autofill;
mod clipboard;
mod context_actions;
mod diagnostics;
mod devtools;
mod dialog;
mod document_tools;
mod download;
mod favicon;
mod file_picker;
mod focus;
mod form;
mod frame;
mod gesture;
mod keyboard;
mod media;
mod navigation;
mod page_controls;
mod page_agent;
mod page_script;
mod pointer;
mod pointer_scope;
mod pointer_window;
mod profile_data;
mod print_dialog;
mod raw_cdp;
mod readiness;
mod regex_matcher;
mod screenshot;
mod search;
mod site_info;
mod site_permissions;
mod tab_controls;
mod ui_changes;
mod upload;
#[cfg(debug_assertions)]
mod user_fixture;
mod user_page;
mod wait;

const MAX_FRAME_BYTES: usize = 2 * 1024 * 1024;
const MAX_AX_NODES: usize = 2_000;
type Reply = Box<dyn FnOnce(Result<Json, String>)>;

struct Navigation {
    initial_url: String,
    target_url: String,
    accepted_origin: Option<String>,
    actor: navigation::Actor,
    complete_on_address_change: bool,
    previous_origin: Option<String>,
    click_request: Option<navigation::ClickRequest>,
    done: Option<Reply>,
}

impl Navigation {
    fn started_form(&self) -> bool {
        self.click_request.as_ref().is_some_and(navigation::ClickRequest::is_form) && self.accepted_origin.is_some()
    }

    fn respond(self, result: Result<Json, String>) {
        let started_form = self.started_form();
        if let Some(done) = self.done {
            done(result.map_err(|error| if started_form {
                format!("The Browser started the form submission. {error}")
            } else { error }));
        }
    }
}

struct PendingCommand {
    done: Reply,
    reports_dialog: bool,
    session: Option<String>,
    attach: bool,
}

struct Tab {
    browser: Browser,
    surface: HWND,
    _observer: Option<Registration>,
    origin: Option<String>,
    document: u64,
    document_instance: u64,
    capture_frame_revision: u64,
    isolated_zoom_document: Option<u64>,
    last_observation: Option<(u64, Instant)>,
    last_visit: Option<String>,
    viewport_overridden: bool,
    renderer_lost: bool,
    history_reset: bool,
    navigation: Option<Navigation>,
    dialog: Option<dialog::ActiveDialog>,
    upload: upload::TabUploads,
    ui_baseline: Option<ui_changes::Baseline>,
    visual_capture: Option<screenshot::VisualCapture>,
    download_denial: Option<String>,
    diagnostics: diagnostics::Diagnostics,
    title: String,
    favicon: favicon::Favicon,
    source: Option<document_tools::SourceTab>,
}

impl Tab {
    fn history_directions(&self) -> (bool, bool) {
        (
            !self.history_reset && self.browser.can_go_back() == 1,
            !self.history_reset && self.browser.can_go_forward() == 1,
        )
    }
}

#[derive(Default)]
struct State {
    parent: HWND,
    tabs: BTreeMap<i32, Tab>,
    visible_tab: Option<i32>,
    panel_visible: bool,
    panel_window: Option<u64>,
    view_revision: u64,
    agent_tab: Option<i32>,
    agent_pinned: bool,
    activity: activity::Activity,
    pointer: pointer::Indicator,
    agent_tab_closes: BTreeMap<i32, Reply>,
    next_message: i32,
    next_dialog: u64,
    next_upload: u64,
    next_visual_capture: u64,
    pending: BTreeMap<(i32, i32), PendingCommand>,
    fixture_viewport: Option<(i32, i32)>,
    closing: bool,
}

thread_local! { static STATE: RefCell<State> = RefCell::new(State::default()); }

impl State {
    fn displayed_tab(&self, id: i32) -> Option<&Tab> {
        if self.closing || !self.panel_visible || self.visible_tab != Some(id) {
            return None;
        }
        self.tabs.get(&id).filter(|tab| unsafe { IsWindowVisible(tab.surface) != 0 })
    }

    fn visible_user_tab(&self, id: i32) -> Option<&Tab> {
        if self.agent_tab == Some(id) { return None; }
        self.displayed_tab(id)
    }

    fn select(&mut self, id: Option<i32>) {
        if self.visible_tab != id {
            self.pointer.clear();
            self.visible_tab = id;
            self.view_revision += 1;
        }
    }
}

fn append_feature(command_line: &CommandLine, switch: &str, feature: &str) {
    let switch = CefString::from(switch);
    let mut features = CefString::from(&command_line.switch_value(Some(&switch))).to_string();
    if features.split(',').any(|value| value == feature) { return; }
    if !features.is_empty() { features.push(','); }
    features.push_str(feature);
    command_line.append_switch_with_value(Some(&switch), Some(&CefString::from(features.as_str())));
}

wrap_app! {
    pub(crate) struct WorkerApp { retry_network_sandbox: bool }
    impl App {
        fn browser_process_handler(&self) -> Option<BrowserProcessHandler> { Some(Startup::new()) }
        fn on_before_command_line_processing(&self, process_type: Option<&CefString>, command_line: Option<&mut CommandLine>) {
            let Some(command_line) = command_line.filter(|_| process_type.is_none_or(|process| process.to_string().is_empty())) else { return; };
            command_line.append_switch(Some(&CefString::from("disable-default-apps")));
            if let Some(port) = crate::protected_host::port() {
                let rules = format!("MAP *:{port} ^NOTFOUND");
                command_line.append_switch_with_value(Some(&CefString::from("host-resolver-rules")),
                    Some(&CefString::from(rules.as_str())));
            }
            append_feature(command_line, "enable-features", "NetworkServiceSandbox");
            if self.retry_network_sandbox {
                append_feature(command_line, "disable-features", "PersistFailedLaunchState");
            }
            if std::env::var("HYDRA_CEF_LAB_TEST_MEDIA_DEVICES").is_ok_and(|value| value == "1") {
                command_line.append_switch(Some(&CefString::from("use-fake-device-for-media-stream")));
            }
            if let Some(path) = profile_data::extension_directory() {
                command_line.append_switch_with_value(Some(&CefString::from("load-extension")),
                    Some(&CefString::from(path.to_string_lossy().as_ref())));
            }
        }
    }
}

wrap_browser_process_handler! {
    struct Startup;
    impl BrowserProcessHandler {
        fn on_context_initialized(&self) {
            let window = create_window();
            if window.is_null() {
                eprintln!("CEF lab could not create its browser surface");
                quit_message_loop();
                return;
            }
            STATE.with_borrow_mut(|state| state.parent = window);
            if new_tab(true).is_err() {
                eprintln!("CEF lab could not create its first tab");
                close();
                return;
            }
            let mut ready = json!({"type":"ready","handle":format!("{:x}", window as usize)});
            if let Some(port) = crate::protected_host::port() { ready["protectedHostPort"] = json!(port); }
            send(ready);
            publish_tabs();
            std::thread::spawn(read_commands);
        }
    }
}

wrap_client! {
    struct WorkerClient;
    impl Client {
        fn life_span_handler(&self) -> Option<LifeSpanHandler> { Some(Lifespan::new()) }
        fn load_handler(&self) -> Option<LoadHandler> { Some(Loads::new()) }
        fn request_handler(&self) -> Option<RequestHandler> { Some(NavigationPolicy::new()) }
        fn display_handler(&self) -> Option<DisplayHandler> { Some(Display::new()) }
        fn download_handler(&self) -> Option<DownloadHandler> { Some(Downloads::new()) }
        fn dialog_handler(&self) -> Option<DialogHandler> { Some(file_picker::Handler::new()) }
        fn drag_handler(&self) -> Option<DragHandler> { Some(UserFileDrop::new()) }
        fn jsdialog_handler(&self) -> Option<JsdialogHandler> { Some(dialog::Handler::new()) }
        fn permission_handler(&self) -> Option<PermissionHandler> { Some(Permissions::new()) }
        fn frame_handler(&self) -> Option<FrameHandler> { Some(TabFrames::new()) }
        fn context_menu_handler(&self) -> Option<ContextMenuHandler> { Some(autofill::Handler::new()) }
        fn find_handler(&self) -> Option<FindHandler> { Some(page_controls::FindHandlerImpl::new()) }
        fn keyboard_handler(&self) -> Option<KeyboardHandler> { Some(page_controls::Keys::new()) }
        fn focus_handler(&self) -> Option<FocusHandler> { Some(focus::Handler::new()) }
    }
}

wrap_drag_handler! {
    struct UserFileDrop;
    impl DragHandler {
        fn on_drag_enter(&self, browser: Option<&mut Browser>, data: Option<&mut DragData>, _mask: DragOperationsMask) -> i32 {
            if !data.is_some_and(|data| data.is_file() != 0) {
                return 0;
            }
            let allowed = browser.is_some_and(|browser| {
                let user_tab = STATE.with_borrow(|state| state.visible_user_tab(browser.identifier()).is_some());
                user_tab && browser.main_frame().is_some_and(|frame| {
                    http_url(&CefString::from(&frame.url()).to_string()).is_some()
                })
            });
            i32::from(!allowed)
        }
    }
}

wrap_display_handler! {
    struct Display;
    impl DisplayHandler {
        fn on_favicon_urlchange(&self, browser: Option<&mut Browser>, icon_urls: Option<&mut CefStringList>) {
            if let Some(browser) = browser { favicon::update(browser, icon_urls); }
        }

        fn on_address_change(&self, browser: Option<&mut Browser>, frame: Option<&mut Frame>, url: Option<&CefString>) {
            if let Some(((browser, _), url)) = browser.zip(frame.filter(|frame| frame.is_main() == 1)).zip(url) {
                let id = browser.identifier();
                if document_tools::is_source(id) { publish_tabs(); return; }
                STATE.with_borrow_mut(|state| {
                    if let Some(tab) = state.tabs.get_mut(&id) { tab.history_reset = false; }
                });
                let url = url.to_string();
                page_script::changed_url(id, &url);
                download::changed_url(id, &url);
                file_picker::changed_url(id, &url);
                navigation::changed_url(id, &url);
                cancel_stale_user_interactions();
                record_visit(id, &url, true);
                let history = STATE.with_borrow(|state| state.tabs.get(&id)
                    .and_then(|tab| tab.navigation.as_ref()).is_some_and(|nav| nav.complete_on_address_change));
                if history { complete_navigation(id, &url, Ok(navigation_result(id, &url))); }
                publish_tabs();
            }
        }

        fn on_title_change(&self, browser: Option<&mut Browser>, title: Option<&CefString>) {
            let Some((browser, title)) = browser.zip(title) else { return };
            let id = browser.identifier();
            if document_tools::is_source(id) { return; }
            let title: String = title.to_string().chars().take(200).collect();
            let url = browser.main_frame().and_then(|frame| history_url(&CefString::from(&frame.url()).to_string()));
            let Some(updates_visit) = STATE.with_borrow_mut(|state| {
                let tab = state.tabs.get_mut(&id)?;
                tab.title.clone_from(&title);
                Some(url.is_some() && tab.last_visit == url)
            }) else { return };
            if updates_visit {
                send(json!({"type":"event","event":"hydra-desktop:cef-history-title","value":{"tabId":id,"url":url,"title":title}}));
            }
            publish_tabs();
        }
    }
}

wrap_download_handler! {
    struct Downloads;
    impl DownloadHandler {
        fn can_download(&self, browser: Option<&mut Browser>, url: Option<&CefString>, _method: Option<&CefString>) -> i32 {
            if browser.as_deref().is_some_and(|browser| document_tools::is_source(browser.identifier())) { return 0; }
            i32::from(browser.zip(url).is_some_and(|(browser, url)| download::can_download(browser, &url.to_string())))
        }
        fn on_before_download(&self, browser: Option<&mut Browser>, item: Option<&mut DownloadItem>, name: Option<&CefString>, callback: Option<&mut BeforeDownloadCallback>) -> i32 {
            if browser.as_deref().is_some_and(|browser| document_tools::is_source(browser.identifier())) { return 1; }
            if let (Some(browser), Some(item), Some(name), Some(callback)) = (browser, item, name, callback) {
                download::begin(browser, item, name, callback.clone());
            }
            1
        }
        fn on_download_updated(&self, _browser: Option<&mut Browser>, item: Option<&mut DownloadItem>, _callback: Option<&mut DownloadItemCallback>) {
            if let Some(item) = item { download::updated(item); }
        }
    }
}

wrap_permission_handler! {
    struct Permissions;
    impl PermissionHandler {
        fn on_request_media_access_permission(&self, browser: Option<&mut Browser>, frame: Option<&mut Frame>, origin: Option<&CefString>, requested: u32, callback: Option<&mut MediaAccessCallback>) -> i32 {
            if let Some(callback) = callback {
                if let Some(((browser, frame), origin)) = browser.zip(frame).zip(origin) {
                    media::request(browser, frame, &origin.to_string(), requested, callback.clone());
                } else {
                    callback.cont(0);
                }
            }
            1
        }
        fn on_show_permission_prompt(&self, browser: Option<&mut Browser>, prompt: u64, origin: Option<&CefString>, requested: u32, callback: Option<&mut PermissionPromptCallback>) -> i32 {
            if let Some(callback) = callback {
                if let Some((browser, origin)) = browser.zip(origin) {
                    site_permissions::request(browser, prompt, &origin.to_string(), requested, callback.clone());
                } else {
                    callback.cont(PermissionRequestResult::DISMISS);
                }
            }
            1
        }
        fn on_dismiss_permission_prompt(&self, _browser: Option<&mut Browser>, prompt: u64, _result: PermissionRequestResult) {
            site_permissions::dismissed(prompt);
        }
    }
}

wrap_frame_handler! {
    struct TabFrames;
    impl FrameHandler {
        fn on_frame_created(&self, browser: Option<&mut Browser>, _frame: Option<&mut Frame>) {
            if let Some(browser) = browser { screenshot::frames_changed(browser.identifier()); }
        }
        fn on_frame_detached(&self, browser: Option<&mut Browser>, frame: Option<&mut Frame>) {
            if let Some((browser, frame)) = browser.zip(frame) {
                screenshot::frames_changed(browser.identifier());
                media::detached(browser, frame);
            }
        }
    }
}

wrap_life_span_handler! {
    struct Lifespan;
    impl LifeSpanHandler {
        fn on_before_popup(&self, browser: Option<&mut Browser>, _frame: Option<&mut Frame>, _popup_id: i32, target_url: Option<&CefString>, _target_frame_name: Option<&CefString>, _target_disposition: WindowOpenDisposition, user_gesture: i32, _popup_features: Option<&PopupFeatures>, _window_info: Option<&mut WindowInfo>, _client: Option<&mut Option<Client>>, _settings: Option<&mut BrowserSettings>, _extra_info: Option<&mut Option<DictionaryValue>>, _no_javascript_access: Option<&mut i32>) -> i32 {
            if let Some((browser, url)) = browser.zip(target_url) {
                let tab_id = browser.identifier();
                if document_tools::is_source(tab_id) { return 1; }
                let agent = STATE.with_borrow(|state| state.agent_tab == Some(tab_id));
                if let Some(revision) = document(tab_id).filter(|_| user_gesture == 1) {
                    navigation::schedule_popup(browser, revision, url.to_string(), agent);
                }
            }
            1
        }

        fn do_close(&self, browser: Option<&mut Browser>) -> i32 {
            let owner = browser.and_then(|browser| STATE.with_borrow(|state| state.tabs.get(&browser.identifier()).map(|tab| tab.surface)));
            if let Some(owner) = owner { unsafe { PostMessageW(owner, WM_CLOSE, 0, 0) }; }
            1
        }

        fn on_before_close(&self, browser: Option<&mut Browser>) {
            if let Some(browser) = browser { remove_tab(browser.identifier()); }
        }
    }
}

wrap_load_handler! {
    struct Loads;
    impl LoadHandler {
        fn on_loading_state_change(&self, _browser: Option<&mut Browser>, _loading: i32, _back: i32, _forward: i32) {
            let _ = post_task(ThreadId::UI, Some(&mut PublishTabs::new()));
        }

        fn on_load_start(&self, browser: Option<&mut Browser>, frame: Option<&mut Frame>, _transition: TransitionType) {
            if browser.as_deref().is_some_and(|browser| document_tools::is_source(browser.identifier())) { return; }
            if let Some((browser, frame)) = browser.as_deref().zip(frame.as_deref()) {
                screenshot::frames_changed(browser.identifier());
                media::changed(browser, frame);
            }
            if let Some((browser, frame)) = browser.zip(frame.filter(|frame| frame.is_main() == 1)) {
                let id = browser.identifier();
                let url = CefString::from(&frame.url()).to_string();
                let origin = http_url(&url).map(|url| url.origin().ascii_serialization());
                let (cleared_icon, continuation, recovered, assigned) = STATE.with_borrow_mut(|state| {
                    let assigned = state.agent_tab == Some(id);
                    if assigned { state.pointer.clear(); }
                    if let Some(tab) = state.tabs.get_mut(&id) {
                        tab.origin = origin;
                        tab.document += 1;
                        tab.document_instance += 1;
                        tab.upload = upload::TabUploads::default();
                        tab.download_denial = None;
                        tab.last_visit = None;
                        let continuation = tab.navigation.as_ref().and_then(|nav| match nav.actor {
                            navigation::Actor::PageAgent(operation) if nav.accepted_origin.is_some()
                                && nav.accepted_origin == tab.origin && navigation::same_network_url(&nav.target_url, &url) => Some((operation, tab.document_instance)),
                            _ => None,
                        });
                        return (std::mem::take(&mut tab.favicon).png.is_some(), continuation,
                            std::mem::take(&mut tab.renderer_lost), assigned);
                    }
                    (false, None, false, false)
                });
                regex_matcher::cancel(Some(id), "The Browser tab navigated during regular expression evaluation");
                raw_cdp::release(Some(id));
                page_agent::document_changed(id, continuation);
                page_script::cancel(Some(id), "The Browser document changed during JavaScript execution");
                page_controls::cancel(Some(id));
                download::cancel_pending(Some(id));
                file_picker::cancel_tab(id);
                navigation::cancel_pending(Some(id));
                frame::clear(id);
                if recovered {
                    restore_viewport(id, Box::new(|_| {}));
                    if assigned { diagnostics::start(id, Box::new(|_| {})); }
                }
                if cleared_icon { publish_tabs(); }
            }
        }

        fn on_load_end(&self, browser: Option<&mut Browser>, frame: Option<&mut Frame>, _status: i32) {
            if browser.as_deref().is_some_and(|browser| document_tools::is_source(browser.identifier())) { return; }
            if let Some((browser, frame)) = browser.as_deref().zip(frame.as_deref()) { media::ended(browser, frame); }
            if let Some((browser, frame)) = browser.zip(frame.filter(|frame| frame.is_main() == 1)) {
                let url = CefString::from(&frame.url()).to_string();
                let tab_id = browser.identifier();
                STATE.with_borrow_mut(|state| {
                    if let Some(tab) = state.tabs.get_mut(&tab_id) { tab.history_reset = false; }
                });
                record_visit(tab_id, &url, false);
                publish_tabs();
                complete_navigation(tab_id, &url, Ok(navigation_result(tab_id, &url)));
            }
        }

        fn on_load_error(&self, browser: Option<&mut Browser>, frame: Option<&mut Frame>, _code: Errorcode, _error: Option<&CefString>, failed_url: Option<&CefString>) {
            if let Some((browser, url)) = browser.zip(failed_url).filter(|_| frame.is_some_and(|frame| frame.is_main() == 1)) {
                if document_tools::is_source(browser.identifier()) {
                    if !matches!(url.to_string().as_str(), "" | "about:blank") {
                        document_tools::cancel(Some(browser.identifier()), "CEF could not load the page source");
                    }
                    return;
                }
                if let Some(origin) = http_url(&url.to_string()).map(|url| url.origin().ascii_serialization()) {
                    if navigation::blocked_browse(browser.identifier(), &origin) { return; }
                }
                complete_navigation(browser.identifier(), &url.to_string(), Err("CEF could not load the page".into()));
            }
        }
    }
}

wrap_request_handler! {
    struct NavigationPolicy;
    impl RequestHandler {
        fn on_before_browse(&self, browser: Option<&mut Browser>, frame: Option<&mut Frame>, request: Option<&mut Request>, gesture: i32, redirect: i32) -> i32 {
            let Some((browser, request)) = browser.zip(request) else { return 1 };
            let url = CefString::from(&request.url()).to_string();
            if crate::protected_host::blocked(&url) { return 1; }
            let main = frame.as_deref().is_some_and(|frame| frame.is_main() == 1);
            if let Some(allowed) = document_tools::before_browse(browser, &url, main, redirect != 0) {
                return i32::from(!allowed);
            }
            if url == "about:blank" {
                if let Some(frame) = frame {
                    media::replacing(browser, frame);
                    if frame.is_main() == 1 {
                        raw_cdp::release(Some(browser.identifier()));
                        site_permissions::cancel_tab(Some(browser.identifier()));
                    }
                }
                return 0;
            }
            let destination = http_url(&url);
            let origin = destination.as_ref().map(|url| url.origin().ascii_serialization());
            if main {
                if gesture == 1 && redirect == 0 && let Some(destination) = &destination {
                    page_agent::click_navigation_requested(browser.identifier(), destination,
                        &CefString::from(&request.method()).to_string(), navigation::is_form_submission(request.transition_type()));
                }
                if origin.as_ref().is_none_or(|origin| navigation::blocked_browse(browser.identifier(), origin)) { return 1; }
                raw_cdp::release(Some(browser.identifier()));
                if let Some(frame) = frame { media::replacing(browser, frame); }
                site_permissions::cancel_tab(Some(browser.identifier()));
                if let Some(origin) = &origin { site_permissions::prepare(origin); }
                if gesture == 1 && redirect == 0 { navigation::user_gesture(browser.identifier(), url); }
                return 0;
            }
            if origin.as_ref().is_none_or(|origin| !navigation::allow_embedded(browser.identifier(), origin)) { return 1; }
            if let Some(frame) = frame { media::replacing(browser, frame); }
            0
        }

        fn resource_request_handler(&self, _browser: Option<&mut Browser>, _frame: Option<&mut Frame>, request: Option<&mut Request>, _is_navigation: i32, _is_download: i32, _initiator: Option<&CefString>, _disable_default: Option<&mut i32>) -> Option<ResourceRequestHandler> {
            if request.is_some_and(|request| request.resource_type() == ResourceType::MAIN_FRAME) {
                Some(navigation::resource_handler())
            } else { crate::protected_host::handler() }
        }

        fn on_render_process_terminated(&self, browser: Option<&mut Browser>, _status: TerminationStatus, _code: i32, _message: Option<&CefString>) {
            let Some(browser) = browser else { return };
            let tab_id = browser.identifier();
            dialog::reset(tab_id);
            STATE.with_borrow_mut(|state| {
                if let Some(tab) = state.tabs.get_mut(&tab_id) {
                    tab.document += 1;
                    tab.document_instance += 1;
                    tab.favicon = favicon::Favicon::default();
                    tab.renderer_lost = true;
                }
            });
            fail_requests(Some(tab_id), "CEF renderer exited", false);
            media::clear(tab_id);
            send(json!({"type":"event","event":"hydra-desktop:cef-renderer-exited","value":{"tabId":tab_id}}));
            publish_tabs();
        }
    }
}

wrap_dev_tools_message_observer! {
    struct DevTools;
    impl DevToolsMessageObserver {
        fn on_dev_tools_message(&self, browser: Option<&mut Browser>, message: Option<&[u8]>) -> i32 {
            let Some((browser, message)) = browser.zip(message) else { return 0 };
            let tab = browser.identifier();
            let has_scoped_reply = STATE.with_borrow(|state| state.pending.range((tab, i32::MIN)..=(tab, i32::MAX))
                .any(|(_, pending)| pending.session.is_some()));
            if !has_scoped_reply && !raw_cdp::attached(tab)
                && !(message.starts_with(b"{\"method\":\"Target.") && frame::tracking(tab)) { return 0; }
            let Ok(value) = serde_json::from_slice::<Json>(message) else { return 0 };
            if raw_cdp::event(tab, &value, message.len()) { return 1; }
            if frame::event(tab, &value) { return 1; }
            let Some(id) = value["id"].as_i64().and_then(|id| i32::try_from(id).ok()) else {
                return i32::from(value["sessionId"].is_string());
            };
            let session = STATE.with_borrow(|state| state.pending.get(&(tab, id)).and_then(|entry| entry.session.clone()));
            let Some(session) = session else { return i32::from(value["sessionId"].is_string()); };
            let result = if value["sessionId"] == session && value["result"].is_object() {
                Ok(value["result"].clone())
            } else {
                Err("CEF could not complete the scoped browser command".into())
            };
            let _ = post_task(ThreadId::UI, Some(&mut DevToolsReply::new(tab, id, RefCell::new(Some(result)))));
            1
        }

        fn on_dev_tools_event(&self, browser: Option<&mut Browser>, method: Option<&CefString>, params: Option<&[u8]>) {
            if let Some(((browser, method), params)) = browser.zip(method).zip(params) {
                let tab = browser.identifier();
                let method = method.to_string();
                if method == "Input.dragIntercepted" {
                    gesture::record_drag(tab, params);
                } else {
                    diagnostics::record(tab, &method, params);
                }
            }
        }

        fn on_dev_tools_method_result(&self, browser: Option<&mut Browser>, id: i32, success: i32, result: Option<&[u8]>) {
            let Some(browser) = browser else { return };
            let result = if success == 1 {
                serde_json::from_slice(result.unwrap_or(b"{}")).map_err(|error| error.to_string())
            } else {
                Err("CEF could not complete the browser command".into())
            };
            // A reply may issue another DevTools command while Chromium is notifying its observers.
            let _ = post_task(ThreadId::UI, Some(&mut DevToolsReply::new(browser.identifier(), id, RefCell::new(Some(result)))));
        }
    }
}

wrap_task! {
    struct DevToolsReply { tab_id: i32, id: i32, result: RefCell<Option<Result<Json, String>>>, }
    impl Task {
        fn execute(&self) {
            let reply = STATE.with_borrow_mut(|state| state.pending.remove(&(self.tab_id, self.id)));
            if let Some((reply, result)) = reply.zip(self.result.borrow_mut().take()) { (reply.done)(result); }
        }
    }
}

wrap_task! {
    struct PublishTabs;
    impl Task {
        fn execute(&self) {
            if STATE.with_borrow(|state| !state.closing) { publish_tabs(); }
        }
    }
}

wrap_task! {
    struct Incoming { frame: Option<Json>, }
    impl Task {
        fn execute(&self) {
            match &self.frame {
                Some(frame) => {
                    handle(frame);
                    if frame["type"] == "cancel" {
                        download::finish_agent_release();
                    }
                }
                None => close(),
            }
        }
    }
}

fn read_commands() {
    use io::Read;
    let print_watch = print_dialog::watch();
    let mut stdin = io::stdin().lock();
    loop {
        let mut line = Vec::new();
        match stdin
            .by_ref()
            .take(MAX_FRAME_BYTES as u64 + 1)
            .read_until(b'\n', &mut line)
        {
            Ok(size) if size > 0 && size <= MAX_FRAME_BYTES => {
                let Ok(frame) = serde_json::from_slice::<Json>(&line) else {
                    break;
                };
                if frame["type"] == "shutdown" {
                    break;
                }
                if frame["type"] == "cancel" {
                    download::begin_agent_release();
                }
                if post_task(ThreadId::UI, Some(&mut Incoming::new(Some(frame)))) != 1 {
                    return;
                }
            }
            _ => break,
        }
    }
    drop(print_watch);
    download::shutdown();
    print_dialog::cancel();
    let _ = post_task(ThreadId::UI, Some(&mut Incoming::new(None)));
}

fn send(value: Json) {
    let mut output = io::stdout().lock();
    if serde_json::to_writer(&mut output, &value).is_ok() {
        let _ = output.write_all(b"\n");
        let _ = output.flush();
    }
}

fn send_encoded(value: &[u8]) {
    let mut output = io::stdout().lock();
    let _ = output.write_all(value);
    let _ = output.write_all(b"\n");
    let _ = output.flush();
}

pub(crate) fn report_shutdown() {
    send(json!({"type":"cef-shutdown"}));
}

fn close() {
    let browsers = STATE.with_borrow_mut(|state| {
        if state.closing {
            return None;
        }
        state.closing = true;
        Some(
            state
                .tabs
                .values()
                .map(|tab| tab.browser.clone())
                .collect::<Vec<_>>(),
        )
    });
    let Some(browsers) = browsers else {
        return;
    };
    download::shutdown();
    navigation::stop_resource_dispatch();
    file_picker::shutdown();
    fail_requests(None, "CEF browser is closing", false);
    devtools::close_all();
    if browsers.is_empty() {
        if profile_data::active() { profile_data::shutdown(); } else { finish_close(); }
        return;
    }
    profile_data::shutdown();
    for browser in browsers {
        dialog::reset(browser.identifier());
        if let Some(host) = browser.host() {
            host.close_browser(1);
        }
    }
}

fn fail_requests(tab_id: Option<i32>, reason: &str, renderer_survives: bool) {
    raw_cdp::release(tab_id);
    STATE.with_borrow_mut(|state| {
        state.pointer.clear();
        activity::release(state, tab_id);
    });
    page_agent::cancel(tab_id, reason);
    readiness::cancel_tab(tab_id, reason);
    page_script::cancel(tab_id, reason);
    annotation::cancel(tab_id, None);
    devtools::cancel_handoffs(tab_id, reason);
    document_tools::cancel(tab_id, reason);
    page_controls::cancel(tab_id);
    if let Some(id) = tab_id { file_picker::cancel_tab(id); }
    navigation::cancel_pending(tab_id);
    download::cancel_pending(tab_id);
    media::cancel_tab(tab_id);
    site_permissions::cancel_tab(tab_id);
    wait::cancel(tab_id, reason);
    gesture::cancel(tab_id);
    regex_matcher::cancel(tab_id, reason);
    let tabs = STATE.with_borrow(|state| state.tabs.keys().copied().filter(|id| tab_id.is_none_or(|tab| tab == *id)).collect::<Vec<_>>());
    let pending = STATE.with_borrow_mut(|state| {
        let owns = |id| tab_id.is_none_or(|target| target == id);
        let keys: Vec<_> = state
            .pending
            .iter()
            // Keep a pending attach reply so it can detach after control was released.
            .filter(|((id, _), command)| owns(*id) && !(renderer_survives && command.attach))
            .map(|(key, _)| *key)
            .collect();
        let mut pending: Vec<_> = keys
            .into_iter()
            .filter_map(|key| state.pending.remove(&key).map(|command| command.done))
            .collect();
        pending.extend(
            state
                .tabs
                .iter_mut()
                .filter(|(id, _)| owns(**id))
                .filter_map(|(_, tab)| {
                    tab.navigation.take().and_then(|nav| {
                        tab.origin = nav.previous_origin;
                        nav.done
                    })
                }),
        );
        for (_, tab) in state.tabs.iter_mut().filter(|(id, _)| owns(**id)) {
            tab.upload = upload::TabUploads::default();
            tab.ui_baseline = None;
            tab.last_observation = None;
            tab.visual_capture = None;
            tab.diagnostics.reset();
        }
        pending
    });
    for done in pending {
        done(Err(reason.into()));
    }
    for tab in tabs { frame::clear(tab); }
}

fn navigation_result(tab_id: i32, url: &str) -> Json {
    json!({"destination":"hydra","url":url,"tabId":tab_id,"success":true})
}

fn complete_navigation(tab_id: i32, url: &str, result: Result<Json, String>) {
    let Some(url) = http_url(url) else {
        return;
    };
    let navigation = STATE.with_borrow_mut(|state| {
        let tab = state.tabs.get_mut(&tab_id)?;
        let pending = tab
            .navigation
            .as_ref()
            .is_some_and(|nav| navigation::same_network_url(&nav.target_url, url.as_str())
                || (result.is_err() && navigation::same_network_url(&nav.initial_url, url.as_str())))
            .then(|| tab.navigation.take())
            .flatten();
        if let Some(nav) = pending.as_ref() {
            tab.origin = if result.is_err() { nav.previous_origin.clone() } else { Some(url.origin().ascii_serialization()) };
        }
        pending
    });
    if let Some(navigation) = navigation {
        navigation.respond(result);
    }
}

fn reject_navigation(tab_id: i32, reason: &str) {
    let navigation = STATE.with_borrow_mut(|state| {
        let tab = state.tabs.get_mut(&tab_id)?;
        let mut navigation = tab.navigation.take()?;
        tab.origin = navigation.previous_origin.take();
        Some(navigation)
    });
    if let Some(navigation) = navigation { navigation.respond(Err(reason.into())); }
}

fn cancel_navigation(tab_id: i32, retained_origin: &str) {
    let done = STATE.with_borrow_mut(|state| {
        let tab = state.tabs.get_mut(&tab_id)?;
        let navigation = tab.navigation.take();
        tab.origin = navigation
            .as_ref()
            .and_then(|nav| nav.previous_origin.clone())
            .or_else(|| http_url(retained_origin).map(|url| url.origin().ascii_serialization()));
        navigation.and_then(|nav| nav.done)
    });
    if let Some(done) = done {
        done(Ok(
            json!({"success":false,"message":"Page navigation was cancelled."}),
        ));
    }
}

fn history_url(url: &str) -> Option<String> {
    let mut url = http_url(url)?;
    url.set_fragment(None);
    (url.as_str().encode_utf16().count() <= 2_048).then(|| url.into())
}

fn record_visit(id: i32, raw_url: &str, same_document: bool) {
    let Some(url) = history_url(raw_url) else {
        return;
    };
    let entry = STATE.with_borrow_mut(|state| {
        let tab = state.tabs.get_mut(&id)?;
        if (same_document && tab.last_visit.is_none())
            || tab.last_visit.as_deref() == Some(url.as_str())
        {
            return None;
        }
        tab.last_visit = Some(url.clone());
        Some(json!({"tabId":id,"url":url,"title":tab.title}))
    });
    if let Some(value) = entry {
        send(json!({"type":"event","event":"hydra-desktop:cef-history-visit","value":value}));
    }
}

fn tab_argument(args: &Json) -> Option<i32> {
    args["tabId"]
        .as_i64()
        .and_then(|id| i32::try_from(id).ok())
        .filter(|id| *id > 0)
}

fn browser_for(id: i32) -> Option<Browser> {
    STATE.with_borrow(|state| state.tabs.get(&id).map(|tab| tab.browser.clone()))
}

fn document(id: i32) -> Option<u64> {
    STATE.with_borrow(|state| state.tabs.get(&id).map(|tab| tab.document))
}

fn tab_url(tab: &Tab) -> String {
    tab.source.as_ref().map(|source| source.display.clone())
        .or_else(|| tab.browser.main_frame().map(|frame| CefString::from(&frame.url()).to_string()))
        .unwrap_or_default()
}

fn strings_from_cef_list(values: Option<&mut CefStringList>, limit: usize) -> Vec<String> {
    let Some(values) = values else { return Vec::new() };
    let raw: *mut sys::_cef_string_list_t = values.into();
    if raw.is_null() {
        return Vec::new();
    }
    // CEF allocates the result of each list read. Its callback owns the list itself.
    (0..unsafe { sys::cef_string_list_size(raw) }.min(limit))
        .map(|index| {
            let mut value = unsafe { std::mem::zeroed::<sys::_cef_string_utf16_t>() };
            let text = if unsafe { sys::cef_string_list_value(raw, index, &mut value) } != 0 {
                CefString::from(&value as *const _).to_string()
            } else {
                String::new()
            };
            unsafe { sys::cef_string_utf16_clear(&mut value) };
            text
        })
        .collect()
}

fn tab_inventory(include_dialogs: bool) -> Json {
    STATE.with_borrow(|state| {
        let tabs: Vec<_> = state.tabs.iter().filter(|(_, tab)| include_dialogs || tab.source.is_none()).map(|(id, tab)| {
            let url = tab_url(tab);
            let loading = tab.browser.is_loading() == 1;
            let (back, forward) = tab.history_directions();
            let mut info = json!({"id":id,"url":url,"origin":tab.origin,"title":tab.title,"active":state.visible_tab == Some(*id),
                "controlled":state.agent_tab == Some(*id),
                "canGoBack":back,"canGoForward":forward,
                "loading":loading,"status":if loading { "loading" } else { "complete" }});
            if let Some(dialog) = tab.dialog.as_ref().filter(|_| include_dialogs) {
                info["dialog"] = dialog.info(true);
            }
            if include_dialogs {
                if let Some(permission) = site_permissions::user_prompt(*id).or_else(|| media::user_prompt(*id)) {
                    info["sitePermission"] = permission;
                }
                info["zoomPercent"] = json!(page_controls::zoom_percent(&tab.browser));
                if let Some(png) = &tab.favicon.png { info["favicon"] = json!(png); }
                if devtools::shown(*id) { info["devToolsOpen"] = json!(true); }
                if tab.browser.host().is_some_and(|host| host.is_audio_muted() != 0) { info["muted"] = json!(true); }
                if let Some(source) = &tab.source {
                    info["source"] = json!(true);
                    info["sourceReady"] = json!(source.ready);
                }
            }
            info
        }).collect();
        let visible_tab = state.visible_tab.filter(|id| include_dialogs || state.tabs.get(id).is_some_and(|tab| tab.source.is_none()));
        json!({"tabs":tabs,"activeTabId":visible_tab,"agentTabId":state.agent_tab})
    })
}

fn publish_tabs() {
    send(
        json!({"type":"event","event":"hydra-desktop:browser-lab-tabs","value":tab_inventory(true)}),
    );
}

fn tab_surface(parent: HWND) -> Result<HWND, String> {
    let surface = unsafe {
        CreateWindowExW(
            0,
            [83, 116, 97, 116, 105, 99, 0_u16].as_ptr(),
            ptr::null(),
            WS_CHILD | WS_CLIPCHILDREN | WS_CLIPSIBLINGS,
            0,
            0,
            640,
            480,
            parent,
            ptr::null_mut(),
            GetModuleHandleW(ptr::null()),
            ptr::null(),
        )
    };
    (!surface.is_null()).then_some(surface).ok_or_else(|| "Could not create a surface for the Browser tab".into())
}

fn new_tab(select: bool) -> Result<i32, String> {
    let parent = STATE.with_borrow(|state| {
        if state.closing { return Err("CEF Browser is closing"); }
        Ok(state.parent)
    })?;
    let mut context = crate::protected_host::context()?;
    let surface = tab_surface(parent)?;
    let info = WindowInfo {
        runtime_style: RuntimeStyle::ALLOY,
        // CEF suppresses initial widget activation, then restores mouse activation.
        ex_style: WS_EX_NOACTIVATE,
        ..Default::default()
    }
    .set_as_child(
        sys::HWND(surface.cast()),
        &Rect {
            x: 0,
            y: 0,
            width: 640,
            height: 480,
        },
    );
    let Some(browser) = browser_host_create_browser_sync(
        Some(&info),
        Some(&mut WorkerClient::new()),
        Some(&CefString::from("about:blank")),
        Some(&BrowserSettings::default()),
        None,
        context.as_mut(),
    ) else {
        unsafe { DestroyWindow(surface) };
        return Err("CEF could not create the Browser tab".into());
    };
    let observer = browser
        .host()
        .and_then(|host| host.add_dev_tools_message_observer(Some(&mut DevTools::new())));
    let id = browser.identifier();
    STATE.with_borrow_mut(|state| {
        state.tabs.insert(
            id,
            Tab {
                browser,
                surface,
                _observer: observer,
                origin: None,
                document: 1,
                document_instance: 1,
                capture_frame_revision: 0,
                isolated_zoom_document: None,
                last_observation: None,
                last_visit: None,
                viewport_overridden: false,
                renderer_lost: false,
                history_reset: false,
                navigation: None,
                dialog: None,
                upload: upload::TabUploads::default(),
                ui_baseline: None,
                visual_capture: None,
                download_denial: None,
                diagnostics: diagnostics::Diagnostics::default(),
                title: "New Tab".into(),
                favicon: favicon::Favicon::default(),
                source: None,
            },
        );
        if select {
            state.select(Some(id));
        }
    });
    cancel_stale_user_interactions();
    if std::env::var("HYDRA_CEF_LAB_TEST_LOCATION").is_ok_and(|value| value == "1") {
        cdp(id, "Emulation.setGeolocationOverride", json!({"latitude":12.5,"longitude":42.25,"accuracy":10}), Box::new(|_| {}));
    }
    fit(parent);
    publish_tabs();
    Ok(id)
}

fn select_tab(id: Option<i32>) -> Result<Json, String> {
    let parent = STATE.with_borrow_mut(|state| {
        let id = id
            .filter(|id| state.tabs.contains_key(id))
            .ok_or("The Browser tab is unavailable")?;
        state.select(Some(id));
        Ok::<_, &str>(state.parent)
    })?;
    cancel_stale_user_interactions();
    fit(parent);
    publish_tabs();
    Ok(Json::Null)
}

fn close_tab(id: Option<i32>) -> Result<Json, String> {
    let id = id.ok_or("Expected a Browser tab id")?;
    if STATE.with_borrow(|state| state.agent_tab == Some(id)) {
        return Err("Stop the browser task before closing its tab".into());
    }
    let host = browser_for(id)
        .and_then(|browser| browser.host())
        .ok_or("The Browser tab is unavailable")?;
    devtools::close_tab(id);
    host.close_browser(1);
    Ok(Json::Null)
}

fn clear_agent_tab_state(tab_id: i32, cancel_loading: bool) {
    fail_requests(Some(tab_id), "Browser task no longer owns the tab", true);
    if STATE.with_borrow(|state| state.tabs.get(&tab_id).is_some_and(|tab| !tab.renderer_lost)) {
        diagnostics::stop(tab_id);
    }
    if cancel_loading && let Some(browser) = browser_for(tab_id) { browser.stop_load(); }
}

fn release_pinned_tab(tab: i32, cancel_loading: bool, done: Reply) {
    let released = STATE.with_borrow_mut(|state| {
        if !state.agent_pinned || state.agent_tab != Some(tab) { return false; }
        state.agent_tab = None;
        state.agent_pinned = false;
        true
    });
    if !released {
        done(Err("The agent no longer owns the assigned Browser tab".into()));
        return;
    }
    clear_agent_tab_state(tab, cancel_loading);
    publish_tabs();
    restore_viewport(tab, done);
}

fn remove_tab(id: i32) {
    dialog::reset(id);
    fail_requests(Some(id), "The Browser tab closed", false);
    devtools::close_tab(id);
    media::clear(id);
    let (parent, closing, empty, reply) = STATE.with_borrow_mut(|state| {
        state.tabs.remove(&id);
        if state.agent_tab == Some(id) {
            state.agent_tab = None;
            state.agent_pinned = false;
        }
        if state.visible_tab == Some(id) {
            let next = state
                .tabs
                .range(id..)
                .chain(state.tabs.range(..id).rev())
                .map(|(&candidate, _)| candidate)
                .find(|&candidate| state.agent_tab != Some(candidate))
                .or_else(|| state.tabs.keys().next().copied());
            state.select(next);
        }
        (state.parent, state.closing, state.tabs.is_empty(), state.agent_tab_closes.remove(&id))
    });
    if closing && empty && !profile_data::active() {
        finish_close();
    } else if !closing {
        fit(parent);
        publish_tabs();
    }
    if let Some(reply) = reply {
        reply(Ok(json!({"success":true,"message":format!("Closed tab [{id}].")})));
    }
}

fn finish_close() {
    if devtools::active() { return; }
    // Run queued UI work and let the IO thread process its network cancellations before quitting.
    if post_task(ThreadId::UI, Some(&mut DrainCallbacks::new())) != 1 {
        close_window();
    }
}

wrap_task! {
    struct DrainCallbacks;
    impl Task {
        fn execute(&self) {
            if post_task(ThreadId::IO, Some(&mut FinishNetwork::new())) != 1 { close_window(); }
        }
    }
}

wrap_task! {
    struct FinishNetwork;
    impl Task {
        fn execute(&self) { let _ = post_task(ThreadId::UI, Some(&mut FinishClose::new())); }
    }
}

wrap_task! {
    struct FinishClose;
    impl Task {
        fn execute(&self) {
            if let Some(context) = request_context_get_global_context() {
                context.close_all_connections(Some(&mut ConnectionsClosed::new()));
            } else { close_window(); }
        }
    }
}

wrap_completion_callback! {
    struct ConnectionsClosed;
    impl CompletionCallback {
        fn on_complete(&self) { close_window(); }
    }
}

fn close_window() {
    let parent = STATE.with_borrow(|state| state.parent);
    if !parent.is_null() { unsafe { DestroyWindow(parent) }; }
    quit_message_loop();
}

fn handle(frame: &Json) {
    match frame["type"].as_str() {
        Some("present") => {
            let surface = STATE.with_borrow_mut(|state| {
                let visible = frame["value"]["visible"] == true;
                let window = frame["value"]["windowKey"].as_u64();
                if state.panel_visible != visible || state.panel_window != window {
                    state.pointer.clear();
                    state.panel_visible = visible;
                    state.panel_window = window;
                    state.view_revision += 1;
                    activity::sync(state);
                }
                state.parent
            });
            print_dialog::observe_owner(surface);
            cancel_stale_user_interactions();
            return;
        }
        Some("theme") => return,
        Some("regex-result") => {
            regex_matcher::finish(frame);
            return;
        }
        Some("cancel") => {
            page_agent::cancel(None, "Browser control was released");
            page_script::configure(false);
            devtools::cancel_handoffs(None, "Browser task no longer owns the tab");
            let released = STATE.with_borrow_mut(|state| {
                state.agent_pinned = false;
                state.agent_tab.take()
            });
            if let Some(tab_id) = released {
                clear_agent_tab_state(tab_id, true);
                publish_tabs();
                let id = frame["id"].clone();
                restore_viewport(tab_id, Box::new(move |result| {
                    send(json!({"type":"reply","id":id,"value":null,"error":result.err()}));
                }));
                return;
            }
        }
        Some("command") | Some("agent") => {
            let id = frame["id"].clone();
            let agent = frame["type"] == "agent";
            let request = if agent { &frame["message"] } else { frame };
            let request_id = request["id"].clone();
            let method = request["method"].as_str().unwrap_or_default();
            let script = if agent && page_script::handles(method) {
                match page_script::arm(&request["args"], &request_id) {
                    Ok(script) => Some(script),
                    Err(error) => {
                        send(json!({"type":"reply","id":id,"value":{"id":request_id,"ok":false,"error":error},"error":null}));
                        return;
                    }
                }
            } else { None };
            let observation = agent && method == "get_browser_state" && request["args"]["waitForReady"] == true;
            let raw_cdp_call = agent && method == "cdp_command";
            let owned_args;
            let args = if agent && (page_script::handles(method) || observation || raw_cdp_call) {
                let mut args = request["args"].as_object().cloned().unwrap_or_default();
                if observation { args.insert("readinessCallId".into(), request_id.clone()); }
                else if raw_cdp_call { args.insert("cdpCallId".into(), request_id.clone()); }
                else { args.insert("scriptId".into(), json!(script)); }
                owned_args = Json::Object(args);
                &owned_args
            } else {
                &request["args"]
            };
            command(
                method,
                args,
                agent,
                Box::new(move |result| {
                    if let Some(script) = script { page_script::disarm(script); }
                    let (value, error) = match result {
                        Ok(value) => (value, Json::Null),
                        Err(error) => (Json::Null, json!(error)),
                    };
                    let value = if agent && error.is_null() {
                        json!({"id":request_id,"ok":true,"result":value})
                    } else if agent {
                        json!({"id":request_id,"ok":false,"error":error})
                    } else {
                        value
                    };
                    let error = if agent { Json::Null } else { error };
                    send(json!({"type":"reply","id":id,"value":value,"error":error}));
                }),
            );
            return;
        }
        _ => return,
    }
    send(json!({"type":"reply","id":frame["id"],"value":null}));
}

fn cancel_stale_user_interactions() {
    annotation::cancel_if_stale();
    page_controls::cancel_if_stale();
    site_permissions::cancel_stale_user();
    media::cancel_stale_user();
}

fn command(method: &str, args: &Json, agent: bool, done: Reply) {
    match method {
        "lab_smoke_site_permission_diagnostics" if !agent
            && std::env::var("HYDRA_CEF_LAB_TEST_PERMISSION_DIAGNOSTICS").as_deref() == Ok("1") => {
            done(site_permissions::smoke_diagnostics(args));
            return;
        }
        #[cfg(debug_assertions)]
        "lab_smoke_context_menu" if !agent => {
            user_fixture::open_context_menu(args, done);
            return;
        }
        #[cfg(debug_assertions)]
        "lab_smoke_file_picker" if !agent => {
            user_fixture::open_file_picker(args, done);
            return;
        }
        "lab_site_info" if !agent => {
            done(site_info::read(args));
            return;
        }
        "lab_print_page" | "lab_save_pdf" | "lab_view_source" | "lab_devtools" if !agent => {
            let window = args["windowKey"].as_u64();
            let page = tab_argument(args).and_then(user_page::UserPage::for_tab)
                .filter(|page| window.is_some() && page.window == window && args["url"].as_str() == Some(page.url.as_str()));
            let Some(page) = page else { done(Err("The selected page is unavailable for this command".into())); return; };
            match method {
                "lab_print_page" => done(document_tools::print(&page).map(|()| Json::Null)),
                "lab_save_pdf" => document_tools::save_pdf(page, done),
                "lab_view_source" => document_tools::open_source(page, done),
                _ => done(devtools::toggle(page).map(|()| Json::Null)),
            }
            return;
        }
        "lab_bookmark_page" if !agent => {
            let window = args["windowKey"].as_u64();
            let page = tab_argument(args).and_then(user_page::UserPage::for_tab)
                .filter(|page| window.is_some() && page.window == window && args["url"].as_str() == Some(page.url.as_str()));
            let Some(page) = page else { done(Err("The page changed before it could be bookmarked".into())); return; };
            let bookmark = STATE.with_borrow(|state| state.tabs.get(&page.tab).map(|tab|
                json!({"url":page.url,"title":tab.title,"favicon":tab.favicon.png})));
            done(bookmark.ok_or_else(|| "The Browser tab is unavailable".into()));
            return;
        }
        "lab_page_find" | "lab_page_zoom" if !agent => {
            let tab = tab_argument(args);
            let window = args["windowKey"].as_u64();
            if method == "lab_page_find" && args["action"] == "clear" {
                page_controls::clear(tab, window);
                done(Ok(Json::Null));
                return;
            }
            let page = if method == "lab_page_find" { tab.and_then(user_page::UserPage::find_tab) }
                else { tab.and_then(user_page::UserPage::for_tab) };
            let Some(page) = page.filter(|page| window.is_some() && page.window == window) else {
                done(Err("This command requires the visible page under your control".into()));
                return;
            };
            if method == "lab_page_find" {
                page_controls::find(page, args, done);
            } else {
                page_controls::zoom(page, args["action"].as_str().unwrap_or_default(), done);
            }
            return;
        }
        "lab_annotation_start" if !agent => {
            let Some(page) = tab_argument(args).and_then(user_page::UserPage::for_tab) else {
                done(Err("Annotations require the visible page under your control".into()));
                return;
            };
            annotation::start(page, None);
            done(Ok(Json::Null));
            return;
        }
        "lab_annotation_finish" if !agent => {
            annotation::finish(args, done);
            return;
        }
        "lab_annotation_cancel" if !agent => {
            if let Some(ticket) = args["ticket"].as_u64() {
                annotation::cancel(None, Some(ticket));
            }
            done(Ok(Json::Null));
            return;
        }
        "lab_autofill_catalog" if !agent => {
            done(autofill::configure(args).map(|()| Json::Null));
            return;
        }
        "lab_autofill_fill" if !agent => {
            autofill::fill(args, done);
            return;
        }
        "clear_browser_data" if !agent => {
            profile_data::start(args["scope"].as_str().unwrap_or_default(), done);
            return;
        }
        "configure_browser" => {
            let from_host = agent || args["cefAgentSettings"] == true;
            if !agent && from_host {
                page_script::configure(args["experimentalScriptExecution"] == true);
                readiness::configure(args["readinessTimeoutMs"].as_u64());
            }
            done(download::configure(args, from_host).and_then(|()| navigation::configure(args, from_host))
                .map(|()| json!({"fullCdpAccessAllowed":raw_cdp::configure(args, from_host),"extendedSitePermissions":true,"scriptTargetPinning":true})));
            return;
        }
        "cancel_browser_call" if agent => {
            if let Some(id) = args["id"].as_u64() {
                page_script::cancel_call(id);
                readiness::cancel_call(id);
                raw_cdp::cancel_call(id);
            }
            done(Ok(Json::Null));
            return;
        }
        "page_agent_run" if agent => {
            raw_cdp::release(None);
            page_agent::start(args, done);
            return;
        }
        "page_agent_status" if agent => {
            done(page_agent::status(args));
            return;
        }
        "page_agent_stop" if agent => {
            page_agent::stop(args, done);
            return;
        }
        "page_agent_llm_response" if agent => {
            page_agent::model_result(args);
            done(Ok(Json::Null));
            return;
        }
        _ if page_script::handles(method) && (!agent || !page_script::enabled()) => {
            done(Err("Experimental browser JavaScript is disabled by the host".into()));
            return;
        }
        "get_cdp_target" | "cdp_command" | "cdp_read_events" if agent && !raw_cdp::enabled() => {
            done(Err("Full CDP access is disabled by settings or organization policy".into()));
            return;
        }
        "open_new_tab" | "switch_to_tab" | "close_tab" if agent => {
            agent_tabs::run(method, args, done);
            return;
        }
        "lab_configure_sites" if !agent => {
            match navigation::configure_sites(&args["access"]).and_then(|()| site_permissions::configure(args)) {
                Ok(()) => {
                    raw_cdp::revoke_blocked();
                    media::configure_sites(&args["media"], done);
                }
                Err(error) => done(Err(error)),
            }
            return;
        }
        "lab_media_committed" if !agent => {
            media::committed(args);
            done(Ok(Json::Null));
            return;
        }
        "lab_site_permission_committed" if !agent => {
            site_permissions::committed(args);
            done(Ok(Json::Null));
            return;
        }
        "browser_permission_response" if agent => {
            download::permission(args);
            navigation::permission(args);
            media::permission(args);
            site_permissions::permission(args);
            done(Ok(Json::Null));
            return;
        }
        "lab_tabs" if !agent => {
            done(Ok(tab_inventory(true)));
            return;
        }
        "get_browser_state" if args["inventoryOnly"] == true => {
            let mut inventory = tab_inventory(false);
            let target = tab_argument(args)
                .map(i64::from)
                .or_else(|| inventory["agentTabId"].as_i64())
                .or_else(|| inventory["activeTabId"].as_i64());
            let tab = inventory["tabs"]
                .as_array()
                .and_then(|tabs| tabs.iter().find(|tab| tab["id"].as_i64() == target));
            let url = json!(tab.and_then(|tab| tab["url"].as_str()).unwrap_or_default());
            let title = json!(
                tab.and_then(|tab| tab["title"].as_str())
                    .unwrap_or_default()
            );
            inventory["url"] = url;
            inventory["title"] = title;
            inventory["tabId"] = json!(target.unwrap_or_default());
            inventory["header"] = json!("");
            inventory["content"] = json!("");
            inventory["footer"] = json!("");
            inventory["settled"] = json!(false);
            done(Ok(inventory));
            return;
        }
        "lab_new_tab" if !agent => {
            done(new_tab(true).map(|id| json!({"tabId":id})));
            return;
        }
        "lab_select_tab" if !agent => {
            done(select_tab(tab_argument(args)));
            return;
        }
        "lab_close_tab" if !agent => {
            done(close_tab(tab_argument(args)));
            return;
        }
        "lab_tab_action" if !agent => {
            tab_controls::run(args, done);
            return;
        }
        "lab_dialog_reply" if !agent => {
            if args.get("permissionDecision").is_some() {
                done(if args["permissionKind"] == "media" {
                    media::respond_user(args)
                } else {
                    site_permissions::respond_user(args)
                });
                return;
            }
            let target = tab_argument(args);
            done(dialog::respond(target, args, true));
            return;
        }
        "lab_navigation" if !agent => {
            let Some(tab_id) = tab_argument(args) else {
                done(Err("Expected a Browser tab id".into()));
                return;
            };
            if document_tools::is_source(tab_id) {
                done(Err("Open a website in a new tab to navigate from a source view".into()));
                return;
            }
            tab_navigation(
                tab_id,
                args["action"].as_str().unwrap_or_default(),
                true,
                done,
            );
            return;
        }
        _ => {}
    }
    if matches!(method, "route_user_url" | "lab_bookmark_open") && !agent {
        if method == "lab_bookmark_open" {
            let window = args["windowKey"].as_u64();
            let tab = tab_argument(args);
            if !STATE.with_borrow(|state| state.panel_visible && window.is_some() && state.panel_window == window
                && tab.is_some() && state.visible_tab == tab && !state.closing) {
                done(Err("The selected Browser tab changed before opening the bookmark".into()));
                return;
            }
        }
        let target = STATE.with_borrow(|state| state.visible_tab.filter(|id| Some(*id) != state.agent_tab
            && state.tabs.get(id).is_some_and(|tab| tab.source.is_none())));
        let id = match target.map_or_else(|| new_tab(true), Ok) {
            Ok(id) => id,
            Err(error) => {
                done(Err(error));
                return;
            }
        };
        if let Some(browser) = browser_for(id) {
            let url = args["url"].as_str();
            if method == "lab_bookmark_open"
                && let Some(page) = user_page::UserPage::for_tab(id).filter(|page| Some(page.url.as_str()) == url)
            {
                done(Ok(navigation_result(id, &page.url)));
            } else {
                navigate(&browser, url, navigation::Actor::User, done);
            }
        } else {
            done(Err("CEF tab is unavailable".into()));
        }
        return;
    }
    if agent && page_agent::active() {
        done(Err("PageAgent owns the Browser tab. Read its status or stop it before acting.".into()));
        return;
    }
    let browser = STATE.with_borrow(|state| {
        if state.closing {
            None
        } else {
            let requested = if args["tabId"].is_null() {
                state.visible_tab
            } else {
                tab_argument(args)
            };
            let target = if agent {
                match state.agent_tab {
                    Some(tab) if args["tabId"].is_null() || requested == Some(tab) => Some(tab),
                    Some(_) => None,
                    None => requested,
                }
            } else {
                requested
            };
            target.and_then(|id| state.tabs.get(&id).map(|tab| tab.browser.clone()))
        }
    });
    let Some(browser) = browser else {
        done(Err("CEF tab is unavailable".into()));
        return;
    };
    let tab_id = browser.identifier();
    if agent && document_tools::is_source(tab_id) {
        done(Err("The page source tab is available to the user only".into()));
        return;
    }
    if agent && file_picker::is_open(tab_id) {
        done(Err("Close the file picker before assigning this Browser tab to an agent".into()));
        return;
    }
    let renderer_lost = STATE.with_borrow(|state| state.tabs.get(&tab_id).is_some_and(|tab| tab.renderer_lost));
    if agent && renderer_lost && method != "navigate" {
        done(Err("The Browser renderer exited. Navigate this tab to recover.".into()));
        return;
    }
    let claim_only = method == "lab_claim_tab" && agent;
    if claim_only
        && browser
            .main_frame()
            .and_then(|frame| http_url(&CefString::from(&frame.url()).to_string()))
            .is_none()
    {
        done(Err("Open the requested HTTP(S) page in the Browser panel.".into()));
        return;
    }
    if agent && devtools::tracked(tab_id) {
        let method = method.to_owned();
        let mut args = args.as_object().cloned().unwrap_or_default();
        args.insert("tabId".into(), json!(tab_id));
        devtools::close_for_agent(tab_id, Box::new(move |result| match result {
            Ok(()) => command(&method, &Json::Object(args), true, done),
            Err(error) => done(Err(error)),
        }));
        return;
    }
    let claimed = agent
        && STATE.with_borrow_mut(|state| {
            if claim_only {
                state.agent_pinned = true;
                if let Some(tab) = state.tabs.get_mut(&tab_id) { tab.ui_baseline = None; }
            }
            if state.agent_tab.is_some() {
                return false;
            }
            state.pointer.clear();
            state.agent_tab = Some(tab_id);
            if state.visible_tab == Some(tab_id) { state.view_revision += 1; }
            true
        });
    if claimed {
        cancel_stale_user_interactions();
        publish_tabs();
        // A navigation must create the replacement renderer before its DevTools domains can reply.
        if renderer_lost {
            run_tab_command(browser, method, args, agent, done);
            return;
        }
        let method = method.to_owned();
        let args = args.clone();
        diagnostics::start(tab_id, Box::new(move |result| {
            match result {
                Ok(_) => run_tab_command(browser, &method, &args, agent, done),
                Err(error) => done(Err(error)),
            }
        }));
    } else {
        run_tab_command(browser, method, args, agent, done);
    }
}

fn run_tab_command(browser: Browser, method: &str, args: &Json, agent: bool, done: Reply) {
    let tab_id = browser.identifier();
    if method == "lab_claim_tab" && agent {
        done(Ok(json!(tab_id)));
        return;
    }
    let done = if agent && args["metadataOnly"] != true {
        activity::track(tab_id, done)
    } else {
        done
    };
    if agent && matches!(method, "console_messages" | "network_requests" | "network_request") {
        diagnostics::read(tab_id, method, args, done);
        return;
    }
    if agent && matches!(method, "get_cdp_target" | "cdp_command" | "cdp_read_events") {
        raw_cdp::run(tab_id, method, args, done);
        return;
    }
    if dialog::is_open(tab_id)
        && !matches!(
            method,
            "get_browser_state" | "lab_observe" | "lab_find" | "lab_wait_for" | "handle_dialog"
        )
    {
        done(Err(
            "Respond to the open Browser dialog before acting on this tab".into(),
        ));
        return;
    }
    match method {
        "lab_page_metrics" if agent => diagnostics::read_page_metrics(tab_id, done),
        _ if page_script::handles(method) && agent => page_script::run(tab_id, method, args, done),
        "navigate" => navigate(&browser, args["url"].as_str(), navigation::Actor::Agent(args["navigationApproved"] == true), done),
        "back" | "forward" | "reload" | "stop" => tab_navigation(tab_id, method, false, done),
        "lab_observe" if agent && !args["frame"].is_null() => match args["frame"].as_u64() {
            Some(id) => frame::observe(tab_id, id, done),
            None => done(Err("Expected an observed iframe ID".into())),
        },
        "get_browser_state" if agent && args["metadataOnly"] != true && args["waitForReady"] == true => {
            readiness::start(tab_id, args["readinessCallId"].as_u64(), args.get("snapshot").filter(|value| !value.is_null()).cloned(), done);
        }
        "get_browser_state" if agent && args["metadataOnly"] != true && !args["snapshot"].is_null() => {
            let options = args["snapshot"].clone();
            observe(browser, false, true, Box::new(move |result| match result {
                Ok(metadata) if metadata["settled"] == true => frame::snapshot(tab_id, &options, metadata, done),
                result => done(result),
            }));
        }
        "get_browser_state" | "lab_observe" => observe(browser, method == "lab_observe", args["metadataOnly"] == true, done),
        "lab_find" if agent => match search::Search::parse(args["text"].as_str(), args["regex"].as_str()) {
            Ok(query) if args["frame"].is_null() => observe_page(browser, true, false, Some(query), done),
            Ok(query) => match args["frame"].as_u64() {
                Some(id) => frame::observe_search(tab_id, id, query, done),
                None => done(Err("Expected an observed iframe ID".into())),
            },
            Err(error) => done(Err(error)),
        },
        "find_element" if agent => frame::find(tab_id, args, done),
        "lab_open_frame" if agent => {
            if document(tab_id).is_none() || args["document"].as_u64() != document(tab_id) || tab_argument(args) != Some(tab_id) {
                done(Err("Browser reference expired; observe the tab again".into()));
            } else {
                frame::open_view(tab_id, args, done);
            }
        }
        "get_upload_target" if agent && !args["document"].is_null() => upload::prepare_scoped(tab_id, args, done),
        "get_upload_target" if agent => done(upload::prepare(tab_id, args)),
        "upload_file" if agent => upload::select(tab_id, args, done),
        "drop" if agent => gesture::drop_payload(tab_id, args, false, done),
        "drag_element" if agent => gesture::drag_element(tab_id, args, false, done),
        "input_text" | "select_option" | "fill_fields" if agent => form::run(tab_id, method, args, done),
        "handle_dialog" if agent => done(dialog::respond(Some(tab_id), args, false)),
        "browser_screenshot" if agent => screenshot::capture_agent(tab_id, args, done),
        "lab_screenshot" if agent => screenshot::capture_assigned(tab_id, args, done),
        "lab_visual_click" if agent => screenshot::click_assigned(tab_id, args, done),
        "lab_visual_select" if agent => screenshot::select_assigned(tab_id, args, done),
        "lab_fixture_evaluate" if !agent => evaluate_fixture(&browser, args, done),
        #[cfg(debug_assertions)]
        "lab_fixture_copy_selection" if !agent => done(user_fixture::copy_selection(&browser, args)),
        "lab_fixture_viewport" if !agent => resize_fixture(&browser, args, done),
        "resize" if agent => resize_viewport(tab_id, args, done),
        "click_element" | "hover_element" if agent => frame::pointer(tab_id, args, method == "hover_element", done),
        "click_at" if agent => frame::click_at(tab_id, args, done),
        "select_text" if agent => frame::select_text(tab_id, args, done),
        "scroll" | "scroll_horizontally" if agent => frame::scroll(tab_id, args, method == "scroll_horizontally", done),
        "wait" | "wait_for" if agent => wait::start(tab_id, method == "wait_for", args, done),
        "lab_wait_for" if agent => wait::scoped(tab_id, args, done),
        "press" if agent => press(tab_id, args["key"].as_str(), action_result("Pressed the Browser key.", done)),
        "lab_act" => {
            let current_document = document(tab_id);
            if current_document.is_none()
                || args["document"].as_u64() != current_document
                || tab_argument(args) != Some(tab_id)
            {
                done(Err(
                    "Browser reference expired; observe the tab again".into()
                ));
                return;
            }
            let action = args["action"].as_str().unwrap_or_default();
            let done = match (agent, action) {
                (true, "click") => action_result("Clicked browser control.", done),
                (true, "hover") => action_result("Hovered browser control.", done),
                (true, "type") => action_result("Typed into the Browser control.", done),
                (true, "press") => action_result("Pressed the Browser key.", done),
                _ => done,
            };
            if !args["frame"].is_null() && !matches!(action, "fill" | "drag" | "drop" | "scroll" | "select_text") {
                if agent {
                    frame::act(tab_id, args, done);
                } else {
                    done(Err("Only an assigned browser task can act in an observed iframe".into()));
                }
                return;
            }
            match action {
                "scroll" if agent => frame::scoped_scroll(tab_id, args, done),
                "select_text" if agent => frame::select_scoped(tab_id, args, done),
                "press" if agent && !args["node"].is_null() => frame::press_main(tab_id, args, done),
                "press" => press(tab_id, args["value"].as_str(), done),
                "fill" if agent => form::scoped(tab_id, args, done),
                "drag" if agent => gesture::drag_element(tab_id, args, true, done),
                "drop" if agent => gesture::drop_payload(tab_id, args, true, done),
                "back" | "forward" | "reload" | "stop" => {
                    tab_navigation(tab_id, action, false, done)
                }
                "click" | "hover" if agent => {
                    if let Some(node) = args["node"].as_i64().filter(|node| *node > 0) {
                        frame::scoped_pointer(tab_id, node, action == "hover", args, done);
                    } else {
                        done(Err("Observe a valid reference before acting".into()));
                    }
                }
                "click" | "hover" | "type" => {
                    if let Some(node) = args["node"].as_i64().filter(|node| *node > 0) {
                        interact(tab_id, node, action, args["value"].clone(), done);
                    } else {
                        done(Err("Observe a valid reference before acting".into()));
                    }
                }
                _ => done(Err("Unsupported browser action".into())),
            }
        }
        _ => done(Err("This operation is unavailable in the CEF lab".into())),
    }
}

fn action_result(message: &'static str, done: Reply) -> Reply {
    Box::new(move |result| {
        done(result.map(|reply| {
            if reply["dialogOpen"] == true {
                reply
            } else {
                json!({"success":true,"message":message})
            }
        }))
    })
}

fn tab_navigation(tab_id: i32, action: &str, from_user: bool, done: Reply) {
    if dialog::is_open(tab_id) {
        done(Err(
            "Respond to the open Browser dialog before navigating this tab".into(),
        ));
        return;
    }
    let Some(browser) = browser_for(tab_id) else {
        done(Err("The Browser tab is unavailable".into()));
        return;
    };
    if from_user && STATE.with_borrow(|state| state.agent_tab == Some(tab_id)) {
        done(Err("Stop the browser task before navigating its tab".into()));
        return;
    }
    let direction = match action {
        "reload" | "reload-ignore-cache" => {
            STATE.with_borrow_mut(|state| {
                if let Some(tab) = state.tabs.get_mut(&tab_id) {
                    tab.document += 1;
                }
            });
            if action == "reload-ignore-cache" {
                browser.reload_ignore_cache();
            } else {
                browser.reload();
            }
            done(Ok(
                json!({"success":true,"message":"Reloading the Browser tab."}),
            ));
            return;
        }
        "stop" => {
            navigation::cancel_pending(Some(tab_id));
            browser.stop_load();
            done(Ok(
                json!({"success":true,"message":"Stopped loading the Browser tab."}),
            ));
            return;
        }
        "back" => -1,
        "forward" => 1,
        _ => {
            done(Err("Unsupported Browser navigation".into()));
            return;
        }
    };
    let observed_document = document(tab_id);
    cdp(
        tab_id,
        "Page.getNavigationHistory",
        json!({}),
        Box::new(move |result| {
            let entry = result.and_then(|history| {
                let index = history["currentIndex"]
                    .as_i64()
                    .ok_or("CEF returned incomplete navigation history")?;
                let entries = history["entries"]
                    .as_array()
                    .ok_or("CEF returned incomplete navigation history")?;
                let index = index
                    .checked_add(direction)
                    .and_then(|index| usize::try_from(index).ok());
                index
                    .and_then(|index| entries.get(index).cloned())
                    .ok_or_else(|| "There is no page in that history direction".into())
            });
            let entry = match entry {
                Ok(entry) => entry,
                Err(error) => {
                    done(Err(error));
                    return;
                }
            };
            let Some(id) = entry["id"].as_i64() else {
                done(Err("CEF returned an invalid history entry".into()));
                return;
            };
            let url = entry["url"].as_str().unwrap_or_default();
            let target = http_url(url);
            let origin = target.as_ref().map(|url| url.origin().ascii_serialization());
            let cross_origin = origin.as_ref().is_some_and(|target| {
                STATE.with_borrow(|state| state.tabs.get(&tab_id).and_then(|tab| tab.origin.as_ref()) != Some(target))
            });
            if let Some(target) = target.filter(|_| cross_origin && !from_user) {
                navigate_agent_history(tab_id, id, &target, observed_document, done);
                return;
            }
            let prepared = STATE.with_borrow_mut(|state| {
                let tab = state
                    .tabs
                    .get_mut(&tab_id)
                    .ok_or("The Browser tab closed")?;
                if Some(tab.document) != observed_document
                    || (from_user && state.agent_tab == Some(tab_id))
                {
                    return Err("The Browser tab changed before it could navigate");
                }
                let previous_origin = tab.origin.clone();
                if from_user && (url == "about:blank" || origin.is_some()) {
                    tab.origin = origin.clone();
                } else if origin.is_none() || origin != tab.origin {
                    return Err("The history entry is outside the tab's allowed origin");
                }
                tab.document += 1;
                Ok((tab.document, previous_origin, origin))
            });
            let (revision, previous_origin, origin) = match prepared {
                Ok(prepared) => prepared,
                Err(error) => {
                    done(Err(error.into()));
                    return;
                }
            };
            if from_user {
                if let Some(url) = http_url(url) {
                    navigation::user_transition(tab_id, revision, url.to_string());
                }
            }
            cdp(
                tab_id,
                "Page.navigateToHistoryEntry",
                json!({"entryId":id}),
                Box::new(move |result| {
                    if from_user && result.is_err() {
                        STATE.with_borrow_mut(|state| {
                            if let Some(tab) = state
                                .tabs
                                .get_mut(&tab_id)
                                .filter(|tab| tab.document == revision && tab.origin == origin)
                            {
                                tab.origin = previous_origin;
                            }
                        });
                    }
                    done(result.map(|reply| {
                        if reply["dialogOpen"] == true {
                            reply
                        } else {
                            json!({"success":true,"message":"Opened the requested history entry."})
                        }
                    }));
                }),
            );
        }),
    );
}

fn navigate_agent_history(tab_id: i32, entry: i64, url: &Url, observed_document: Option<u64>, done: Reply) {
    let destination = url.to_string();
    navigation::authorize_browse(tab_id, url, Box::new(move |allowed| {
        if !allowed {
            done(Err("History navigation was blocked by Browser permissions".into()));
            return;
        }
        let mut done = Some(done);
        let revision = STATE.with_borrow_mut(|state| {
            if state.agent_tab != Some(tab_id) { return None; }
            let tab = state.tabs.get_mut(&tab_id)?;
            if Some(tab.document) != observed_document || tab.navigation.is_some() || tab.dialog.is_some() {
                return None;
            }
            tab.document += 1;
            tab.navigation = Some(Navigation {
                initial_url: destination.clone(), target_url: destination,
                accepted_origin: None, actor: navigation::Actor::Agent(true), complete_on_address_change: true,
                previous_origin: tab.origin.clone(), click_request: None, done: done.take(),
            });
            Some(tab.document)
        });
        let Some(revision) = revision else {
            if let Some(done) = done { done(Err("The Browser tab changed before it could navigate".into())); }
            return;
        };
        cdp(tab_id, "Page.navigateToHistoryEntry", json!({"entryId":entry}), Box::new(move |result| {
            if let Err(error) = result {
                if document(tab_id) == Some(revision) { reject_navigation(tab_id, &error); }
            }
        }));
    }));
}

fn http_url(url: &str) -> Option<Url> {
    let url = Url::parse(url).ok()?;
    (matches!(url.scheme(), "http" | "https")
        && url.host().is_some()
        && url.username().is_empty()
        && url.password().is_none())
    .then_some(url)
}

fn navigate(browser: &Browser, url: Option<&str>, actor: navigation::Actor, done: Reply) {
    let tab_id = browser.identifier();
    if dialog::is_open(tab_id) {
        done(Err(
            "Respond to the open Browser dialog before navigating this tab".into(),
        ));
        return;
    }
    let Some(url) = url.and_then(http_url) else {
        done(Err("Expected an HTTP(S) page".into()));
        return;
    };
    if matches!(actor, navigation::Actor::Agent(_) | navigation::Actor::PageAgent(_)) && navigation::browse_blocked(&url.origin().ascii_serialization()) {
        done(Err("Navigation was blocked by Browser permissions".into()));
        return;
    }
    let Some(frame) = browser.main_frame() else {
        done(Err("CEF frame is unavailable".into()));
        return;
    };
    let current_url = CefString::from(&frame.url()).to_string();
    let fragment_navigation = !matches!(actor, navigation::Actor::Popup(_))
        && current_url != url.as_str() && navigation::same_network_url(&current_url, url.as_str());
    let prepared = STATE.with_borrow_mut(|state| {
        let Some(tab) = state.tabs.get_mut(&tab_id) else {
            return Err("CEF tab is unavailable");
        };
        if tab.navigation.is_some() {
            return Err("CEF tab already has a pending navigation");
        }
        let previous_origin = tab.origin.clone();
        tab.document += 1;
        Ok(previous_origin)
    });
    let previous_origin = match prepared {
        Ok(origin) => origin,
        Err(error) => {
            done(Err(error.into()));
            return;
        }
    };
    if matches!(actor, navigation::Actor::User) {
        send(json!({"type":"event","event":"hydra-desktop:panel-shortcut","value":"browser"}));
    }
    STATE.with_borrow_mut(|state| {
        if let Some(tab) = state.tabs.get_mut(&tab_id) {
            tab.navigation = Some(Navigation {
                initial_url: url.to_string(),
                target_url: url.to_string(),
                accepted_origin: None,
                actor,
                complete_on_address_change: fragment_navigation,
                previous_origin,
                click_request: None,
                done: Some(done),
            });
        }
    });
    publish_tabs();
    frame.load_url(Some(&CefString::from(url.as_str())));
}

fn cdp(tab_id: i32, method: &str, args: Json, done: Reply) {
    cdp_session(tab_id, None, method, args, done);
}

fn cdp_session(tab_id: i32, session: Option<&str>, method: &str, args: Json, done: Reply) {
    let host = browser_for(tab_id).and_then(|browser| browser.host());
    let Some(host) = host else {
        done(Err("CEF tab is unavailable".into()));
        return;
    };
    let done: Reply = if method == "Input.dispatchMouseEvent" && session.is_none() {
        if let Some(ticket) = pointer::prepare(tab_id, &args) {
            Box::new(move |result| {
                if result.is_ok() { pointer::accepted(ticket); }
                done(result);
            })
        } else { done }
    } else { done };
    let reports_dialog = matches!(
        method,
        "Input.dispatchMouseEvent"
            | "Input.dispatchDragEvent"
            | "Input.dispatchKeyEvent"
            | "Input.insertText"
            | "DOM.focus"
            | "Runtime.callFunctionOn"
            | "Page.navigateToHistoryEntry"
            | "Accessibility.getFullAXTree"
    );
    let id = STATE.with_borrow_mut(|state| {
        state.next_message += 1;
        state.pending.insert(
            (tab_id, state.next_message),
            PendingCommand {
                done,
                reports_dialog,
                session: session.map(str::to_owned),
                attach: method == "Target.attachToTarget",
            },
        );
        state.next_message
    });
    let dispatched = if let Some(session) = session {
        let request = json!({"id": id, "sessionId": session, "method": method, "params": args});
        host.send_dev_tools_message(Some(request.to_string().as_bytes())) != 0
    } else {
        let value = parse_json(Some(&CefString::from(args.to_string().as_str())), JsonParserOptions::RFC);
        let mut dict = value.and_then(|value| value.dictionary());
        host.execute_dev_tools_method(id, Some(&CefString::from(method)), dict.as_mut()) != 0
    };
    if !dispatched {
        if let Some(command) = STATE.with_borrow_mut(|state| state.pending.remove(&(tab_id, id))) {
            (command.done)(Err("CEF dispatcher rejected the browser command".into()));
        }
    }
}

fn get_tree(tab_id: i32, done: Reply) {
    cdp(tab_id, "Accessibility.getFullAXTree", json!({}), done);
}

fn evaluate_fixture(browser: &Browser, args: &Json, done: Reply) {
    let source = args["source"]
        .as_str()
        .filter(|source| source.len() <= 16_384);
    if !owns_fixture(browser, args) || source.is_none() {
        done(Err(
            "The BrowserGym evaluator requires its current owned fixture".into(),
        ));
        return;
    }
    cdp(
        browser.identifier(),
        "Runtime.evaluate",
        json!({"expression":source,"returnByValue":true,"awaitPromise":true}),
        Box::new(move |value| {
            done(value.and_then(|value| {
                if value.get("exceptionDetails").is_some() {
                    Err("BrowserGym fixture expression failed".into())
                } else {
                    Ok(value["result"]["value"].clone())
                }
            }));
        }),
    );
}

fn owns_fixture(browser: &Browser, args: &Json) -> bool {
    let selected = browser
        .main_frame()
        .map(|frame| CefString::from(&frame.url()).to_string());
    let url = args["url"].as_str().and_then(http_url);
    let allowed = std::env::var("HYDRA_CEF_LAB_FIXTURE_ORIGIN").ok();
    url.as_ref().is_some_and(|url| {
        url.host_str() == Some("127.0.0.1")
            && selected.as_deref() == Some(url.as_str())
            && allowed.as_ref() == Some(&url.origin().ascii_serialization())
    })
}

fn resize_fixture(browser: &Browser, args: &Json, done: Reply) {
    let dimension = |name: &str| {
        args[name]
            .as_i64()
            .filter(|size| (100..=8192).contains(size))
            .map(|size| size as i32)
    };
    let viewport = dimension("width").zip(dimension("height"));
    if !owns_fixture(browser, args) || viewport.is_none() {
        done(Err(
            "The BrowserGym viewport requires its current owned fixture and valid dimensions"
                .into(),
        ));
        return;
    }
    let hwnd = STATE.with_borrow_mut(|state| {
        state.fixture_viewport = viewport;
        state.parent
    });
    fit(hwnd);
    done(Ok(Json::Null));
}

fn resize_viewport(tab_id: i32, args: &Json, done: Reply) {
    let dimension = |name: &str| args[name].as_i64().filter(|size| (1..=8192).contains(size));
    let Some((width, height)) = dimension("width").zip(dimension("height")) else {
        done(Err("Viewport dimensions must be integers from 1 to 8192".into()));
        return;
    };
    let started = STATE.with_borrow_mut(|state| {
        if state.closing || state.agent_tab != Some(tab_id) { return false; }
        state.pointer.clear();
        let Some(tab) = state.tabs.get_mut(&tab_id) else { return false; };
        tab.viewport_overridden = true;
        tab.document += 1;
        true
    });
    if !started { done(Err("The Browser task no longer owns the tab".into())); return; }
    cdp(tab_id, "Emulation.setDeviceMetricsOverride", json!({"width":width,"height":height,"deviceScaleFactor":1,"mobile":false}),
        Box::new(move |result| done(result.map(|_| json!({"success":true,"message":format!("Resized viewport to {width} × {height}.")})))));
}

fn restore_viewport(tab_id: i32, done: Reply) {
    let revision = STATE.with_borrow_mut(|state| {
        state.pointer.clear();
        let tab = state.tabs.get_mut(&tab_id)?;
        if tab.renderer_lost || !std::mem::take(&mut tab.viewport_overridden) { return None; }
        tab.document += 1;
        Some(tab.document)
    });
    let Some(revision) = revision else { done(Ok(Json::Null)); return; };
    cdp(tab_id, "Emulation.clearDeviceMetricsOverride", json!({}), Box::new(move |result| {
        if result.is_err() {
            STATE.with_borrow_mut(|state| if let Some(tab) = state.tabs.get_mut(&tab_id).filter(|tab| tab.document == revision) {
                tab.viewport_overridden = true;
            });
        }
        done(result);
    }));
}

fn main_frame_has_focus(tab_id: i32) -> bool {
    browser_for(tab_id).and_then(|browser| browser.focused_frame()).is_some_and(|frame| frame.is_main() == 1)
}

fn press(tab_id: i32, key: Option<&str>, done: Reply) {
    if !main_frame_has_focus(tab_id) {
        done(Err("Inspect the focused iframe before sending keys".into()));
        return;
    }
    let [down, up] = match keyboard::events(key) {
        Ok(events) => events,
        Err(error) => {
            done(Err(error));
            return;
        }
    };
    let revision = document(tab_id);
    cdp(
        tab_id,
        "Input.dispatchKeyEvent",
        down,
        Box::new(move |press| {
            match press {
                Ok(reply) if reply["dialogOpen"] != true => {}
                result => {
                    done(result);
                    return;
                }
            }
            if document(tab_id) == revision && main_frame_has_focus(tab_id) {
                cdp(tab_id, "Input.dispatchKeyEvent", up, done);
            } else {
                done(Ok(json!({"success":true})));
            }
        }),
    );
}

fn observe(browser: Browser, raw: bool, metadata_only: bool, done: Reply) {
    observe_page(browser, raw, metadata_only, None, done);
}

fn observed_metadata(tab: i32, revision: u64, url: &str, nodes: &[Json]) -> Json {
    let title = nodes.iter().find(|node| node["role"]["value"] == "RootWebArea")
        .and_then(|node| node["name"]["value"].as_str()).unwrap_or_default();
    let mut output = tab_inventory(false);
    output["tabId"] = json!(tab);
    output["document"] = json!(revision);
    output["url"] = json!(url);
    output["title"] = json!(title);
    output["settled"] = json!(true);
    output["truncated"] = json!(nodes.len() > MAX_AX_NODES);
    output
}

fn complete_compact_observation(tab: i32, mut output: Json, nodes: Vec<Json>, read: Option<u64>, done: Reply) {
    let (content, controls, truncated) = gesture::snapshot(&nodes);
    output["truncated"] = json!(truncated || output["truncated"] == true);
    output["content"] = json!(content);
    output["header"] = json!("");
    output["footer"] = json!(download::denial(tab).unwrap_or_default());
    upload::add_observed_inputs(tab, output, read, Box::new(move |result| {
        if read.is_some_and(|id| !readiness::active(id)) { return; }
        done(result.and_then(|mut output| {
            if read.is_some_and(|id| !readiness::current(id, &output)) {
                return Err("The document changed during observation".into());
            }
            upload::remember_controls(tab, &output, controls);
            if let Some(changes) = ui_changes::record(tab, &output, &nodes) {
                output["uiChanges"] = changes;
            }
            if let Some(revision) = output["document"].as_u64() {
                wait::record_observation(tab, revision);
            }
            Ok(output)
        }));
    }));
}

fn observe_page(browser: Browser, raw: bool, metadata_only: bool, query: Option<search::Search>, done: Reply) {
    let Some(frame) = browser.main_frame() else {
        done(Err("CEF frame is unavailable".into()));
        return;
    };
    let tab_id = browser.identifier();
    let observed_document = document(tab_id);
    let url = CefString::from(&frame.url()).to_string();
    if let Some(observation) = dialog::observation(tab_id, &url, raw) {
        done(Ok(observation));
        return;
    }
    let loading = browser.is_loading() == 1;
    if loading || (metadata_only && !raw) {
        done(Ok(observation_metadata(tab_id, observed_document, &url, raw, !loading)));
        return;
    }
    if raw {
        let observed_url = url.clone();
        readiness::inspect_busy(tab_id, move || assigned_document(tab_id, observed_document, &observed_url), Box::new(move |result| {
            if let Some(dialog) = dialog::observation(tab_id, &url, true) { return done(Ok(dialog)); }
            match result {
                Ok(busy) if metadata_only || busy || browser.is_loading() != 0 => {
                    done(Ok(observation_metadata(tab_id, observed_document, &url, true, !busy && browser.is_loading() == 0)));
                }
                Ok(_) => observe_tree(browser, tab_id, observed_document, url, true, query, done),
                Err(error) => done(Err(error)),
            }
        }));
        return;
    }
    observe_tree(browser, tab_id, observed_document, url, false, query, done);
}

fn assigned_document(tab: i32, revision: Option<u64>, url: &str) -> bool {
    STATE.with_borrow(|state| !state.closing && state.agent_tab == Some(tab))
        && revision.is_some() && document(tab) == revision
        && http_url(url).is_some_and(|url| !navigation::browse_blocked(&url.origin().ascii_serialization()))
        && browser_for(tab).and_then(|browser| browser.main_frame())
            .is_some_and(|frame| CefString::from(&frame.url()).to_string() == url)
}

fn observation_metadata(tab: i32, revision: Option<u64>, url: &str, raw: bool, settled: bool) -> Json {
    let title = STATE.with_borrow(|state| state.tabs.get(&tab).map(|tab| tab.title.clone())).unwrap_or_default();
    let mut output = tab_inventory(false);
    output["tabId"] = json!(tab);
    output["document"] = json!(revision);
    output["url"] = json!(url);
    output["title"] = json!(title);
    output["settled"] = json!(settled);
    output["truncated"] = json!(false);
    if raw {
        output["nodes"] = json!([]);
    } else {
        output["header"] = json!(if settled { "" } else { "The Browser page is loading." });
        output["content"] = json!("");
        output["footer"] = json!(download::denial(tab).unwrap_or_default());
    }
    output
}

fn observe_tree(browser: Browser, tab_id: i32, observed_document: Option<u64>, url: String, raw: bool, query: Option<search::Search>, done: Reply) {
    get_tree(
        tab_id,
        Box::new(move |result| {
            if let Some(observation) = dialog::observation(tab_id, &url, raw) {
                done(Ok(observation));
                return;
            }
            if raw && !assigned_document(tab_id, observed_document, &url) {
                done(Err("The assigned Browser document changed during observation".into()));
                return;
            }
            if !raw {
                let sample = result.and_then(|mut result| {
                    let revision = observed_document.filter(|revision| document(tab_id) == Some(*revision))
                        .ok_or("The document changed during observation")?;
                    let Json::Array(nodes) = result["nodes"].take() else { return Err("CEF returned no accessibility tree".into()); };
                    Ok((observed_metadata(tab_id, revision, &url, &nodes), nodes))
                });
                match sample {
                    Ok((output, nodes)) => complete_compact_observation(tab_id, output, nodes, None, done),
                    Err(error) => done(Err(error)),
                }
                return;
            }
            let observation = result.and_then(|mut value| {
                let revision = observed_document.filter(|revision| document(tab_id) == Some(*revision))
                    .ok_or("The document changed during observation")?;
                let Json::Array(mut nodes) = value["nodes"].take() else { return Err("CEF returned no accessibility tree".into()); };
                let mut output = observed_metadata(tab_id, revision, &url, &nodes);
                if browser.is_loading() != 0 || !readiness::has_accessible_content(&nodes) {
                    return Ok((observation_metadata(tab_id, Some(revision), &url, true, false), None));
                }
                if let Some(denial) = download::denial(tab_id) {
                    output["blocker"] = json!(denial);
                }
                if query.is_some() {
                    return Ok((output, Some(nodes)));
                }
                nodes.truncate(MAX_AX_NODES);
                output["nodes"] = Json::Array(nodes);
                Ok((output, None))
            });
            match (query, observation) {
                (Some(query), Ok((output, Some(nodes)))) => search::project(tab_id, query, nodes, output, Box::new(move |result| {
                    if let Some(observation) = dialog::observation(tab_id, &url, true) {
                        done(Ok(observation));
                        return;
                    }
                    if !assigned_document(tab_id, observed_document, &url) || browser.is_loading() == 1 {
                        done(Err("The assigned Browser document changed during search".into()));
                    } else {
                        done(result);
                    }
                })),
                (_, result) => done(result.map(|(output, _)| output)),
            }
        }),
    );
}

fn named_control(tree: &Json, name: &str) -> Result<Option<i64>, String> {
    let nodes = tree["nodes"]
        .as_array()
        .ok_or("CEF returned no accessibility tree")?;
    let mut matches = nodes
        .iter()
        .filter(|node| {
            node["name"]["value"] == name
                && matches!(node["role"]["value"].as_str(), Some("button" | "link"))
        })
        .filter_map(|node| node["backendDOMNodeId"].as_i64());
    let first = matches.next();
    if matches.any(|id| Some(id) != first) {
        Err("Browser control name was ambiguous".into())
    } else {
        Ok(first)
    }
}

fn interact(tab_id: i32, node: i64, action: &str, value: Json, done: Reply) {
    let spec = match action {
        "click" => {
            "function () { const r=this.getBoundingClientRect();const x=r.x+r.width/2,y=r.y+r.height/2;const top=document.elementFromPoint(x,y);return this.isConnected && r.width>0 && r.height>0 && !this.closest(':disabled,[aria-disabled=true],[inert]') && top && this.contains(top) ? {x,y} : null; }"
        }
        "hover" => {
            "function () { const r=this.getBoundingClientRect();const x=r.x+r.width/2,y=r.y+r.height/2;const top=document.elementFromPoint(x,y);return this.isConnected && r.width>0 && r.height>0 && !this.closest('[inert]') && top && this.contains(top) ? {x,y} : null; }"
        }
        "type" => {
            "function () { const r=this.getBoundingClientRect();const x=r.x+r.width/2,y=r.y+r.height/2;const top=document.elementFromPoint(x,y);return this.isConnected && r.width>0 && r.height>0 && this.matches('textarea,input:not([type=password]):not([type=file]),[contenteditable=true]') && !this.matches(':disabled,[readonly]') && top && this.contains(top) ? {x,y} : null; }"
        }
        _ => {
            done(Err("Unsupported browser action".into()));
            return;
        }
    };
    let text = (action == "type")
        .then(|| {
            value
                .as_str()
                .filter(|text| text.len() <= 8_192)
                .map(str::to_owned)
        })
        .flatten();
    if action == "type" && text.is_none() {
        done(Err("Expected bounded input text".into()));
        return;
    }
    let hover = action == "hover";
    let observed_document = document(tab_id);
    cdp(
        tab_id,
        "DOM.resolveNode",
        json!({"backendNodeId":node,"objectGroup":"hydra-act"}),
        Box::new(move |result| {
            let Some(object_id) = result
                .ok()
                .and_then(|value| value["object"]["objectId"].as_str().map(str::to_owned))
            else {
                done(Err(
                    "Browser reference expired; observe the tab again".into()
                ));
                return;
            };
            cdp(
                tab_id,
                "Runtime.callFunctionOn",
                json!({"objectId":object_id,"functionDeclaration":spec,"returnByValue":true}),
                Box::new(move |position| {
                    cdp(
                        tab_id,
                        "Runtime.releaseObject",
                        json!({"objectId":object_id}),
                        Box::new(|_| {}),
                    );
                    let Some(point) = position
                        .ok()
                        .map(|value| value["result"]["value"].clone())
                        .filter(|value| value["x"].is_number() && value["y"].is_number())
                    else {
                        done(Err(
                            "Browser control is stale, disabled, outside the viewport, or covered"
                                .into(),
                        ));
                        return;
                    };
                    if observed_document.is_none() || document(tab_id) != observed_document {
                        done(Err("The document changed before the action".into()));
                        return;
                    }
                    if let Some(text) = text {
                        cdp(
                            tab_id,
                            "DOM.focus",
                            json!({"backendNodeId":node}),
                            Box::new(move |focus| {
                                match focus {
                                    Ok(reply) if reply["dialogOpen"] != true => {}
                                    result => {
                                        done(result);
                                        return;
                                    }
                                }
                                if document(tab_id) != observed_document || !main_frame_has_focus(tab_id) {
                                    done(Err("The main document or its focus changed before typing".into()));
                                    return;
                                }
                                cdp(
                                    tab_id,
                                    "Input.insertText",
                                    json!({"text":text}),
                                    Box::new(move |result| {
                                        done(result.map(|reply| if reply["dialogOpen"] == true { reply }
                                            else { json!({"success":true}) }))
                                    }),
                                );
                            }),
                        );
                        return;
                    }
                    let (x, y) = (point["x"].clone(), point["y"].clone());
                    if hover {
                        cdp(tab_id, "Input.dispatchMouseEvent", json!({"type":"mouseMoved","x":x,"y":y}), done);
                        return;
                    }
                    cdp(
                        tab_id,
                        "Input.dispatchMouseEvent",
                        json!({"type":"mousePressed","button":"left","buttons":1,"clickCount":1,"x":x,"y":y}),
                        Box::new(move |pressed| {
                            match pressed {
                                Ok(reply) if reply["dialogOpen"] != true => {}
                                result => {
                                    done(result);
                                    return;
                                }
                            }
                            cdp(
                                tab_id,
                                "Input.dispatchMouseEvent",
                                json!({"type":"mouseReleased","button":"left","clickCount":1,"x":x,"y":y}),
                                Box::new(move |released| {
                                    done(released.map(|_| json!({"success":true,"message":"Clicked the observed control."})));
                                }),
                            );
                        }),
                    );
                }),
            );
        }),
    );
}

fn create_window() -> HWND {
    const CLASS: &[u16] = &[72, 121, 100, 114, 97, 67, 101, 102, 76, 97, 98, 0];
    unsafe {
        let instance = GetModuleHandleW(ptr::null());
        let class = WNDCLASSW {
            lpfnWndProc: Some(window_proc),
            hInstance: instance,
            lpszClassName: CLASS.as_ptr(),
            ..Default::default()
        };
        if RegisterClassW(&class) == 0 {
            return ptr::null_mut();
        }
        CreateWindowExW(
            0,
            CLASS.as_ptr(),
            CLASS.as_ptr(),
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN | WS_CLIPSIBLINGS,
            0,
            0,
            640,
            480,
            ptr::null_mut(),
            ptr::null_mut(),
            instance,
            ptr::null(),
        )
    }
}

fn fit(hwnd: HWND) {
    STATE.with_borrow_mut(|state| state.pointer.clear());
    let (tabs, viewport) = STATE.with_borrow(|state| {
        let tabs: Vec<_> = state
            .tabs
            .iter()
            .map(|(id, tab)| {
                (
                    tab.surface,
                    tab.browser.host().map(|host| host.window_handle().0),
                    Some(*id) == state.visible_tab,
                )
            })
            .collect();
        (tabs, state.fixture_viewport)
    });
    let mut rect = RECT::default();
    if unsafe { GetClientRect(hwnd, &mut rect) } == 0 {
        return;
    }
    let (width, height) = viewport.unwrap_or((rect.right, rect.bottom));
    let (width, height) = (width.min(rect.right), height.min(rect.bottom));
    for (surface, child, visible) in tabs {
        unsafe {
            MoveWindow(surface, 0, 0, width, height, 1);
            if let Some(child) = child.filter(|child| !child.is_null()) {
                MoveWindow(child.cast(), 0, 0, width, height, 1);
                ShowWindow(child.cast(), SW_SHOWNA);
            }
            ShowWindow(
                surface,
                if visible && width > 0 && height > 0 {
                    SW_SHOWNA
                } else {
                    SW_HIDE
                },
            );
        }
    }
    STATE.with_borrow_mut(activity::sync);
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
        windows_sys::Win32::UI::WindowsAndMessaging::WM_DPICHANGED => {
            STATE.with_borrow_mut(|state| state.pointer.clear());
            let result = unsafe { DefWindowProcW(hwnd, message, wparam, lparam) };
            STATE.with_borrow_mut(activity::sync);
            result
        }
        WM_SIZE => {
            fit(hwnd);
            0
        }
        WM_CLOSE => {
            close();
            0
        }
        _ => unsafe { DefWindowProcW(hwnd, message, wparam, lparam) },
    }
}

//! Associates each detached developer window with its user-controlled Browser tab.

use super::{STATE, browser_for, finish_close, profile_data, publish_tabs, user_page::UserPage};
use cef::*;
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    ptr,
};
use windows_sys::Win32::{
    Foundation::HWND,
    System::LibraryLoader::GetModuleHandleW,
    UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, GA_ROOT, GetAncestor, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
        WS_POPUP,
    },
};

pub(super) const INSPECT: i32 = 27_304;
type Handoff = Box<dyn FnOnce(Result<(), String>)>;
const ZOOM_PAGE: &str = "chrome-extension://jmmiifbbegbchccifeaplfkemfphbhhe/devtools.html";
const ZOOM_RESULT: &str = "chrome-extension://jmmiifbbegbchccifeaplfkemfphbhhe/clear.html?zoom=";
const FRONTEND: &str = "devtools://devtools/bundled/";
const INSPECTION_READY: &str = "Hydra DevTools inspection ready ";

struct FrameInspection {
    page: UserPage,
    revision: u64,
    frame_id: String,
    url: String,
    point: super::frame::Point,
    ticket: u64,
    sent: bool,
}

impl FrameInspection {
    fn current(&self) -> bool {
        self.page.current()
            && super::annotation::frame_revision(self.page.tab) == Some(self.revision)
            && browser_for(self.page.tab)
                .and_then(|browser| {
                    browser.frame_by_identifier(Some(&CefString::from(self.frame_id.as_str())))
                })
                .is_some_and(|child| {
                    child.is_valid() != 0 && CefString::from(&child.url()).to_string() == self.url
                })
    }
}

struct Zoom {
    ticket: u64,
    page: UserPage,
    sent: bool,
    result: Option<Result<(), String>>,
    done: Handoff,
}

struct Window {
    token: u64,
    popup: Option<Browser>,
    closing: bool,
    handoff: Option<Handoff>,
    private_surface: Option<HWND>,
    zoom_frame: Option<Frame>,
    zoom: Option<Zoom>,
    frontend: Option<Frame>,
    inspection: Option<FrameInspection>,
}

thread_local! {
    static WINDOWS: RefCell<BTreeMap<i32, Window>> = const { RefCell::new(BTreeMap::new()) };
    static NEXT: Cell<u64> = const { Cell::new(0) };
}

pub(super) fn active() -> bool {
    WINDOWS.with_borrow(|windows| !windows.is_empty())
}

pub(super) fn tracked(tab: i32) -> bool {
    WINDOWS.with_borrow(|windows| windows.contains_key(&tab))
}

pub(super) fn shown(tab: i32) -> bool {
    WINDOWS.with_borrow(|windows| {
        windows.get(&tab).is_some_and(|window| {
            window.popup.is_some() && !window.closing && window.private_surface.is_none()
        })
    })
}

pub(super) fn toggle(page: UserPage) -> Result<(), String> {
    if !page.current() {
        return Err("The page changed before opening Developer Tools".into());
    }
    if tracked(page.tab) {
        if WINDOWS.with_borrow(|windows| windows[&page.tab].private_surface.is_some()) {
            return Err("Developer Tools are changing windows".into());
        }
        close_tab(page.tab);
        Ok(())
    } else {
        show(page, None)
    }
}

pub(super) fn inspect(page: UserPage, point: Point) -> Result<(), String> {
    show(page, Some(point))
}

fn show(page: UserPage, point: Option<Point>) -> Result<(), String> {
    if !page.current() {
        return Err("The page changed before opening Developer Tools".into());
    }
    let tab = page.tab;
    let host = browser_for(tab)
        .and_then(|browser| browser.host())
        .ok_or("The Browser tab is unavailable")?;
    if tracked(tab) {
        if !shown(tab) {
            return Err("Developer Tools are changing windows".into());
        }
        host.show_dev_tools(
            None,
            None,
            Some(&BrowserSettings::default()),
            point.as_ref(),
        );
        return Ok(());
    }
    open_window(tab, &host, point, None)
}

fn next_ticket() -> u64 {
    let ticket = NEXT.get() + 1;
    NEXT.set(ticket);
    ticket
}

fn open_window(
    tab: i32,
    host: &BrowserHost,
    point: Option<Point>,
    private_surface: Option<HWND>,
) -> Result<(), String> {
    let token = next_ticket();
    WINDOWS.with_borrow_mut(|windows| {
        windows.insert(
            tab,
            Window {
                token,
                popup: None,
                closing: false,
                handoff: None,
                private_surface,
                zoom_frame: None,
                zoom: None,
                frontend: None,
                inspection: None,
            },
        );
    });
    let info = if let Some(surface) = private_surface {
        WindowInfo {
            runtime_style: RuntimeStyle::CHROME,
            ex_style: WS_EX_NOACTIVATE,
            ..Default::default()
        }
        .set_as_child(
            sys::HWND(surface.cast()),
            &Rect {
                x: 0,
                y: 0,
                width: 1,
                height: 1,
            },
        )
    } else {
        WindowInfo::default().set_as_popup(sys::HWND(ptr::null_mut()), "Developer Tools")
    };
    host.show_dev_tools(
        Some(&info),
        Some(&mut ToolsClient::new(tab, token, private_surface.is_some())),
        Some(&BrowserSettings::default()),
        point.as_ref(),
    );
    if host.has_dev_tools() == 0
        && !WINDOWS.with_borrow(|windows| {
            windows
                .get(&tab)
                .is_some_and(|window| window.popup.is_some())
        })
    {
        WINDOWS.with_borrow_mut(|windows| windows.remove(&tab));
        if let Some(surface) = private_surface {
            unsafe { DestroyWindow(surface) };
        }
        return Err("CEF could not open Developer Tools".into());
    }
    Ok(())
}

fn private_zoom_surface() -> Result<HWND, String> {
    // Chrome-style DevTools closes its root HWND when its last tab closes.
    let panel = STATE.with_borrow(|state| state.parent);
    let surface = unsafe {
        CreateWindowExW(
            WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
            [83, 116, 97, 116, 105, 99, 0_u16].as_ptr(),
            ptr::null(),
            WS_POPUP,
            0,
            0,
            1,
            1,
            GetAncestor(panel, GA_ROOT),
            ptr::null_mut(),
            GetModuleHandleW(ptr::null()),
            ptr::null(),
        )
    };
    (!surface.is_null())
        .then_some(surface)
        .ok_or_else(|| "Could not create the CEF tab zoom surface".into())
}

pub(super) fn isolate_zoom(page: UserPage, done: Handoff) {
    let tab = page.tab;
    let prepare = || -> Result<(), String> {
        if !page.current() {
            return Err("The visible page changed before zoom could be applied".into());
        }
        if !profile_data::extension_directory().is_some_and(|path| {
            path.join("devtools.html").is_file() && path.join("devtools.js").is_file()
        }) {
            return Err("The CEF tab zoom component is missing".into());
        }
        if tracked(tab) {
            if !shown(tab) || WINDOWS.with_borrow(|windows| windows[&tab].zoom.is_some()) {
                return Err("Browser tab zoom is still changing".into());
            }
        } else {
            let host = browser_for(tab)
                .and_then(|browser| browser.host())
                .ok_or("The Browser tab is unavailable")?;
            let surface = private_zoom_surface()?;
            open_window(tab, &host, None, Some(surface))?;
        }
        Ok(())
    };
    if let Err(error) = prepare() {
        done(Err(error));
        return;
    }
    let ticket = next_ticket();
    let unavailable = WINDOWS.with_borrow_mut(|windows| {
        let Some(window) = windows.get_mut(&tab).filter(|window| !window.closing) else {
            return Some(done);
        };
        window.zoom = Some(Zoom {
            ticket,
            page,
            sent: false,
            result: None,
            done,
        });
        None
    });
    if let Some(done) = unavailable {
        done(Err(
            "Developer Tools closed before zoom could be applied".into()
        ));
        return;
    }
    if post_delayed_task(
        ThreadId::UI,
        Some(&mut ZoomTimeout::new(tab, ticket)),
        5_000,
    ) == 0
    {
        settle_zoom(tab, ticket, Err("CEF could not schedule tab zoom".into()));
        return;
    }
    request_zoom_mode(tab);
}

fn request_zoom_mode(tab: i32) {
    let request = WINDOWS.with_borrow_mut(|windows| {
        let window = windows.get_mut(&tab).filter(|window| !window.closing)?;
        let zoom = window
            .zoom
            .as_mut()
            .filter(|zoom| !zoom.sent && zoom.result.is_none())?;
        let frame = window
            .zoom_frame
            .clone()
            .filter(|frame| frame.is_valid() != 0)?;
        zoom.sent = true;
        Some((frame, zoom.page.clone(), zoom.ticket))
    });
    let Some((frame, page, ticket)) = request else {
        return;
    };
    if !page.current() || CefString::from(&frame.url()).to_string() != ZOOM_PAGE {
        settle_zoom(
            tab,
            ticket,
            Err("The visible page changed before zoom could be applied".into()),
        );
        return;
    }
    let script = format!(
        "if (location.href === {ZOOM_PAGE:?}) void globalThis.hydraIsolateZoom(\"{ticket}\");"
    );
    frame.execute_java_script(Some(&CefString::from(script.as_str())), None, 1);
}

fn settle_zoom(tab: i32, ticket: u64, result: Result<(), String>) {
    let settled = WINDOWS.with_borrow_mut(|windows| {
        let window = windows.get_mut(&tab)?;
        let zoom = window
            .zoom
            .as_mut()
            .filter(|zoom| zoom.ticket == ticket && zoom.result.is_none())?;
        if window.private_surface.is_some() {
            zoom.result = Some(result);
            Some(None)
        } else {
            window.zoom.take().map(|zoom| Some((zoom.done, result)))
        }
    });
    match settled {
        Some(Some((done, result))) => done(result),
        Some(None) => close_tab(tab),
        None => (),
    }
}

pub(super) fn menu_command(page: UserPage, point: Option<Point>) {
    let tab = page.tab;
    let window = page.window;
    let result = if let Some(point) = point {
        inspect(page, point)
    } else {
        toggle(page)
    };
    if let Err(message) = result {
        menu_error(tab, window, message);
    }
}

fn menu_error(tab: i32, window: Option<u64>, message: String) {
    super::send(
        super::json!({"type":"event","event":"hydra-desktop:cef-page-error","value":{"windowKey":window,"tabId":tab,"message":message}}),
    );
}

pub(super) fn inspect_frame(
    page: UserPage,
    revision: u64,
    frame_id: String,
    url: String,
    point: super::frame::Point,
) {
    let tab = page.tab;
    if let Err(message) = show(page.clone(), None) {
        menu_error(tab, page.window, message);
        return;
    }
    WINDOWS.with_borrow_mut(|windows| {
        if let Some(window) = windows.get_mut(&tab) {
            window.inspection = Some(FrameInspection {
                page,
                revision,
                frame_id,
                url,
                point,
                ticket: next_ticket(),
                sent: false,
            });
        }
    });
    request_frame_inspection(tab);
}

fn request_frame_inspection(tab: i32) {
    let pending = WINDOWS.with_borrow_mut(|windows| {
        let window = windows.get_mut(&tab).filter(|window| !window.closing)?;
        let frontend = window.frontend.clone()?;
        let request = window
            .inspection
            .as_mut()
            .filter(|request| !request.sent && request.current())?;
        request.sent = true;
        let args = super::json!([
            request.ticket.to_string(),
            request.page.url,
            request.url,
            request.point.x,
            request.point.y
        ]);
        Some((frontend, args))
    });
    let Some((frame, args)) = pending else {
        return;
    };
    let script = format!("({})(...{args})", include_str!("devtools_inspect.js"));
    run_in_frontend(&frame, &script);
}

fn run_in_frontend(frame: &Frame, script: &str) {
    let url = CefString::from(&frame.url()).to_string();
    if frame.is_valid() != 0 && frame.is_main() != 0 && url.starts_with(FRONTEND) {
        frame.execute_java_script(
            Some(&CefString::from(script)),
            Some(&CefString::from(url.as_str())),
            0,
        );
    }
}

pub(super) fn close_tab(tab: i32) {
    let popup = WINDOWS.with_borrow_mut(|windows| {
        let window = windows.get_mut(&tab)?;
        if window.closing {
            return None;
        }
        window.closing = true;
        Some(window.popup.clone())
    });
    match popup {
        Some(Some(popup)) => {
            if let Some(host) = popup.host() {
                host.close_browser(1);
            }
        }
        Some(None) => {
            if let Some(host) = browser_for(tab).and_then(|browser| browser.host()) {
                host.close_dev_tools();
            }
        }
        None => return,
    }
    publish_tabs();
}

pub(super) fn close_all() {
    let tabs = WINDOWS.with_borrow(|windows| windows.keys().copied().collect::<Vec<_>>());
    for tab in tabs {
        close_tab(tab);
    }
}

pub(super) fn close_for_agent(tab: i32, handoff: Handoff) {
    let mut handoff = Some(handoff);
    let token = WINDOWS.with_borrow_mut(|windows| {
        let window = windows.get_mut(&tab)?;
        if window.handoff.is_some() {
            return None;
        }
        window.handoff = handoff.take();
        Some(window.token)
    });
    let Some(token) = token else {
        if let Some(handoff) = handoff {
            handoff(Err("Developer Tools already have a pending handoff".into()));
        }
        return;
    };
    if post_delayed_task(
        ThreadId::UI,
        Some(&mut HandoffTimeout::new(tab, token)),
        5_000,
    ) == 0
    {
        expire(tab, token);
    }
    close_tab(tab);
}

pub(super) fn cancel_handoffs(tab: Option<i32>, reason: &str) {
    let canceled = WINDOWS.with_borrow_mut(|windows| {
        windows
            .iter_mut()
            .filter(|(id, _)| tab.is_none_or(|tab| tab == **id))
            .filter_map(|(_, window)| window.handoff.take())
            .collect::<Vec<_>>()
    });
    for handoff in canceled {
        handoff(Err(reason.into()));
    }
}

fn expire(tab: i32, token: u64) {
    let handoff = WINDOWS.with_borrow_mut(|windows| {
        windows
            .get_mut(&tab)
            .filter(|window| window.token == token)
            .and_then(|window| window.handoff.take())
    });
    if let Some(handoff) = handoff {
        handoff(Err("Developer Tools did not close".into()));
    }
}

fn window_closed(tab: i32, token: u64) {
    let window = WINDOWS.with_borrow_mut(|windows| {
        windows.get(&tab).filter(|window| window.token == token)?;
        windows.remove(&tab)
    });
    let Some(window) = window else {
        return;
    };
    if let Some(surface) = window.private_surface {
        unsafe { DestroyWindow(surface) };
    }
    publish_tabs();
    if let Some(zoom) = window.zoom {
        (zoom.done)(
            zoom.result.unwrap_or_else(|| {
                Err("Developer Tools closed before zoom could be applied".into())
            }),
        );
    }
    if let Some(handoff) = window.handoff {
        handoff(Ok(()));
    }
    if !active()
        && STATE.with_borrow(|state| state.closing && state.tabs.is_empty())
        && !profile_data::active()
    {
        finish_close();
    }
}

wrap_client! {
    struct ToolsClient { tab: i32, token: u64, hidden: bool }
    impl Client {
        fn life_span_handler(&self) -> Option<LifeSpanHandler> { Some(ToolsWindow::new(self.tab, self.token)) }
        fn load_handler(&self) -> Option<LoadHandler> { Some(ToolsLoads::new(self.tab, self.token)) }
        fn display_handler(&self) -> Option<DisplayHandler> { Some(InspectionReady::new(self.tab, self.token)) }
        fn focus_handler(&self) -> Option<FocusHandler> { self.hidden.then(super::focus::Handler::new) }
    }
}

wrap_display_handler! {
    struct InspectionReady { tab: i32, token: u64 }
    impl DisplayHandler {
        fn on_console_message(&self, browser: Option<&mut Browser>, _severity: LogSeverity, message: Option<&CefString>, source: Option<&CefString>, _line: i32) -> i32 {
            let Some((browser, source)) = browser.zip(source) else { return 0; };
            let source = source.to_string();
            if !source.starts_with(FRONTEND) { return 0; }
            let Some(ticket) = message.and_then(|message| message.to_string().strip_prefix(INSPECTION_READY)?.parse::<u64>().ok()) else { return 0; };
            let pending = WINDOWS.with_borrow_mut(|windows| {
                let window = windows.get_mut(&self.tab).filter(|window| !window.closing && window.token == self.token)?;
                if window.popup.as_ref()?.identifier() != browser.identifier() { return None; }
                let frame = window.frontend.clone().filter(|frame| CefString::from(&frame.url()).to_string() == source)?;
                window.inspection.as_ref().filter(|request| request.sent && request.ticket == ticket)?;
                Some((frame, window.inspection.take()?))
            });
            if let Some((frame, request)) = pending.filter(|(_, request)| request.current()) {
                let ticket = request.ticket;
                run_in_frontend(&frame, &format!("globalThis.hydraRevealInspection?.('{ticket}')"));
            }
            1
        }
    }
}

wrap_load_handler! {
    struct ToolsLoads { tab: i32, token: u64 }
    impl LoadHandler {
        fn on_load_start(&self, browser: Option<&mut Browser>, frame: Option<&mut Frame>, _transition: TransitionType) {
            let Some((browser, _)) = browser.zip(frame.filter(|frame| frame.is_main() != 0)) else { return; };
            WINDOWS.with_borrow_mut(|windows| {
                let Some(window) = windows.get_mut(&self.tab).filter(|window| {
                    window.token == self.token && !window.closing
                        && window.popup.as_ref().is_some_and(|popup| popup.identifier() == browser.identifier())
                }) else { return; };
                window.frontend = None;
                if let Some(inspection) = &mut window.inspection { inspection.sent = false; }
            });
        }

        fn on_load_end(&self, browser: Option<&mut Browser>, frame: Option<&mut Frame>, _status: i32) {
            let Some((browser, frame)) = browser.zip(frame) else { return; };
            let url = CefString::from(&frame.url()).to_string();
            let window_matches = |window: &&mut Window| {
                window.token == self.token && !window.closing
                    && window.popup.as_ref().is_some_and(|popup| popup.identifier() == browser.identifier())
            };
            if frame.is_main() != 0 {
                if url.starts_with(FRONTEND) {
                    WINDOWS.with_borrow_mut(|windows| {
                        if let Some(window) = windows.get_mut(&self.tab).filter(window_matches) {
                            window.frontend = Some(frame.clone());
                        }
                    });
                    request_frame_inspection(self.tab);
                }
                return;
            }
            if url == ZOOM_PAGE {
                WINDOWS.with_borrow_mut(|windows| {
                    if let Some(window) = windows.get_mut(&self.tab).filter(window_matches) {
                        window.zoom_frame = Some(frame.clone());
                    }
                });
                request_zoom_mode(self.tab);
                return;
            }
            let Some((ticket, status)) = url.strip_prefix(ZOOM_RESULT).and_then(|query| query.split_once('&')) else { return; };
            let Ok(ticket) = ticket.parse::<u64>() else { return; };
            let trusted_parent = WINDOWS.with_borrow_mut(|windows| {
                windows.get_mut(&self.tab).filter(window_matches).and_then(|window| window.zoom_frame.clone())
            });
            if !frame.parent().zip(trusted_parent).is_some_and(|(parent, source)| {
                CefString::from(&parent.identifier()).to_string() == CefString::from(&source.identifier()).to_string()
            }) { return; }
            let ok = match status {
                "ok=1" => true,
                "ok=0" => false,
                _ => return,
            };
            let _ = post_task(ThreadId::UI, Some(&mut ZoomReady::new(self.tab, ticket, ok)));
        }
    }
}

wrap_life_span_handler! {
    struct ToolsWindow { tab: i32, token: u64 }
    impl LifeSpanHandler {
        fn on_after_created(&self, browser: Option<&mut Browser>) {
            let Some(browser) = browser else { return; };
            let close = WINDOWS.with_borrow_mut(|windows| {
                let Some(window) = windows.get_mut(&self.tab).filter(|window| window.token == self.token) else { return true; };
                window.popup = Some(browser.clone());
                window.closing
            });
            if close && let Some(host) = browser.host() { host.close_browser(1); }
            publish_tabs();
        }

        fn on_before_close(&self, _browser: Option<&mut Browser>) {
            if post_task(ThreadId::UI, Some(&mut WindowClosed::new(self.tab, self.token))) == 0 {
                expire(self.tab, self.token);
                window_closed(self.tab, self.token);
            }
        }
    }
}

wrap_task! {
    struct WindowClosed { tab: i32, token: u64 }
    impl Task { fn execute(&self) { window_closed(self.tab, self.token); } }
}

wrap_task! {
    struct HandoffTimeout { tab: i32, token: u64 }
    impl Task { fn execute(&self) { expire(self.tab, self.token); } }
}

wrap_task! {
    struct ZoomReady { tab: i32, ticket: u64, ok: bool }
    impl Task {
        fn execute(&self) {
            let result = self.ok.then_some(()).ok_or_else(|| "Chromium could not isolate zoom for this tab".into());
            settle_zoom(self.tab, self.ticket, result);
        }
    }
}

wrap_task! {
    struct ZoomTimeout { tab: i32, ticket: u64 }
    impl Task {
        fn execute(&self) {
            settle_zoom(self.tab, self.ticket, Err("CEF tab zoom did not respond before the deadline".into()));
        }
    }
}

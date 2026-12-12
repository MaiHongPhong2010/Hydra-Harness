//! Runs Chromium's profile-wide browsing data operation outside all user and agent tabs.

use super::{Json, Reply, STATE, browser_for, cdp, finish_close, json, publish_tabs, tab_surface};
use cef::*;
use std::{
    cell::{Cell, RefCell},
    path::PathBuf,
};
use windows_sys::Win32::{
    Foundation::HWND,
    UI::WindowsAndMessaging::{DestroyWindow, PostMessageW, WM_CLOSE, WS_EX_NOACTIVATE},
};

const PAGE: &str = "chrome-extension://jmmiifbbegbchccifeaplfkemfphbhhe/clear.html";
const TIMEOUT_MS: i64 = 45_000;

pub(super) fn extension_directory() -> Option<PathBuf> {
    let path = std::env::current_exe().ok()?.parent()?.join("profile-data");
    (!path.to_string_lossy().contains(',')
        && path.join("manifest.json").is_file()
        && path.join("clear.html").is_file())
    .then_some(path)
}

struct Clear {
    token: u64,
    browser: Browser,
    surface: HWND,
    data: Json,
    observer: Option<Registration>,
    result: Option<Result<Json, String>>,
    done: Reply,
}

thread_local! {
    static TOKEN: Cell<u64> = const { Cell::new(0) };
    static CLEAR: RefCell<Option<Clear>> = const { RefCell::new(None) };
}

pub(super) fn active() -> bool {
    CLEAR.with_borrow(Option::is_some)
}

pub(super) fn start(scope: &str, done: Reply) {
    let mut data = match scope {
        "site-data" | "all" => {
            // Chromium aborts Background Fetch jobs when it deletes their service worker registrations.
            json!({"cookies":true,"localStorage":true,"indexedDB":true,"fileSystems":true,"serviceWorkers":true})
        }
        "cache" => json!({"cache":true,"cacheStorage":true}),
        "history" => json!({"history":true}),
        "downloads" => json!({"downloads":true}),
        _ => {
            done(Err("Expected a Browser data scope".into()));
            return;
        }
    };
    if scope == "all" {
        for key in ["cache", "cacheStorage", "formData", "history", "downloads"] {
            data[key] = json!(true);
        }
    }
    if active() || STATE.with_borrow(|state| state.closing) {
        done(Err("The Browser is already clearing data or closing".into()));
        return;
    }
    if extension_directory().is_none() {
        done(Err(
            "The private CEF profile data component is missing".into()
        ));
        return;
    }
    let parent = STATE.with_borrow(|state| state.parent);
    let surface = match tab_surface(parent) {
        Ok(surface) => surface,
        Err(error) => {
            done(Err(error));
            return;
        }
    };
    let info = WindowInfo {
        runtime_style: RuntimeStyle::ALLOY,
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
    );
    let mut context = match crate::protected_host::context() {
        Ok(context) => context,
        Err(error) => {
            unsafe { DestroyWindow(surface) };
            done(Err(error));
            return;
        }
    };
    let Some(browser) = browser_host_create_browser_sync(
        Some(&info),
        Some(&mut DataClient::new()),
        Some(&CefString::from("about:blank")),
        Some(&BrowserSettings::default()),
        None,
        context.as_mut(),
    ) else {
        unsafe { DestroyWindow(surface) };
        done(Err(
            "CEF could not create its private profile data page".into()
        ));
        return;
    };
    let token = TOKEN.with(|next| {
        let token = next.get() + 1;
        next.set(token);
        token
    });
    let done = if matches!(scope, "all" | "history") {
        Box::new(move |result: Result<Json, String>| match result {
            Ok(_) => reset_history(
                STATE.with_borrow(|state| state.tabs.keys().copied().collect()),
                done,
            ),
            Err(error) => done(Err(error)),
        }) as Reply
    } else {
        done
    };
    CLEAR.with_borrow_mut(|pending| {
        *pending = Some(Clear {
            token,
            browser: browser.clone(),
            surface,
            data,
            observer: None,
            result: None,
            done,
        })
    });
    if post_delayed_task(
        ThreadId::UI,
        Some(&mut ClearTimeout::new(token)),
        TIMEOUT_MS,
    ) != 1
    {
        settle(
            token,
            Err("CEF could not schedule profile data clearing".into()),
        );
    } else if let Some(frame) = browser.main_frame() {
        frame.load_url(Some(&CefString::from(PAGE)));
    } else {
        settle(
            token,
            Err("CEF could not load its private profile data page".into()),
        );
    }
}

fn reset_history(mut tabs: Vec<i32>, done: Reply) {
    while let Some(tab) = tabs.pop() {
        if browser_for(tab).is_none() {
            continue;
        }
        cdp(
            tab,
            "Page.resetNavigationHistory",
            json!({}),
            Box::new(move |result| {
                if result.is_ok() {
                    // CEF's Back and Forward flags keep their cached values until navigation.
                    STATE.with_borrow_mut(|state| {
                        if let Some(tab) = state.tabs.get_mut(&tab) {
                            tab.history_reset = true;
                        }
                    });
                    reset_history(tabs, done);
                } else if browser_for(tab).is_none() {
                    reset_history(tabs, done);
                } else {
                    done(result);
                }
            }),
        );
        return;
    }
    publish_tabs();
    done(Ok(Json::Null));
}

fn settle(token: u64, result: Result<Json, String>) {
    let browser = CLEAR.with_borrow_mut(|pending| {
        let clear = pending
            .as_mut()
            .filter(|clear| clear.token == token && clear.result.is_none())?;
        clear.result = Some(result);
        Some(clear.browser.clone())
    });
    if let Some(host) = browser.and_then(|browser| browser.host()) {
        host.close_browser(1);
    }
}

pub(super) fn shutdown() {
    let token = CLEAR.with_borrow(|pending| pending.as_ref().map(|clear| clear.token));
    if let Some(token) = token {
        settle(
            token,
            Err("The CEF Browser closed while clearing data".into()),
        );
    }
}

wrap_client! {
    struct DataClient;
    impl Client {
        fn load_handler(&self) -> Option<LoadHandler> { Some(DataLoads::new()) }
        fn life_span_handler(&self) -> Option<LifeSpanHandler> { Some(DataLife::new()) }
        fn focus_handler(&self) -> Option<FocusHandler> { Some(super::focus::Handler::new()) }
    }
}

wrap_life_span_handler! {
    struct DataLife;
    impl LifeSpanHandler {
        fn do_close(&self, browser: Option<&mut Browser>) -> i32 {
            let surface = browser.and_then(|browser| CLEAR.with_borrow(|pending| {
                pending.as_ref().filter(|clear| clear.browser.identifier() == browser.identifier()).map(|clear| clear.surface)
            }));
            // The default Windows close notification targets the Desktop's root window.
            if let Some(surface) = surface { unsafe { PostMessageW(surface, WM_CLOSE, 0, 0) }; }
            1
        }

        fn on_before_close(&self, browser: Option<&mut Browser>) {
            let Some(browser) = browser else { return; };
            let token = CLEAR.with_borrow(|pending| {
                pending.as_ref().filter(|clear| clear.browser.identifier() == browser.identifier()).map(|clear| clear.token)
            });
            if let Some(token) = token {
                let _ = post_task(ThreadId::UI, Some(&mut DataClosed::new(token)));
            }
        }
    }
}

wrap_task! {
    struct DataClosed { token: u64 }
    impl Task {
        fn execute(&self) {
            let clear = CLEAR.with_borrow_mut(|pending| {
                pending.as_ref().filter(|clear| clear.token == self.token)?;
                pending.take()
            });
            if let Some(clear) = clear {
                (clear.done)(clear.result.unwrap_or_else(|| Err("The CEF profile data page closed early".into())));
                if STATE.with_borrow(|state| state.closing && state.tabs.is_empty()) { finish_close(); }
            }
        }
    }
}

wrap_load_handler! {
    struct DataLoads;
    impl LoadHandler {
        fn on_load_end(&self, browser: Option<&mut Browser>, frame: Option<&mut Frame>, _status: i32) {
            let Some((browser, frame)) = browser.zip(frame.filter(|frame| frame.is_main() == 1)) else { return; };
            if CefString::from(&frame.url()).to_string() != PAGE { return; }
            let token = CLEAR.with_borrow(|pending| pending.as_ref().filter(|clear| clear.browser.identifier() == browser.identifier()).map(|clear| clear.token));
            if let Some(token) = token {
                let _ = post_task(ThreadId::UI, Some(&mut DataLoaded::new(token)));
            }
        }

        fn on_load_error(&self, browser: Option<&mut Browser>, frame: Option<&mut Frame>, _code: Errorcode, _error: Option<&CefString>, failed_url: Option<&CefString>) {
            let Some(browser) = browser.filter(|_| frame.is_some_and(|frame| frame.is_main() == 1)) else { return; };
            if !failed_url.is_some_and(|url| url.to_string() == PAGE) { return; }
            let token = CLEAR.with_borrow(|pending| pending.as_ref().filter(|clear| clear.browser.identifier() == browser.identifier()).map(|clear| clear.token));
            if let Some(token) = token { settle(token, Err("CEF could not load the private profile data extension".into())); }
        }
    }
}

wrap_task! {
    struct DataLoaded { token: u64 }
    impl Task {
        fn execute(&self) {
            let token = self.token;
            let Some((browser, data)) = CLEAR.with_borrow(|pending| pending.as_ref()
                .filter(|clear| clear.token == token && clear.observer.is_none() && clear.result.is_none())
                .map(|clear| (clear.browser.clone(), clear.data.clone()))) else { return; };
            let observer = browser.host().filter(|_| browser.main_frame().is_some_and(|frame| CefString::from(&frame.url()).to_string() == PAGE)).and_then(|host| {
                host.add_dev_tools_message_observer(Some(&mut DataResult::new(token))).map(|observer| (host, observer))
            });
            let Some((host, observer)) = observer else {
                settle(token, Err("CEF could not open the private profile data extension".into()));
                return;
            };
            CLEAR.with_borrow_mut(|pending| {
                if let Some(clear) = pending.as_mut().filter(|clear| clear.token == token) { clear.observer = Some(observer); }
            });
            let expression = format!("(async () => {{ if (location.href !== {page:?}) return false; await chrome.browsingData.remove({{}}, {data}); return true; }})()", page = PAGE);
            let Some(mut params) = dictionary_value_create() else {
                settle(token, Err("CEF could not prepare the profile data operation".into()));
                return;
            };
            params.set_string(Some(&CefString::from("expression")), Some(&CefString::from(expression.as_str())));
            params.set_bool(Some(&CefString::from("awaitPromise")), 1);
            params.set_bool(Some(&CefString::from("returnByValue")), 1);
            if host.execute_dev_tools_method(1, Some(&CefString::from("Runtime.evaluate")), Some(&mut params)) != 1 {
                settle(token, Err("CEF refused the profile data operation".into()));
            }
        }
    }
}

wrap_dev_tools_message_observer! {
    struct DataResult { token: u64 }
    impl DevToolsMessageObserver {
        fn on_dev_tools_method_result(&self, _browser: Option<&mut Browser>, id: i32, success: i32, result: Option<&[u8]>) {
            if id != 1 { return; }
            let ok = success == 1 && result.and_then(|data| serde_json::from_slice::<Json>(data).ok())
                .is_some_and(|data| data["result"]["value"] == true);
            let _ = post_task(ThreadId::UI, Some(&mut ClearResult::new(self.token, ok)));
        }
    }
}

wrap_task! {
    struct ClearResult { token: u64, ok: bool }
    impl Task {
        fn execute(&self) {
            let result = self.ok.then_some(Json::Null).ok_or_else(|| "Chromium rejected the profile data operation".into());
            settle(self.token, result);
        }
    }
}

wrap_task! {
    struct ClearTimeout { token: u64 }
    impl Task {
        fn execute(&self) { settle(self.token, Err("CEF did not finish clearing browser data before the deadline".into())); }
    }
}

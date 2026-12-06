//! Drives Chromium input on visible user pages in isolated loopback smokes.

use super::{Json, Reply, cdp, http_url, json, owns_fixture, tab_argument, user_page::UserPage};
use cef::rc::Rc;
use cef::{
    Browser, CefString, ContextMenuParams, EventFlags, ImplBrowser, ImplContextMenuParams, ImplFrame,
    ImplMenuModel, ImplRunContextMenuCallback, ImplTask, MenuModel, RunContextMenuCallback, Task,
    ThreadId, WrapTask, post_delayed_task, wrap_task,
};
use std::cell::{Cell, RefCell};

struct Choice {
    id: u64,
    page: UserPage,
    label: String,
    mode: MenuMode,
    done: Reply,
}

enum MenuMode {
    Choose,
    Inspect,
    CopyPayload,
    State,
}

struct CopyRequest {
    id: u64,
    page: UserPage,
    done: Reply,
}

thread_local! {
    static NEXT: Cell<u64> = const { Cell::new(0) };
    static CHOICE: RefCell<Option<Choice>> = const { RefCell::new(None) };
    static COPY: RefCell<Option<CopyRequest>> = const { RefCell::new(None) };
}

fn enabled(name: &str) -> bool {
    std::env::var("HYDRA_CEF_LAB_TEST_USER_INPUT").as_deref() == Ok(name)
}

pub(super) fn copy_selection(browser: &Browser, args: &Json) -> Result<Json, String> {
    use windows_sys::Win32::System::StationsAndDesktops::{
        GetProcessWindowStation, GetUserObjectInformationW, UOI_NAME,
    };

    let selected = args["url"].as_str().and_then(http_url);
    if !owns_fixture(browser, args) || !selected.is_some_and(|url| url.path() == "/selection-menu") {
        return Err("The private clipboard fixture lost its page".into());
    }
    let expected = std::env::var("HYDRA_PRIVATE_CLIPBOARD_STATION")
        .map_err(|_| "The private clipboard fixture is disabled")?;
    let mut name = [0_u16; 512];
    let size = size_of_val(&name) as u32;
    let mut needed = 0;
    if unsafe {
        GetUserObjectInformationW(GetProcessWindowStation(), UOI_NAME, name.as_mut_ptr().cast(), size, &mut needed)
    } == 0 {
        return Err("The clipboard fixture could not identify its window station".into());
    }
    let end = name.iter().position(|unit| *unit == 0).ok_or("Invalid clipboard window station")?;
    let station = String::from_utf16_lossy(&name[..end]);
    if station.eq_ignore_ascii_case("WinSta0") || station != expected {
        return Err("The clipboard fixture requires its private window station".into());
    }
    browser.main_frame().ok_or("The clipboard fixture lost its frame")?.copy();
    Ok(Json::Null)
}

fn click(page: UserPage, [x, y]: [f64; 2], button: &str, buttons: u32, done: Reply) {
    if !page.current() {
        done(Err(
            "The Browser fixture page changed before the click".into()
        ));
        return;
    }
    let release =
        json!({"type":"mouseReleased","button":button,"buttons":0,"clickCount":1,"x":x,"y":y});
    cdp(
        page.tab,
        "Input.dispatchMouseEvent",
        json!({
            "type":"mousePressed","button":button,"buttons":buttons,"clickCount":1,"x":x,"y":y
        }),
        Box::new(move |pressed| {
            if let Err(error) = pressed {
                done(Err(error));
            } else if page.current() {
                cdp(page.tab, "Input.dispatchMouseEvent", release, done);
            } else {
                done(Err(
                    "The Browser fixture page changed before the click was released".into(),
                ));
            }
        }),
    );
}

fn viewport_point(reply: &Json) -> Option<[f64; 2]> {
    let point = reply["result"]["value"].as_array()?;
    Some([point.first()?.as_f64()?, point.get(1)?.as_f64()?])
}

pub(super) fn open_file_picker(args: &Json, done: Reply) {
    if !enabled("file-picker") {
        done(Err("The file picker fixture is disabled".into()));
        return;
    }
    let target = tab_argument(args)
        .and_then(UserPage::for_tab)
        .filter(|page| {
            args["url"].as_str() == Some(page.url.as_str())
                && http_url(&page.url).is_some_and(|url| {
                    url.host_str() == Some("127.0.0.1") && url.path() == "/manual-picker"
                })
        });
    let Some(page) = target else {
        done(Err("The file picker fixture page is not ready".into()));
        return;
    };
    cdp(
        page.tab,
        "Runtime.evaluate",
        json!({
            "expression":"(() => { const r = document.getElementById('pick').getBoundingClientRect(); return [r.x+r.width/2,r.y+r.height/2]; })()",
            "returnByValue":true
        }),
        Box::new(move |reply| {
            let Some(point) = reply.as_ref().ok().and_then(viewport_point) else {
                done(Err("The file picker fixture button is unavailable".into()));
                return;
            };
            click(page, point, "left", 1, done);
        }),
    );
}

pub(super) fn open_context_menu(args: &Json, done: Reply) {
    let page = tab_argument(args)
        .and_then(UserPage::for_tab)
        .filter(|page| http_url(&page.url).is_some_and(|url| url.host_str() == Some("127.0.0.1")));
    let label = args["label"]
        .as_str()
        .filter(|value| !value.is_empty() && value.len() <= 64);
    let (Some(page), Some(label)) = (page, label) else {
        done(Err(
            "The context menu fixture has no visible loopback target".into(),
        ));
        return;
    };
    if !enabled("context-menu") {
        done(Err("The context menu fixture is disabled".into()));
        return;
    }
    let selection_page = http_url(&page.url).is_some_and(|url| url.path() == "/selection-menu" && url.query().is_none());
    let navigation = matches!(label, "Back" | "Forward" | "Reload");
    let mode = match args["mode"].as_str() {
        Some("choose") if matches!(label, "Open link in new tab" | "Open image in new tab" | "Save image as" | "Search Google for") => {
            MenuMode::Choose
        }
        Some("choose") if label == "Copy" && selection_page => MenuMode::Choose,
        Some("choose") if navigation => MenuMode::Choose,
        Some("state") if navigation => MenuMode::State,
        Some("inspect") if matches!(label, "Copy" | "Search Google for") => MenuMode::Inspect,
        Some("copy-payload") if matches!(label, "Copy link address" | "Copy image address") => {
            MenuMode::CopyPayload
        }
        _ => {
            done(Err("Invalid fixture context menu mode".into()));
            return;
        }
    };
    let id = NEXT.get() + 1;
    NEXT.set(id);
    let choice = Choice {
        id,
        page: page.clone(),
        label: label.to_owned(),
        mode,
        done,
    };
    let expression = if selection_page {
        let guard = label == "Copy" && matches!(choice.mode, MenuMode::Choose);
        format!("(() => {{ if ({guard} && window.hydraSelectionCopyArmed !== true) return null; const element = document.getElementById('selected'); window.getSelection().selectAllChildren(element); const rect = element.getBoundingClientRect(); return [rect.x + rect.width/2, rect.y + rect.height/2]; }})()")
    } else {
        "[innerWidth/2,innerHeight/2]".into()
    };
    cdp(
        page.tab,
        "Runtime.evaluate",
        json!({"expression":expression,"returnByValue":true}),
        Box::new(move |viewport| {
            let Some(point) = viewport
                .as_ref()
                .ok()
                .and_then(viewport_point)
                .filter(|_| page.current())
            else {
                (choice.done)(Err(
                    "The context menu fixture could not measure the current viewport".into(),
                ));
                return;
            };
            if CHOICE.with_borrow(Option::is_some) || COPY.with_borrow(Option::is_some) {
                (choice.done)(Err("Another context menu fixture action is pending".into()));
                return;
            }
            CHOICE.replace(Some(choice));
            if post_delayed_task(ThreadId::UI, Some(&mut Deadline::new(id)), 5_000) == 0 {
                fail(id, "Could not start the context menu fixture deadline");
                return;
            }
            click(
                page,
                point,
                "right",
                2,
                Box::new(move |result| {
                    if let Err(error) = result {
                        fail(id, &error);
                    }
                }),
            );
        }),
    );
}

pub(super) fn choose(
    browser: &Browser,
    params: &ContextMenuParams,
    model: &MenuModel,
    callback: &RunContextMenuCallback,
) -> bool {
    let choice = CHOICE.with_borrow_mut(|pending| {
        if pending
            .as_ref()
            .is_some_and(|choice| choice.page.tab == browser.identifier())
        {
            pending.take()
        } else {
            None
        }
    });
    let Some(choice) = choice else {
        return false;
    };
    if !choice.page.current() {
        callback.cancel();
        (choice.done)(Err("The context menu fixture page changed".into()));
        return true;
    }
    let matches_label = |index| {
        let label = CefString::from(&model.label_at(index)).to_string();
        let label = label.trim_start_matches('&');
        label == choice.label
            || (matches!(choice.label.as_str(), "Save image as" | "Search Google for")
                && label.starts_with(&choice.label))
    };
    if matches!(choice.mode, MenuMode::State) {
        let states: Vec<_> = (0..model.count())
            .filter(|&index| matches_label(index))
            .map(|index| model.is_enabled_at(index) != 0)
            .collect();
        callback.cancel();
        (choice.done)(Ok(json!(states)));
        return true;
    }
    let item = (0..model.count()).find(|&index| matches_label(index) && model.is_enabled_at(index) != 0);
    if let Some(index) = item {
        match choice.mode {
            MenuMode::Inspect => {
                callback.cancel();
                (choice.done)(Ok(json!({"selection": CefString::from(&params.selection_text()).to_string()})));
            }
            MenuMode::Choose => {
                callback.cont(model.command_id_at(index), EventFlags::default());
                (choice.done)(Ok(Json::Null));
            }
            MenuMode::CopyPayload => {
                COPY.replace(Some(CopyRequest { id: choice.id, page: choice.page, done: choice.done }));
                callback.cont(model.command_id_at(index), EventFlags::default());
            }
            MenuMode::State => unreachable!("Menu state was returned without selecting an item"),
        }
    } else {
        let labels = (0..model.count())
            .map(|index| CefString::from(&model.label_at(index)).to_string())
            .collect::<Vec<_>>();
        callback.cancel();
        (choice.done)(Err(format!(
            "The CEF fixture menu did not offer {:?}. Items: {labels:?}. Page: {}. Selection length: {}.",
            choice.label,
            CefString::from(&params.page_url()),
            CefString::from(&params.selection_text()).to_string().len()
        )));
    }
    true
}

pub(super) fn capture_clipboard(page: &UserPage, wide: &[u16]) -> Option<Result<(), String>> {
    if !enabled("context-menu") || !http_url(&page.url).is_some_and(|url| url.host_str() == Some("127.0.0.1")) {
        return None;
    }
    if let Some(copy) = COPY.take() {
        if copy.page != *page {
            (copy.done)(Err("The context menu fixture clipboard source changed".into()));
            return Some(Err("The context menu fixture clipboard source changed".into()));
        }
        (copy.done)(Ok(json!({"utf16":wide})));
        return Some(Ok(()));
    }
    Some(Err("The context menu fixture did not request clipboard capture".into()))
}

fn fail(id: u64, error: &str) {
    let choice = CHOICE.with_borrow_mut(|pending| {
        if pending.as_ref().is_some_and(|choice| choice.id == id) {
            pending.take()
        } else {
            None
        }
    });
    if let Some(choice) = choice {
        (choice.done)(Err(error.to_owned()));
    }
    let copy = COPY.with_borrow_mut(|pending| pending.take_if(|copy| copy.id == id));
    if let Some(copy) = copy {
        (copy.done)(Err(error.to_owned()));
    }
}

wrap_task! {
    struct Deadline { id: u64 }
    impl Task {
        fn execute(&self) {
            let waiting_for_menu = CHOICE.with_borrow(|pending| pending.as_ref().is_some_and(|choice| choice.id == self.id));
            let error = if waiting_for_menu { "Chromium did not open the fixture context menu" }
                else { "Chromium did not capture the fixture clipboard payload" };
            fail(self.id, error);
        }
    }
}

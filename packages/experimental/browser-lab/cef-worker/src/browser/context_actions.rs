//! Runs native context menu commands for a visible user document.

use super::{
    Json, STATE, Tab, browser_for, clipboard, download, http_url, json, send, tab_controls,
    tab_navigation,
    user_page::UserPage,
};
use cef::rc::Rc;
use cef::{
    Browser, CefString, ContextMenuMediaType, ContextMenuParams, Frame, ImplBrowser,
    ImplContextMenuParams, ImplFrame, ImplMenuModel, ImplTask, MenuModel, Task, ThreadId, WrapTask,
    post_task, sys, wrap_task,
};
use std::cell::RefCell;

const FIRST_COMMAND: i32 = 27_310;
const LAST_COMMAND: i32 = FIRST_COMMAND + 9;

#[derive(Clone)]
enum Action {
    Open(String),
    Save(String),
    Copy(String),
    Navigate(&'static str),
}

#[derive(Clone)]
struct Source {
    page: UserPage,
    frame: Frame,
    frame_url: String,
}

impl Source {
    fn current(&self) -> bool {
        self.page.current()
            && self.frame.is_valid() != 0
            && CefString::from(&self.frame.url()).to_string() == self.frame_url
    }
}

fn report(tab: i32, window: Option<u64>, result: Result<Json, String>) {
    if let Err(message) = result {
        send(
            json!({"type":"event","event":"hydra-desktop:cef-page-error","value":{"windowKey":window,"tabId":tab,"message":message}}),
        );
    }
}

struct Menu {
    source: Source,
    actions: Vec<Action>,
}

thread_local! {
    static MENU: RefCell<Option<Menu>> = const { RefCell::new(None) };
}

pub(super) fn clear() {
    MENU.take();
}

pub(super) fn prepare(
    browser: &Browser,
    frame: &Frame,
    params: &ContextMenuParams,
    model: &MenuModel,
) {
    let Some(page) = browser
        .main_frame()
        .and_then(|main| UserPage::capture(browser, &main))
    else {
        return;
    };
    let mut choices: Vec<(String, Action)> = Vec::new();
    let link = CefString::from(&params.link_url()).to_string();
    if http_url(&link).is_some() {
        choices.push(("Open link in new tab".into(), Action::Open(link.clone())));
    }
    let copy_link = CefString::from(&params.unfiltered_link_url()).to_string();
    let copy_link = if copy_link.is_empty() {
        link
    } else {
        copy_link
    };
    if !copy_link.is_empty() {
        choices.push(("Copy link address".into(), Action::Copy(copy_link)));
    }
    if params.media_type() == ContextMenuMediaType::IMAGE {
        let image = CefString::from(&params.source_url()).to_string();
        if http_url(&image).is_some() {
            choices.push(("Open image in new tab".into(), Action::Open(image.clone())));
        }
        if download::offers_context_save(browser, &image) {
            choices.push(("Save image as…".into(), Action::Save(image.clone())));
        }
        if !image.is_empty() {
            choices.push(("Copy image address".into(), Action::Copy(image)));
        }
    }
    let selection = CefString::from(&params.selection_text()).to_string();
    let query = selection.trim();
    if params.is_editable() == 0 && !query.is_empty() {
        if model.index_of(sys::cef_menu_id_t::MENU_ID_COPY as i32) < 0 {
            choices.push(("Copy".into(), Action::Copy(selection.clone())));
        }
        let mut preview: String = query
            .chars()
            .take(25)
            .map(|character| {
                if character.is_whitespace() || character.is_control() {
                    ' '
                } else {
                    character
                }
            })
            .collect();
        if query.chars().nth(25).is_some() {
            preview.push('…');
        }
        let mut search =
            http_url("https://www.google.com/search").expect("The fixed search URL is valid");
        search.query_pairs_mut().append_pair("q", query);
        choices.push((
            format!("Search Google for “{preview}”"),
            Action::Open(search.into()),
        ));
    }
    let Some((back, forward)) = STATE.with_borrow(|state| {
        state.visible_user_tab(page.tab).map(Tab::history_directions)
    }) else {
        return;
    };
    use sys::cef_menu_id_t::{MENU_ID_BACK, MENU_ID_FORWARD, MENU_ID_RELOAD};
    for command in [MENU_ID_BACK, MENU_ID_FORWARD, MENU_ID_RELOAD] {
        model.remove(command as i32);
    }
    if model.count() > 0 {
        model.add_separator();
    }
    let mut actions = Vec::with_capacity(choices.len() + 3);
    for (label, action) in choices {
        model.add_item(
            FIRST_COMMAND + actions.len() as i32,
            Some(&CefString::from(label.as_str())),
        );
        actions.push(action);
    }
    if !actions.is_empty() {
        model.add_separator();
    }
    for (label, action, enabled) in [
        ("Back", "back", back),
        ("Forward", "forward", forward),
        ("Reload", "reload", true),
    ] {
        let command = FIRST_COMMAND + actions.len() as i32;
        model.add_item(command, Some(&CefString::from(label)));
        model.set_enabled(command, i32::from(enabled));
        actions.push(Action::Navigate(action));
    }
    MENU.replace(Some(Menu {
        source: Source {
            page,
            frame: frame.clone(),
            frame_url: CefString::from(&frame.url()).to_string(),
        },
        actions,
    }));
}

pub(super) fn execute(browser: Option<&Browser>, frame: Option<&Frame>, command: i32) -> bool {
    if !(FIRST_COMMAND..=LAST_COMMAND).contains(&command) {
        return false;
    }
    if let Some(menu) = MENU.take()
        && browser.is_some_and(|browser| browser.identifier() == menu.source.page.tab)
        && frame.is_some_and(|frame| {
            CefString::from(&frame.identifier()).to_string()
                == CefString::from(&menu.source.frame.identifier()).to_string()
        })
        && let Some(action) = menu
            .actions
            .into_iter()
            .nth((command - FIRST_COMMAND) as usize)
    {
        let tab = menu.source.page.tab;
        let window = menu.source.page.window;
        if post_task(
            ThreadId::UI,
            Some(&mut Run::new(menu.source, RefCell::new(Some(action)))),
        ) == 0
        {
            report(
                tab,
                window,
                Err("The Browser could not run this menu action".into()),
            );
        }
    }
    true
}

wrap_task! {
    struct Run { source: Source, action: RefCell<Option<Action>> }
    impl Task {
        fn execute(&self) {
            if !self.source.current() { return; }
            let Some(action) = self.action.take() else { return; };
            let id = self.source.page.tab;
            let window = self.source.page.window;
            let result = match action {
                Action::Open(url) => {
                    tab_controls::open_user_tab(&url, Box::new(move |result| report(id, window, result)));
                    return;
                }
                Action::Save(url) => browser_for(id).ok_or_else(|| "The Browser tab is unavailable".to_string())
                    .and_then(|browser| download::start_context_save(&browser, &url)),
                Action::Copy(text) => copy_text(&self.source.page, &text),
                Action::Navigate(action) => {
                    tab_navigation(id, action, true, Box::new(move |result| report(id, window, result)));
                    return;
                }
            };
            report(id, window, result.map(|()| Json::Null));
        }
    }
}

fn copy_text(page: &UserPage, text: &str) -> Result<(), String> {
    let owner = STATE.with_borrow(|state| state.visible_user_tab(page.tab).map(|tab| tab.surface))
        .ok_or("The Browser tab is unavailable")?;
    let wide = clipboard::encode(text);
    #[cfg(debug_assertions)]
    if let Some(result) = super::user_fixture::capture_clipboard(page, &wide) {
        return result;
    }
    clipboard::write_unicode(owner, &wide)
}

//! Binds browser menu selection to one user-controlled document.

use super::{Json, Reply, STATE, annotation, cdp, context_actions, devtools, document_tools, json, page_controls, send, upload, user_page::UserPage as Page};
use cef::*;
use serde::Deserialize;
use std::cell::{Cell, RefCell};

const FIRST_COMMAND: i32 = 26_500;
const LOGIN_MENU: i32 = FIRST_COMMAND;
const CONTACT_MENU: i32 = FIRST_COMMAND + 1;
const EMPTY_LOGIN: i32 = FIRST_COMMAND + 2;
const EMPTY_CONTACT: i32 = FIRST_COMMAND + 3;
const FIRST_CHOICE: i32 = FIRST_COMMAND + 4;

#[derive(Deserialize)]
struct Item {
    id: String,
    label: String,
}

#[derive(Deserialize)]
struct Login {
    origin: String,
    #[serde(flatten)]
    item: Item,
}

#[derive(Default, Deserialize)]
struct Catalog {
    available: bool,
    logins: Vec<Login>,
    contacts: Vec<Item>,
}

#[derive(Clone, Copy)]
enum Kind {
    Login,
    Contact,
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Self::Login => "login",
            Self::Contact => "contact",
        }
    }
}

struct Menu {
    page: Page,
    frame_id: String,
    frame_url: String,
    frame_revision: Option<u64>,
    choices: Vec<(Kind, String)>,
}

struct Selection {
    ticket: u64,
    page: Page,
    kind: Kind,
    x: f64,
    y: f64,
}

thread_local! {
    static CATALOG: RefCell<Catalog> = RefCell::new(Catalog::default());
    static MENU: RefCell<Option<Menu>> = const { RefCell::new(None) };
    static SELECTED: RefCell<Option<Selection>> = const { RefCell::new(None) };
    static NEXT_TICKET: Cell<u64> = const { Cell::new(0) };
}

pub(super) fn configure(args: &Json) -> Result<(), String> {
    let catalog: Catalog =
        serde_json::from_value(args.clone()).map_err(|_| "Invalid Autofill catalog")?;
    if catalog.logins.len() > 500 || catalog.contacts.len() > 200 {
        return Err("Autofill catalog exceeds capacity".into());
    }
    CATALOG.replace(catalog);
    Ok(())
}

wrap_context_menu_handler! {
    pub(super) struct Handler;
    impl ContextMenuHandler {
        fn on_before_context_menu(&self, browser: Option<&mut Browser>, frame: Option<&mut Frame>, params: Option<&mut ContextMenuParams>, model: Option<&mut MenuModel>) {
            MENU.take();
            context_actions::clear();
            let Some(model) = model else { return; };
            if browser.as_deref().is_some_and(|browser| {
                STATE.with_borrow(|state| state.agent_tab == Some(browser.identifier()))
            }) {
                model.clear();
                return;
            }
            model.remove(sys::cef_menu_id_t::MENU_ID_PRINT as i32);
            model.remove(sys::cef_menu_id_t::MENU_ID_VIEW_SOURCE as i32);
            if let Some(((browser, frame), params)) = browser.as_deref().zip(frame.as_deref()).zip(params) {
                context_actions::prepare(browser, frame, params, model);
            }
            let Some((browser, frame)) = browser.zip(frame) else { return; };
            let Some(page) = browser.main_frame().and_then(|main| Page::capture(browser, &main)) else { return; };
            let main = frame.is_main() != 0;
            let frame_revision = if main {
                None
            } else {
                let Some(revision) = annotation::frame_revision(page.tab) else { return; };
                Some(revision)
            };
            let mut choices = Vec::new();
            model.add_separator();
            model.add_item(devtools::INSPECT, Some(&CefString::from("Inspect")));
            if main {
                model.add_item(document_tools::PRINT, Some(&CefString::from("Print...")));
                model.add_item(document_tools::VIEW_SOURCE, Some(&CefString::from("View page source")));
            }
            model.add_item(annotation::QUICK, Some(&CefString::from("Quick annotate")));
            model.add_item(annotation::PICK, Some(&CefString::from("Annotate")));
            if main {
                model.add_separator();
                CATALOG.with_borrow(|catalog| {
                    if let Some(submenu) = model.add_sub_menu(LOGIN_MENU, Some(&CefString::from("Autofill login"))) {
                        for login in catalog.logins.iter().filter(|login| login.origin == page.origin) {
                            add_choice(&submenu, &mut choices, Kind::Login, &login.item);
                        }
                        if choices.is_empty() {
                            empty(&submenu, EMPTY_LOGIN, catalog.available, "No saved login for this site");
                        }
                    }
                    if let Some(submenu) = model.add_sub_menu(CONTACT_MENU, Some(&CefString::from("Autofill contact"))) {
                        for contact in &catalog.contacts {
                            add_choice(&submenu, &mut choices, Kind::Contact, contact);
                        }
                        if catalog.contacts.is_empty() {
                            empty(&submenu, EMPTY_CONTACT, catalog.available, "No saved contacts");
                        }
                    }
                });
            }
            MENU.replace(Some(Menu {
                page,
                frame_id: CefString::from(&frame.identifier()).to_string(),
                frame_url: CefString::from(&frame.url()).to_string(),
                frame_revision,
                choices,
            }));
        }

        #[cfg(debug_assertions)]
        fn run_context_menu(&self, browser: Option<&mut Browser>, _frame: Option<&mut Frame>, params: Option<&mut ContextMenuParams>, model: Option<&mut MenuModel>, callback: Option<&mut RunContextMenuCallback>) -> i32 {
            i32::from(browser.zip(params).zip(model).zip(callback).is_some_and(|(((browser, params), model), callback)|
                super::user_fixture::choose(browser, params, model, callback)))
        }

        fn on_context_menu_command(&self, browser: Option<&mut Browser>, frame: Option<&mut Frame>, params: Option<&mut ContextMenuParams>, command_id: i32, _flags: EventFlags) -> i32 {
            if context_actions::execute(browser.as_deref(), frame.as_deref(), command_id) { return 1; }
            let annotates = matches!(command_id, annotation::QUICK | annotation::PICK);
            let document = matches!(command_id, document_tools::PRINT | document_tools::VIEW_SOURCE);
            let inspect = command_id == devtools::INSPECT;
            if !annotates && !document && !inspect && !(FIRST_CHOICE..FIRST_CHOICE + 700).contains(&command_id) { return 0; }
            let Some(menu) = MENU.take() else { return 1; };
            let Some((browser, frame)) = browser.zip(frame) else { return 1; };
            if browser.identifier() != menu.page.tab || frame.is_valid() == 0
                || CefString::from(&frame.identifier()).to_string() != menu.frame_id
                || CefString::from(&frame.url()).to_string() != menu.frame_url
                || !menu.page.current()
                || menu.frame_revision.is_some_and(|revision| {
                    (!annotates && !inspect) || annotation::frame_revision(menu.page.tab) != Some(revision)
                })
            {
                return 1;
            }
            if document {
                document_tools::menu_command(menu.page, command_id);
                return 1;
            }
            if inspect {
                if let Some(params) = params {
                    if let Some(revision) = menu.frame_revision {
                        let zoom = page_controls::zoom_factor(browser);
                        devtools::inspect_frame(menu.page, revision, menu.frame_id, menu.frame_url,
                            super::frame::Point { x: f64::from(params.xcoord()) / zoom, y: f64::from(params.ycoord()) / zoom });
                    } else {
                        devtools::menu_command(menu.page, Some(Point { x: params.xcoord(), y: params.ycoord() }));
                    }
                }
                return 1;
            }
            // CEF's context-menu point is in device-independent pixels. DOM hit testing uses CSS pixels.
            let point = params.map(|params| {
                let zoom = page_controls::zoom_factor(browser);
                (f64::from(params.xcoord()) / zoom, f64::from(params.ycoord()) / zoom)
            });
            if annotates {
                if command_id == annotation::PICK {
                    annotation::start(menu.page, None);
                } else if let Some((x, y)) = point {
                    annotation::start(menu.page, Some(annotation::QuickPoint {
                        x, y, frame_revision: menu.frame_revision,
                    }));
                }
                return 1;
            }
            let Some((kind, id)) = menu.choices.get((command_id - FIRST_CHOICE) as usize) else { return 1; };
            let Some((x, y)) = point else { return 1; };
            let ticket = NEXT_TICKET.get() + 1;
            NEXT_TICKET.set(ticket);
            let value = json!({"ticket":ticket,"tabId":menu.page.tab,"origin":menu.page.origin,"kind":kind.name(),"id":id});
            SELECTED.replace(Some(Selection { ticket, page: menu.page, kind: *kind, x, y }));
            send(json!({"type":"event","event":"hydra-desktop:cef-autofill","value":value}));
            1
        }

        fn on_context_menu_dismissed(&self, _browser: Option<&mut Browser>, _frame: Option<&mut Frame>) {
            MENU.take();
            context_actions::clear();
        }
    }
}

fn add_choice(menu: &MenuModel, choices: &mut Vec<(Kind, String)>, kind: Kind, item: &Item) {
    let id = FIRST_CHOICE + choices.len() as i32;
    let label = item.label.split_whitespace().collect::<Vec<_>>().join(" ");
    let label: String = label.chars().take(160).collect();
    let label = if label.is_empty() {
        "Saved login"
    } else {
        &label
    };
    if menu.add_item(id, Some(&CefString::from(label))) != 0 {
        choices.push((kind, item.id.clone()));
    }
}

fn empty(menu: &MenuModel, id: i32, available: bool, label: &str) {
    let label = if available {
        label
    } else {
        "Secure autofill storage is unavailable"
    };
    menu.add_item(id, Some(&CefString::from(label)));
    menu.set_enabled(id, 0);
}

pub(super) fn fill(args: &Json, done: Reply) {
    let selection = SELECTED.with_borrow_mut(|selected| {
        let ticket = args["ticket"].as_u64()?;
        if selected.as_ref()?.ticket != ticket {
            return None;
        }
        selected.take()
    });
    let Some(selection) = selection.filter(|selection| selection.page.current()) else {
        done(Err("The Autofill selection expired".into()));
        return;
    };
    let Some(data) = args["data"].as_object() else {
        done(Ok(Json::Null));
        return;
    };
    let tab = selection.page.tab;
    let data = data.clone();
    upload::in_main_world(
        tab,
        Box::new(move |world| {
            let Ok(context) = world else {
                done(Err("The Autofill document is unavailable".into()));
                return;
            };
            if !selection.page.current() {
                done(Err("The Autofill selection expired".into()));
                return;
            }
            cdp(
                tab,
                "Runtime.callFunctionOn",
                json!({
                    "functionDeclaration":include_str!("autofill.js"),
                    "executionContextId":context,
                    "arguments":[{"value":selection.page.url},{"value":selection.kind.name()},
                                 {"value":selection.x},{"value":selection.y},{"value":data}],
                    "silent":true,"returnByValue":true,
                }),
                Box::new(move |result| {
                    if result.is_ok_and(|reply| {
                        reply["exceptionDetails"].is_null() && reply["result"]["value"] == true
                    }) {
                        done(Ok(Json::Null));
                    } else {
                        done(Err(
                            "Saved values could not be filled on the current page".into()
                        ));
                    }
                }),
            );
        }),
    );
}

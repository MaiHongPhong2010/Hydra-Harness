use super::{Json, Reply, STATE, browser_for, cdp, frame, http_url, json, tab_argument};
use cef::{Browser, CefString, ImplBrowser, ImplFrame};
use std::{path::Path, rc::Rc};

const MAX_INPUTS: usize = 16;
const CHECK_FILE_INPUT: &str = "function(url, origin) {
    return (url === null || document.URL === url) && globalThis.origin === origin && this.isConnected &&
        this.ownerDocument === document && this.matches('input[type=file i]:enabled:not([webkitdirectory])') && !this.closest('[inert]');
}";
const INPUT_CHANGED: &str = "The approved file input or document changed";
type FrameInputReply = Box<dyn FnOnce(Result<frame::RemoteObject, String>)>;

#[derive(Clone, PartialEq)]
pub(super) struct Page {
    document: u64,
    instance: u64,
    url: String,
    origin: String,
}

impl Page {
    pub(super) fn same_document(&self, other: &Self) -> bool {
        self.instance == other.instance && self.url == other.url && self.origin == other.origin
    }

    pub(super) fn origin(&self) -> &str { &self.origin }
    pub(super) fn url(&self) -> &str { &self.url }
}

struct ObservedElements {
    page: Page,
    nodes: Vec<i64>,
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Transfer {
    FileInput,
    Drop,
}

struct UploadTicket {
    id: String,
    page: Page,
    input: i64,
    transfer: Transfer,
    frame: Option<UploadFrame>,
}

struct UploadFrame {
    view: u64,
    origin: String,
}

#[derive(Default)]
pub(super) struct TabUploads {
    observed: Option<ObservedElements>,
    controls: Option<ObservedElements>,
    ticket: Option<UploadTicket>,
}

pub(super) fn page(tab_id: i32) -> Result<Page, String> {
    let browser = browser_for(tab_id).ok_or("Upload tab is unavailable")?;
    let page = assigned_page(&browser)?;
    if browser.is_loading() != 0 {
        return Err("Upload page is unavailable or changed".into());
    }
    Ok(page)
}

/// Capture the committed main document for callers that await readiness separately.
pub(super) fn assigned_page(browser: &Browser) -> Result<Page, String> {
    let tab_id = browser.identifier();
    let frame = browser.main_frame().ok_or("Upload frame is unavailable")?;
    let url = CefString::from(&frame.url()).to_string();
    let origin = http_url(&url)
        .ok_or("File upload requires an HTTP(S) page")?
        .origin()
        .ascii_serialization();
    STATE.with_borrow(|state| {
        let tab = state.tabs.get(&tab_id).ok_or("Upload tab is unavailable")?;
        if state.closing
            || state.agent_tab != Some(tab_id)
            || tab.origin.as_deref() != Some(&origin)
            || tab.navigation.is_some()
            || tab.dialog.is_some()
        {
            return Err("Upload page is unavailable or changed".into());
        }
        Ok(Page {
            document: tab.document,
            instance: tab.document_instance,
            url,
            origin,
        })
    })
}

struct FileInput {
    id: i64,
    name: String,
}

fn file_input(node: &Json) -> Option<FileInput> {
    let index = node["backendNodeId"].as_i64().filter(|index| *index > 0)?;
    let attributes = node["attributes"].as_array()?;
    let attribute = |name: &str| {
        attributes.chunks_exact(2).find_map(|pair| {
            (pair[0].as_str() == Some(name))
                .then(|| pair[1].as_str())
                .flatten()
        })
    };
    if node["nodeName"] != "INPUT"
        || !attribute("type").is_some_and(|kind| kind.eq_ignore_ascii_case("file"))
        || attribute("disabled").is_some()
        || attribute("webkitdirectory").is_some()
    {
        return None;
    }
    let name = ["aria-label", "title", "name", "id"]
        .iter()
        .find_map(|attribute_name| attribute(attribute_name).filter(|s| !s.is_empty()))
        .unwrap_or("Choose file")
        .chars()
        .take(120)
        .map(|ch| {
            if ch.is_control() || matches!(ch, '<' | '>' | '[' | ']') {
                ' '
            } else {
                ch
            }
        })
        .collect();
    Some(FileInput { id: index, name })
}

type InputReply = Box<dyn FnOnce(Vec<FileInput>)>;

fn describe_inputs(
    tab_id: i32,
    mut ids: std::vec::IntoIter<i64>,
    mut found: Vec<FileInput>,
    done: InputReply,
) {
    let Some(id) = ids.next() else {
        done(found);
        return;
    };
    cdp(
        tab_id,
        "DOM.describeNode",
        json!({"nodeId":id,"depth":0}),
        Box::new(move |result| {
            if let Some(input) = result.ok().and_then(|value| file_input(&value["node"])) {
                found.push(input);
            }
            describe_inputs(tab_id, ids, found, done);
        }),
    );
}

pub(super) fn add_observed_inputs(tab_id: i32, mut output: Json, read: Option<u64>, done: Reply) {
    let binding = match page(tab_id) {
        Ok(current) if output["document"] == current.document && output["url"] == current.url => {
            current
        }
        _ => {
            done(Ok(output));
            return;
        }
    };
    STATE.with_borrow_mut(|state| {
        if let Some(tab) = state.tabs.get_mut(&tab_id) {
            tab.upload.observed = None;
        }
    });
    cdp(
        tab_id,
        "DOM.getDocument",
        json!({"depth":0}),
        Box::new(move |result| {
            let Some(root) = result.ok().and_then(|tree| tree["root"]["nodeId"].as_i64()) else {
                done(Ok(output));
                return;
            };
            cdp(
                tab_id,
                "DOM.querySelectorAll",
                json!({"nodeId":root,"selector":"input[type=file i]"}),
                Box::new(move |result| {
                    let result = result.unwrap_or_default();
                    let Some(nodes) = result["nodeIds"].as_array() else {
                        done(Ok(output));
                        return;
                    };
                    let truncated = nodes.len() > MAX_INPUTS;
                    let ids: Vec<_> = nodes
                        .iter()
                        .take(MAX_INPUTS)
                        .filter_map(Json::as_i64)
                        .collect();
                    describe_inputs(
                        tab_id,
                        ids.into_iter(),
                        Vec::new(),
                        Box::new(move |inputs| {
                            if read.is_some_and(|id| !super::readiness::active(id)) { return; }
                            if page(tab_id).as_ref() != Ok(&binding) {
                                done(Err(
                                    "The page changed while observing its file inputs".into()
                                ));
                                return;
                            }
                            STATE.with_borrow_mut(|state| {
                                if let Some(tab) = state.tabs.get_mut(&tab_id) {
                                    tab.upload.observed = Some(ObservedElements {
                                        page: binding,
                                        nodes: inputs.iter().map(|input| input.id).collect(),
                                    });
                                }
                            });
                            if !inputs.is_empty() {
                                let entries = inputs
                                    .iter()
                                    .map(|input| {
                                        format!(
                                            "[{}]<input type=\"file\">{}</input>",
                                            input.id, input.name
                                        )
                                    })
                                    .collect::<Vec<_>>()
                                    .join("\n");
                                output["content"] = json!(format!(
                                    "{entries}\n{}",
                                    output["content"].as_str().unwrap_or_default()
                                ));
                            }
                            if truncated {
                                output["truncated"] = json!(true);
                            }
                            done(Ok(output));
                        }),
                    );
                }),
            );
        }),
    );
}

pub(super) fn remember_controls(tab_id: i32, output: &Json, nodes: Vec<i64>) {
    let controls = page(tab_id)
        .ok()
        .filter(|page| output["document"] == page.document && output["url"] == page.url)
        .map(|page| ObservedElements { page, nodes });
    STATE.with_borrow_mut(|state| {
        if let Some(tab) = state.tabs.get_mut(&tab_id) {
            tab.upload.controls = controls;
        }
    });
}

pub(super) fn observed_controls(tab_id: i32, indices: &[i64]) -> Result<Page, String> {
    let current = page(tab_id)?;
    let all_observed = STATE.with_borrow(|state| {
        state
            .tabs
            .get(&tab_id)
            .and_then(|tab| tab.upload.controls.as_ref())
            .is_some_and(|observed| {
                observed.page == current
                    && indices.iter().all(|index| observed.nodes.contains(index))
            })
    });
    if !all_observed {
        return Err("Observe the gesture targets on the current page first".into());
    }
    Ok(current)
}

pub(super) fn prepare(tab_id: i32, args: &Json) -> Result<Json, String> {
    if !args["frame"].is_null() {
        return Err("Iframe uploads require an observed document revision".into());
    }
    let input = args["index"]
        .as_i64()
        .ok_or("Expected the index of an observed upload target")?;
    let transfer = if args["drop"] == true {
        Transfer::Drop
    } else {
        Transfer::FileInput
    };
    let current = if transfer == Transfer::Drop {
        observed_controls(tab_id, &[input])?
    } else {
        let current = page(tab_id)?;
        let observed = STATE.with_borrow(|state| {
            state
                .tabs
                .get(&tab_id)
                .and_then(|tab| tab.upload.observed.as_ref())
                .is_some_and(|observed| observed.page == current && observed.nodes.contains(&input))
        });
        if !observed {
            return Err("Observe this file input on the current page before uploading".into());
        }
        current
    };
    issue_ticket(tab_id, current, input, transfer, None)
}

pub(super) fn prepare_scoped(tab_id: i32, args: &Json, done: Reply) {
    let transfer = if args["drop"] == true { Transfer::Drop } else { Transfer::FileInput };
    let candidate = (|| {
        let current = page(tab_id)?;
        if tab_argument(args) != Some(tab_id) || args["document"].as_u64() != Some(current.document) {
            return Err("The observed upload document changed".into());
        }
        let input = args["index"].as_i64().filter(|id| *id > 0)
            .ok_or("Expected an observed upload target")?;
        Ok((current, input))
    })();
    let (current, input) = match candidate {
        Ok(candidate) => candidate,
        Err(error) => {
            done(Err(error));
            return;
        }
    };
    if !args["frame"].is_null() {
        let view = args["frame"].as_u64().ok_or_else(|| "Expected an observed iframe ID".to_owned())
            .and_then(|id| frame::view(tab_id, id).map(|document| (id, document)));
        match view {
            Ok((id, document)) if transfer == Transfer::FileInput => {
                let target = UploadFrame { view: id, origin: document.origin().to_owned() };
                resolve_frame_input(tab_id, current.clone(), document, input, Box::new(move |result| {
                    done(result.and_then(|_| issue_ticket(tab_id, current, input, transfer, Some(target))));
                }));
            }
            Ok(_) => done(Err("File drops require the main document".into())),
            Err(error) => done(Err(error)),
        }
        return;
    }
    cdp(tab_id, "DOM.describeNode", json!({"backendNodeId":input,"depth":0}), Box::new(move |reply| {
        let ticket = reply.and_then(|value| {
            if page(tab_id).as_ref() != Ok(&current) {
                return Err("The observed upload document changed".into());
            }
            let node = &value["node"];
            match transfer {
                Transfer::Drop if node["nodeType"] != 1 || node["backendNodeId"] != input => {
                    Err("The observed drop target is unavailable".into())
                }
                Transfer::FileInput if !file_input(node).is_some_and(|node| node.id == input) => {
                    Err("The observed control is not an available file input".into())
                }
                _ => issue_ticket(tab_id, current, input, transfer, None),
            }
        });
        done(ticket);
    }));
}

fn issue_ticket(tab_id: i32, current: Page, input: i64, transfer: Transfer, frame: Option<UploadFrame>) -> Result<Json, String> {
    STATE.with_borrow_mut(|state| {
        state.next_upload += 1;
        let token = state.next_upload.to_string();
        let origin = frame.as_ref().map(|frame| frame.origin.as_str()).unwrap_or(current.origin()).to_owned();
        let mut result = json!({"tabId":tab_id,"origin":origin,"uploadTicket":token});
        if let Some(frame) = &frame {
            result["frame"] = json!(frame.view);
        }
        let tab = state
            .tabs
            .get_mut(&tab_id)
            .ok_or("Upload tab is unavailable")?;
        tab.upload.ticket = Some(UploadTicket {
            id: token.clone(),
            page: current,
            input,
            transfer,
            frame,
        });
        Ok(result)
    })
}

pub(super) fn approved_target(
    tab_id: i32,
    args: &Json,
    transfer: Transfer,
) -> Result<(Page, i64), String> {
    let ticket = take_ticket(tab_id, args, transfer)?;
    if ticket.frame.is_some() {
        return Err("Expected an upload ticket for the main document".into());
    }
    Ok((ticket.page, ticket.input))
}

fn take_ticket(tab_id: i32, args: &Json, transfer: Transfer) -> Result<UploadTicket, String> {
    let token = args["uploadTicket"]
        .as_str()
        .ok_or("Upload requires a Host-bound file input approval")?;
    let ticket = STATE
        .with_borrow_mut(|state| {
            let tab = state.tabs.get_mut(&tab_id)?;
            if tab
                .upload
                .ticket
                .as_ref()
                .is_none_or(|ticket| ticket.id != token || ticket.transfer != transfer)
            {
                return None;
            }
            tab.upload.ticket.take()
        })
        .ok_or("The file input approval expired")?;
    let current = page(tab_id)?;
    let origin = ticket.frame.as_ref().map(|frame| frame.origin.as_str()).unwrap_or(current.origin());
    let frame = ticket.frame.as_ref().map(|frame| frame.view);
    if tab_argument(args) != Some(tab_id)
        || args["index"] != ticket.input
        || args["expectedOrigin"] != origin
        || args["frame"] != json!(frame)
        || current != ticket.page
    {
        return Err("The approved upload tab, document, or file input changed".into());
    }
    Ok(ticket)
}

pub(super) fn absolute_path(path: &Json) -> Result<&str, String> {
    path.as_str()
        .filter(|path| !path.contains('\0') && Path::new(path).is_absolute())
        .ok_or_else(|| "Upload file path must be absolute".into())
}

pub(super) fn in_main_world(tab_id: i32, send_context: Box<dyn FnOnce(Result<i64, String>)>) {
    in_main_isolated_world(tab_id, "Hydra browser controls", send_context);
}

pub(super) fn in_main_isolated_world(tab_id: i32, world: &'static str, send_context: Box<dyn FnOnce(Result<i64, String>)>) {
    let unavailable = || "The main document frame is unavailable".to_owned();
    cdp(
        tab_id,
        "Page.getFrameTree",
        json!({}),
        Box::new(move |result| {
            let Some(frame_id) = result.ok().and_then(|value| {
                value["frameTree"]["frame"]["id"]
                    .as_str()
                    .map(str::to_owned)
            }) else {
                send_context(Err(unavailable()));
                return;
            };
            cdp(
                tab_id,
                "Page.createIsolatedWorld",
                json!({"frameId":frame_id,"worldName":world}),
                Box::new(move |result| {
                    let context = result
                        .ok()
                        .and_then(|value| value["executionContextId"].as_i64())
                        .ok_or_else(unavailable);
                    send_context(context);
                }),
            );
        }),
    );
}

pub(super) fn select(tab_id: i32, args: &Json, done: Reply) {
    let prepared = take_ticket(tab_id, args, Transfer::FileInput).and_then(|ticket| {
        absolute_path(&args["filePath"]).map(|path| (ticket, path.to_owned()))
    });
    let (ticket, path) = match prepared {
        Ok(request) => request,
        Err(error) => {
            done(Err(error));
            return;
        }
    };
    let UploadTicket { page: approved, input, frame, .. } = ticket;
    if let Some(frame) = frame {
        let document = match frame::view(tab_id, frame.view) {
            Ok(document) if document.origin() == frame.origin => document,
            _ => { done(Err(INPUT_CHANGED.into())); return; }
        };
        let selected = document.clone();
        resolve_frame_input(tab_id, approved, document, input, Box::new(move |reply| match reply {
            Ok(object) => selected.select_file(object, path, selected_file(input, done)),
            Err(_) => done(Err(INPUT_CHANGED.into())),
        }));
        return;
    }
    in_main_world(
        tab_id,
        Box::new(move |context| match context {
            Ok(context) => check_input(tab_id, approved, input, path, context, done),
            Err(error) => done(Err(error)),
        }),
    );
}

fn resolve_frame_input(tab_id: i32, expected: Page, document: Rc<frame::Document>, input: i64, done: FrameInputReply) {
    let pinned = document.clone();
    document.confirm(Box::new(move |confirmed| {
        if let Err(error) = confirmed {
            done(Err(error));
            return;
        }
        let target = pinned.clone();
        pinned.resolve_node(input, Box::new(move |resolved| {
            let object = match resolved {
                Ok(object) => object,
                Err(error) => { done(Err(error)); return; }
            };
            let check = json!({"objectId":object.id(),"functionDeclaration":CHECK_FILE_INPUT,
                "arguments":[{"value":target.url()},{"value":target.origin()}],"returnByValue":true});
            target.call(check, Box::new(move |reply| done(reply.and_then(|value| {
                if page(tab_id).as_ref() != Ok(&expected) {
                    return Err(INPUT_CHANGED.into());
                }
                if value["result"]["value"] != true {
                    return Err("The observed control is not an available file input".into());
                }
                Ok(object)
            }))));
        }));
    }));
}

fn selected_file(input: i64, done: Reply) -> Reply {
    Box::new(move |result| done(result.map(|_| json!({"success":true,"message":format!("Selected the approved file through input [{input}].")}))))
}

fn check_input(tab_id: i32, approved: Page, input: i64, path: String, context: i64, done: Reply) {
    let resolve = json!({"backendNodeId":input,"executionContextId":context,"objectGroup":"hydra-file-input"});
    cdp(
        tab_id,
        "DOM.resolveNode",
        resolve,
        Box::new(move |result| {
            let Some(object) = result
                .ok()
                .and_then(|value| value["object"]["objectId"].as_str().map(str::to_owned))
            else {
                done(Err("The approved file input was replaced".into()));
                return;
            };
            cdp(
                tab_id,
                "Runtime.callFunctionOn",
                json!({"objectId":object,"functionDeclaration":CHECK_FILE_INPUT,
                    "arguments":[{"value":approved.url()},{"value":approved.origin()}],"returnByValue":true}),
                Box::new(move |valid| {
                    if !valid.is_ok_and(|result| result["result"]["value"] == true)
                        || page(tab_id).as_ref() != Ok(&approved)
                    {
                        cdp(
                            tab_id,
                            "Runtime.releaseObject",
                            json!({"objectId":object}),
                            Box::new(|_| {}),
                        );
                        done(Err(INPUT_CHANGED.into()));
                        return;
                    }
                    cdp(
                        tab_id,
                        "DOM.setFileInputFiles",
                        json!({"files":[path],"objectId":object}),
                        Box::new(move |result| {
                            cdp(
                                tab_id,
                                "Runtime.releaseObject",
                                json!({"objectId":object}),
                                Box::new(|_| {}),
                            );
                            selected_file(input, done)(result);
                        }),
                    );
                }),
            );
        }),
    );
}

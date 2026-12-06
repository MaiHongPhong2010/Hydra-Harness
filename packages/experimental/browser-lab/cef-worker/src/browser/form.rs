//! Applies structured form requests in the assigned tab.

use super::{
    Json, Reply,
    frame::{self, Document, RemoteObject, Target},
    get_tree, json, upload,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    rc::Rc,
};

const MAX_FIELDS: usize = 16;
const MAX_OPTION_LABELS: usize = 32;
const MAX_VALUE_BYTES: usize = 8192;
const FORM_ACTION: &str = include_str!("form.js");

struct Field {
    target: Target,
    value: Json,
}

#[derive(Clone, Copy)]
enum Mode {
    Text,
    Select,
    Automatic,
    Scoped,
}

impl Mode {
    fn name(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Select => "select",
            Self::Automatic => "automatic",
            Self::Scoped => "scoped",
        }
    }
}

pub(super) fn run(tab: i32, method: &str, args: &Json, done: Reply) {
    let (mode, rows) = match method {
        "input_text" => (Mode::Text, Ok(std::slice::from_ref(args))),
        "select_option" => (Mode::Select, Ok(std::slice::from_ref(args))),
        _ => (Mode::Automatic, rows(args)),
    };
    let fields = rows.and_then(|rows| {
        rows.iter()
            .map(|row| {
                Ok(Field {
                    target: Target::parse(tab, row)?,
                    value: value(row, "text")?,
                })
            })
            .collect()
    });
    start(tab, None, mode, fields, done);
}

pub(super) fn scoped(tab: i32, args: &Json, done: Reply) {
    let fields = rows(args).and_then(|rows| {
        rows.iter()
            .map(|row| {
                let node = row["node"]
                    .as_i64()
                    .filter(|index| *index > 0)
                    .ok_or("Expected an observed field reference")?;
                Ok(Field {
                    target: Target::Observed(node),
                    value: scoped_value(row)?,
                })
            })
            .collect()
    });
    let frame = &args["frame"];
    let document = if frame.is_null() {
        None
    } else {
        match frame
            .as_u64()
            .ok_or_else(|| "Expected an observed iframe ID".to_owned())
            .and_then(|id| frame::view(tab, id))
        {
            Ok(document) => Some(document),
            Err(error) => {
                done(Err(error));
                return;
            }
        }
    };
    start(tab, document, Mode::Scoped, fields, done);
}

fn rows(args: &Json) -> Result<&[Json], String> {
    args["fields"]
        .as_array()
        .map(Vec::as_slice)
        .filter(|items| (1..=MAX_FIELDS).contains(&items.len()))
        .ok_or_else(|| format!("Expected 1 to {MAX_FIELDS} browser fields"))
}

fn value(row: &Json, key: &str) -> Result<Json, String> {
    row[key]
        .as_str()
        .filter(|value| value.len() <= MAX_VALUE_BYTES)
        .map(|value| json!(value))
        .ok_or_else(|| "Expected a bounded string for the browser field".into())
}

fn scoped_value(row: &Json) -> Result<Json, String> {
    match (row.get("value"), row.get("optionLabels")) {
        (Some(_), None) => value(row, "value"),
        (None, Some(labels)) => {
            let items = labels
                .as_array()
                .filter(|items| items.len() <= MAX_OPTION_LABELS)
                .ok_or("Expected at most 32 browser option labels")?;
            let mut unique = BTreeSet::new();
            let mut bytes = 0;
            for item in items {
                let label = item
                    .as_str()
                    .ok_or("Expected a string for each browser option label")?;
                bytes += label.len();
                if bytes > MAX_VALUE_BYTES || !unique.insert(label) {
                    return Err(
                        "Expected distinct browser option labels within the field size limit"
                            .into(),
                    );
                }
            }
            Ok(labels.clone())
        }
        _ => Err("Each browser field needs either value or optionLabels".into()),
    }
}

struct Fill {
    tab: i32,
    page: upload::Page,
    main: Rc<Document>,
    frames: BTreeMap<Vec<String>, Rc<Document>>,
    mode: Mode,
    fields: std::vec::IntoIter<Field>,
    completed: usize,
    done: Reply,
}

fn start(
    tab: i32,
    frame: Option<Rc<Document>>,
    mode: Mode,
    fields: Result<Vec<Field>, String>,
    done: Reply,
) {
    let prepared = fields.and_then(|fields| {
        let page = upload::page(tab).map_err(|_| "The assigned form page is unavailable")?;
        for field in &fields {
            if let Target::Observed(index) = field.target
                && !matches!(mode, Mode::Scoped)
            {
                upload::observed_controls(tab, &[index])
                    .map_err(|_| "Observe the field on the current page first")?;
            }
            if let Target::Framed { view, node } = field.target {
                frame::view_for_ref(tab, view, node)?;
            }
        }
        Ok((page, fields))
    });
    let (page, fields) = match prepared {
        Ok(value) => value,
        Err(error) => {
            done(Err(error));
            return;
        }
    };
    let owner = page.clone();
    let ready = move |main: Result<Rc<Document>, String>| match main {
        Ok(main) => Fill {
            tab,
            main,
            page,
            frames: BTreeMap::new(),
            mode,
            fields: fields.into_iter(),
            completed: 0,
            done,
        }
        .next(),
        Err(error) => done(Err(error)),
    };
    if let Some(frame) = frame {
        ready(Ok(frame));
    } else {
        frame::main_document(tab, owner, Box::new(ready));
    }
}

impl Fill {
    fn current(&self) -> bool {
        upload::page(self.tab).is_ok_and(|page| page == self.page)
    }

    fn fail(self, error: impl AsRef<str>) {
        let message = if self.completed == 0 {
            error.as_ref().to_owned()
        } else {
            format!(
                "Filled {} before stopping: {}",
                field_count(self.completed),
                error.as_ref()
            )
        };
        (self.done)(Ok(json!({"success":false, "message":message})));
    }

    fn next(mut self) {
        let Some(Field { target, value }) = self.fields.next() else {
            let count = field_count(self.completed);
            (self.done)(Ok(
                json!({"success":true, "message":format!("Filled {count}.") }),
            ));
            return;
        };
        if !self.current() {
            self.fail("The assigned form page changed");
            return;
        }
        match target {
            Target::Observed(id) => {
                let page = self.main.clone();
                self.resolve(page, id, value, None);
            }
            Target::Framed { view, node } => match frame::view_for_ref(self.tab, view, node) {
                Ok(page) => {
                    let selected = page.clone();
                    page.confirm(Box::new(move |result| match result {
                        Ok(_) => self.resolve(selected, node, value, None),
                        Err(error) => self.fail(error),
                    }));
                }
                Err(error) => self.fail(error),
            },
            Target::Css { frames, selector } => self.locate(frames, selector, value),
            Target::Name(name) => get_tree(
                self.tab,
                Box::new(
                    move |result| match result.and_then(|tree| field_id(&tree, &name)) {
                        Ok(Some(id)) => {
                            let page = self.main.clone();
                            self.resolve(page, id, value, Some(name));
                        }
                        Ok(None) => {
                            let main = self.main.clone();
                            self.apply(main, None, value, Some(name), None);
                        }
                        Err(error) => self.fail(error),
                    },
                ),
            ),
        }
    }

    fn locate(self, path: Vec<String>, selector: String, value: Json) {
        let mut matched = self.main.clone();
        let mut depth = 0;
        for (index, _) in path.iter().enumerate() {
            let Some(document) = self.frames.get(&path[..=index]) else {
                break;
            };
            matched = document.clone();
            depth = index + 1;
        }
        if depth == path.len() {
            self.apply(matched, None, value, None, Some(selector));
            return;
        }
        let next = path[depth].clone();
        matched.child(
            &next,
            Box::new(move |result| {
                let mut fill = self;
                match result {
                    Ok(document) => {
                        fill.frames.insert(path[..=depth].to_vec(), document);
                        fill.locate(path, selector, value);
                    }
                    Err(error) => fill.fail(error),
                }
            }),
        );
    }

    fn resolve(self, page: Rc<Document>, id: i64, value: Json, name: Option<String>) {
        if !self.current() {
            self.fail("The assigned form page changed");
            return;
        }
        page.clone().resolve_node(
            id,
            Box::new(move |result| match result {
                Ok(object) => {
                    self.apply(page, Some(object), value, name, None);
                }
                Err(error) => self.fail(error),
            }),
        );
    }

    fn apply(
        self,
        document: Rc<Document>,
        object: Option<RemoteObject>,
        value: Json,
        name: Option<String>,
        selector: Option<String>,
    ) {
        if !self.current() {
            self.fail("The assigned form page changed");
            return;
        }
        let mut args = json!({"returnByValue":true,
            "arguments":[{"value":self.mode.name()}, {"value":value}, {"value":name}, {"value":selector}, {"value":document.url()}]});
        if let Some(object) = &object {
            args["objectId"] = json!(object.id());
        }
        let selected = document.clone();
        let receive: Reply = Box::new(move |result| {
            drop(document);
            drop(object);
            let mut fill = self;
            match result {
                Ok(reply) if reply["dialogOpen"] == true => (fill.done)(Ok(reply)),
                Ok(reply) if reply["result"]["subtype"] == "null" => {
                    fill.completed += 1;
                    fill.next();
                }
                Ok(reply) => fill.fail(
                    reply["result"]["value"]
                        .as_str()
                        .unwrap_or("CEF could not apply the browser field"),
                ),
                Err(error) => fill.fail(error),
            }
        });
        if let Some(selector) = selector {
            selected.call_selector(&selector, FORM_ACTION, args, receive);
        } else {
            args["functionDeclaration"] = json!(FORM_ACTION);
            selected.call(args, receive);
        }
    }
}

fn field_count(count: usize) -> String {
    let noun = if count == 1 { "field" } else { "fields" };
    format!("{count} browser {noun}")
}

fn field_id(tree: &Json, name: &str) -> Result<Option<i64>, String> {
    let nodes = tree["nodes"]
        .as_array()
        .ok_or("CEF returned no accessibility tree")?;
    let matches = nodes
        .iter()
        .filter(|node| {
            node["name"]["value"] == name
                && node["ignored"] != true
                && matches!(
                    node["role"]["value"].as_str(),
                    Some(
                        "textbox"
                            | "searchbox"
                            | "spinbutton"
                            | "combobox"
                            | "checkbox"
                            | "radio"
                            | "listbox"
                            | "slider"
                            | "Date"
                            | "DateTime"
                            | "InputTime"
                            | "ColorWell"
                    )
                )
        })
        .filter_map(|node| node["backendDOMNodeId"].as_i64())
        .collect::<std::collections::BTreeSet<_>>();
    if matches.len() > 1 {
        return Err("Browser field name is ambiguous".into());
    }
    Ok(matches.first().copied())
}

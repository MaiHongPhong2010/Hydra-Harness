//! Validated arguments for the remaining CEF Browser tools and aliases.

use super::{text, Tool};
use serde_json::{json, Map, Value};

pub(super) fn schema(tool: Tool, tab: &Value, target: &Value) -> Option<Value> {
    let filename =
        json!({"type":"string","description":"Plain filename for private Browser output."});
    let index = json!({"type":"integer","minimum":1});
    let number = json!({"type":"number","minimum":0});
    let (description, properties, required) = match tool {
        Tool::Wait => ("Wait one through ten whole seconds and observe the page.", json!({"seconds":{"type":"integer","minimum":1,"maximum":10},"tab_id":tab}), &["seconds"][..]),
        Tool::PressKey => ("Send a key or keyboard chord to the focused page control.", json!({"key":{"type":"string"},"tab_id":tab}), &["key"][..]),
        Tool::NavigateBack => ("Go back in the controlled tab's history and observe the page.", json!({"tab_id":tab}), &[][..]),
        Tool::ClickAt => ("Click visible CSS-pixel coordinates from a fresh viewport screenshot.", json!({"x":number,"y":number,"button":{"type":"string","enum":["left","middle","right"]},"click_count":{"type":"integer","minimum":1,"maximum":3},"tab_id":tab}), &["x","y"][..]),
        Tool::Drag => ("Drag between two observed controls in the same document.", json!({"start_index":index,"end_index":index,"tab_id":tab}), &["start_index","end_index"][..]),
        Tool::Resize => ("Resize the controlled viewport in CSS pixels.", json!({"width":{"type":"integer","minimum":1,"maximum":8192},"height":{"type":"integer","minimum":1,"maximum":8192},"tab_id":tab}), &["width","height"][..]),
        Tool::ScrollHorizontally => ("Scroll the page or an observed element horizontally.", json!({"right":{"type":"boolean"},"pixels":{"type":"number","exclusiveMinimum":0},"index":index,"tab_id":tab}), &["right","pixels"][..]),
        Tool::SelectText => {
            let mut properties = target.clone();
            for key in ["start_x","start_y","end_x","end_y"] { properties[key] = number.clone(); }
            ("Select a control's text or a range between four viewport coordinates.", properties, &[][..])
        }
        Tool::Drop => ("Drop local files or MIME-typed text onto an observed control. File drops require Uploads approval.", json!({"index":index,"paths":{"type":"array","items":{"type":"string"}},"data":{"type":"object","additionalProperties":{"type":"string"}},"tab_id":tab}), &["index"][..]),
        Tool::FileUpload | Tool::UploadFile => ("Select a local file through an observed file input. Uploads approval is required. Submit separately.", json!({"index":index,"path":{"type":"string"},"tab_id":tab}), &["index","path"][..]),
        Tool::HistorySearch => ("Search Browser history with the user's history access permission. Returns up to twenty pages.", json!({"query":{"type":"string","minLength":1,"maxLength":256}}), &["query"][..]),
        Tool::ConsoleMessages => ("Read bounded retained console messages at the chosen minimum severity.", json!({"filename":filename,"level":{"type":"string","enum":["error","warning","info","debug"]},"tab_id":tab}), &[][..]),
        Tool::NetworkRequests => ("List retained network requests with stable indexes for browser_network_request.", json!({"filename":filename,"filter":{"type":"string"},"static":{"type":"boolean"},"tab_id":tab}), &[][..]),
        Tool::NetworkRequest => ("Read retained request or response headers or body. Browser storage may have expired the body.", json!({"filename":filename,"index":index,"part":{"type":"string","enum":["request-headers","request-body","response-headers","response-body"]},"tab_id":tab}), &["index"][..]),
        Tool::PageAgentRun => ("Start CEF PageAgent only when explicitly requested. Uses the owning session's selected model.", json!({"task":{"type":"string"},"tab_id":tab}), &["task"][..]),
        Tool::PageAgentStatus => ("Read the assigned CEF PageAgent task's status and latest result.", json!({"tab_id":tab}), &[][..]),
        Tool::PageAgentStop => ("Stop the assigned CEF PageAgent task and release its control.", json!({"tab_id":tab}), &[][..]),
        _ => return None,
    };
    Some(
        json!({"name":tool.name(),"description":description,"parameters":{"type":"object","properties":properties,"required":required}}),
    )
}

pub(super) fn prepare(
    tool: Tool,
    fields: &Map<String, Value>,
    args: &mut Map<String, Value>,
) -> Result<&'static str, String> {
    if matches!(
        tool,
        Tool::ConsoleMessages | Tool::NetworkRequests | Tool::NetworkRequest
    ) {
        if let Some(filename) = fields.get("filename") {
            let filename = filename
                .as_str()
                .filter(|name| name.len() <= 200 && super::super::attachments::is_file_name(name))
                .ok_or("Choose a plain Browser output filename")?;
            args.insert("filename".into(), json!(filename));
        }
    }
    Ok(match tool {
        Tool::Wait => {
            args.insert("seconds".into(), integer(fields, "seconds", 1, 10)?.into());
            "wait"
        }
        Tool::PressKey => {
            args.insert("key".into(), json!(text(fields, "key", 64)?));
            "press"
        }
        Tool::NavigateBack => "back",
        Tool::ClickAt => {
            for key in ["x", "y"] {
                args.insert(key.into(), number(fields, key, false)?.into());
            }
            if fields.contains_key("button") {
                args.insert(
                    "button".into(),
                    choice(fields, "button", &["left", "middle", "right"])?,
                );
            }
            if fields.contains_key("click_count") {
                args.insert(
                    "clickCount".into(),
                    integer(fields, "click_count", 1, 3)?.into(),
                );
            }
            "click_at"
        }
        Tool::Drag => {
            for (model, wire) in [("start_index", "startIndex"), ("end_index", "endIndex")] {
                args.insert(
                    wire.into(),
                    integer(fields, model, 1, u32::MAX as u64)?.into(),
                );
            }
            "drag_element"
        }
        Tool::Resize => {
            for key in ["width", "height"] {
                args.insert(key.into(), integer(fields, key, 1, 8192)?.into());
            }
            "resize"
        }
        Tool::ScrollHorizontally => {
            args.insert(
                "right".into(),
                fields
                    .get("right")
                    .and_then(Value::as_bool)
                    .ok_or("Choose a horizontal scroll direction")?
                    .into(),
            );
            args.insert("pixels".into(), number(fields, "pixels", true)?.into());
            if fields.contains_key("index") {
                args.insert(
                    "index".into(),
                    integer(fields, "index", 1, u32::MAX as u64)?.into(),
                );
            }
            "scroll_horizontally"
        }
        Tool::SelectText => {
            if ["start_x", "start_y", "end_x", "end_y"]
                .iter()
                .any(|key| fields.contains_key(*key))
            {
                if ["index", "name", "target"]
                    .iter()
                    .any(|key| fields.contains_key(*key))
                {
                    return Err("Choose a control or coordinate range, not both".into());
                }
                for (model, wire) in [
                    ("start_x", "startX"),
                    ("start_y", "startY"),
                    ("end_x", "endX"),
                    ("end_y", "endY"),
                ] {
                    args.insert(wire.into(), number(fields, model, false)?.into());
                }
            } else {
                args.extend(super::super::element(fields)?);
            }
            "select_text"
        }
        Tool::FileUpload | Tool::UploadFile => {
            args.insert(
                "index".into(),
                integer(fields, "index", 1, u32::MAX as u64)?.into(),
            );
            args.insert(
                "filePath".into(),
                json!(file_path(
                    fields.get("path").ok_or("Choose an upload path")?
                )?),
            );
            "upload_file"
        }
        Tool::Drop => {
            args.insert(
                "index".into(),
                integer(fields, "index", 1, u32::MAX as u64)?.into(),
            );
            let paths = match fields.get("paths") {
                None => vec![],
                Some(value) => value
                    .as_array()
                    .ok_or("Drop paths must be a list")?
                    .iter()
                    .map(file_path)
                    .collect::<Result<Vec<_>, _>>()?,
            };
            let data = match fields.get("data") {
                None => Map::new(),
                Some(value) => value
                    .as_object()
                    .ok_or("Drop data must map MIME types to text")?
                    .clone(),
            };
            if data
                .iter()
                .any(|(mime, value)| !mime.contains('/') || !value.is_string())
                || serde_json::to_vec(&data)
                    .map_err(|_| "Invalid MIME drop data")?
                    .len()
                    > 64 * 1024
            {
                return Err("MIME drop data must contain at most 64 KiB of typed text".into());
            }
            if paths.is_empty() && data.is_empty() {
                return Err("Provide paths or MIME-typed data".into());
            }
            args.insert("filePaths".into(), json!(paths));
            args.insert("data".into(), Value::Object(data));
            "drop"
        }
        Tool::HistorySearch => {
            let query = fields
                .get("query")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|query| !query.is_empty() && query.chars().count() <= 256)
                .ok_or("History query must contain one to 256 characters")?;
            args.insert("query".into(), json!(query));
            "search_browser_history"
        }
        Tool::ConsoleMessages => {
            args.insert(
                "level".into(),
                if fields.contains_key("level") {
                    choice(fields, "level", &["error", "warning", "info", "debug"])?
                } else {
                    json!("error")
                },
            );
            "console_messages"
        }
        Tool::NetworkRequests => {
            let include = match fields.get("static") {
                None => false,
                Some(value) => value.as_bool().ok_or("Network static must be a boolean")?,
            };
            args.insert("includeStatic".into(), include.into());
            if fields.contains_key("filter") {
                args.insert("filter".into(), json!(text(fields, "filter", 2048)?));
            }
            "network_requests"
        }
        Tool::NetworkRequest => {
            args.insert(
                "index".into(),
                integer(fields, "index", 1, u32::MAX as u64)?.into(),
            );
            if fields.contains_key("part") {
                args.insert(
                    "part".into(),
                    choice(
                        fields,
                        "part",
                        &[
                            "request-headers",
                            "request-body",
                            "response-headers",
                            "response-body",
                        ],
                    )?,
                );
            }
            "network_request"
        }
        Tool::PageAgentRun => {
            let task = fields
                .get("task")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|task| !task.is_empty() && task.chars().count() <= 4096)
                .ok_or("PageAgent task must contain one to 4096 characters")?;
            args.insert("task".into(), json!(task));
            "page_agent_run"
        }
        Tool::PageAgentStatus => "page_agent_status",
        Tool::PageAgentStop => "page_agent_stop",
        _ => unreachable!("only remaining CEF tools use this parser"),
    })
}

fn integer(fields: &Map<String, Value>, key: &str, min: u64, max: u64) -> Result<u64, String> {
    fields
        .get(key)
        .and_then(Value::as_u64)
        .filter(|n| (min..=max).contains(n))
        .ok_or_else(|| format!("{key} must be an integer from {min} through {max}"))
}
fn number(fields: &Map<String, Value>, key: &str, positive: bool) -> Result<f64, String> {
    fields
        .get(key)
        .and_then(Value::as_f64)
        .filter(|n| n.is_finite() && if positive { *n > 0.0 } else { *n >= 0.0 })
        .ok_or_else(|| {
            format!(
                "{key} must be a finite {}number",
                if positive {
                    "positive "
                } else {
                    "non-negative "
                }
            )
        })
}
fn choice(fields: &Map<String, Value>, key: &str, choices: &[&str]) -> Result<Value, String> {
    let value = fields
        .get(key)
        .and_then(Value::as_str)
        .filter(|value| choices.contains(value))
        .ok_or_else(|| format!("Invalid {key}"))?;
    Ok(json!(value))
}
fn file_path(value: &Value) -> Result<&str, String> {
    let path = value
        .as_str()
        .filter(|path| {
            !path.is_empty() && !path.contains('\0') && std::path::Path::new(path).is_absolute()
        })
        .ok_or("Choose an absolute file path")?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn remaining_cef_tools_translate_wire_arguments() {
        for (tool, input, method, expected) in [
            (
                Tool::Wait,
                json!({"seconds":1}),
                "wait",
                json!({"seconds":1}),
            ),
            (
                Tool::PressKey,
                json!({"key":"Enter"}),
                "press",
                json!({"key":"Enter"}),
            ),
            (Tool::NavigateBack, json!({}), "back", json!({})),
            (
                Tool::ClickAt,
                json!({"x":0,"y":1,"click_count":2}),
                "click_at",
                json!({"x":0.0,"y":1.0,"clickCount":2}),
            ),
            (
                Tool::Drag,
                json!({"start_index":2,"end_index":3}),
                "drag_element",
                json!({"startIndex":2,"endIndex":3}),
            ),
            (
                Tool::Resize,
                json!({"width":1,"height":8192}),
                "resize",
                json!({"width":1,"height":8192}),
            ),
            (
                Tool::ScrollHorizontally,
                json!({"right":false,"pixels":2}),
                "scroll_horizontally",
                json!({"right":false,"pixels":2.0}),
            ),
            (
                Tool::SelectText,
                json!({"index":2}),
                "select_text",
                json!({"index":2}),
            ),
            (
                Tool::HistorySearch,
                json!({"query":" page "}),
                "search_browser_history",
                json!({"query":"page"}),
            ),
            (
                Tool::ConsoleMessages,
                json!({}),
                "console_messages",
                json!({"level":"error"}),
            ),
            (
                Tool::NetworkRequests,
                json!({"static":false}),
                "network_requests",
                json!({"includeStatic":false}),
            ),
            (
                Tool::NetworkRequest,
                json!({"index":1,"part":"response-body"}),
                "network_request",
                json!({"index":1,"part":"response-body"}),
            ),
            (
                Tool::PageAgentRun,
                json!({"task":"Read"}),
                "page_agent_run",
                json!({"task":"Read"}),
            ),
            (
                Tool::PageAgentStatus,
                json!({}),
                "page_agent_status",
                json!({}),
            ),
            (Tool::PageAgentStop, json!({}), "page_agent_stop", json!({})),
            (
                Tool::Drop,
                json!({"index":2,"data":{"text/plain":"hello"}}),
                "drop",
                json!({"index":2,"filePaths":[],"data":{"text/plain":"hello"}}),
            ),
        ] {
            let action = tool.prepare_for(&input.to_string(), true).unwrap();
            assert_eq!(action.method, Some(method));
            assert_eq!(action.args, expected);
        }
    }
    #[test]
    fn invalid_model_data_fails_before_dispatch() {
        for (tool, input) in [
            (Tool::Wait, json!({"seconds":0})),
            (Tool::Wait, json!({"seconds":1.5})),
            (Tool::ClickAt, json!({"x":-1,"y":0})),
            (Tool::ClickAt, json!({"x":0,"y":0,"button":"other"})),
            (Tool::Drag, json!({"start_index":1,"end_index":0})),
            (Tool::Resize, json!({"width":8193,"height":1})),
            (Tool::ScrollHorizontally, json!({"right":true,"pixels":0})),
            (Tool::SelectText, json!({"start_x":0,"start_y":0,"end_x":1})),
            (Tool::Drop, json!({"index":1})),
            (Tool::Drop, json!({"index":1,"data":{"invalid":"text"}})),
            (Tool::UploadFile, json!({"index":1,"path":"relative.txt"})),
            (Tool::FileUpload, json!({"index":1,"path":""})),
            (Tool::HistorySearch, json!({"query":" "})),
            (Tool::ConsoleMessages, json!({"level":"fatal"})),
            (Tool::NetworkRequest, json!({"index":0})),
            (Tool::NetworkRequests, json!({"static":"yes"})),
            (Tool::NetworkRequest, json!({"index":1,"part":"cookies"})),
            (Tool::PageAgentRun, json!({"task":"a".repeat(4097)})),
        ] {
            assert!(
                tool.prepare_for(&input.to_string(), true).is_err(),
                "{} {input}",
                tool.name()
            );
        }
    }
    #[test]
    fn upload_aliases_require_absolute_paths_without_opening_files() {
        let path = std::env::current_dir()
            .unwrap()
            .join("not-created-fixture.txt");
        for tool in [Tool::UploadFile, Tool::FileUpload] {
            let action = tool
                .prepare_for(&json!({"index":1,"path":path}).to_string(), true)
                .unwrap();
            assert_eq!(action.method, Some("upload_file"));
            assert_eq!(action.args["filePath"], json!(path));
        }
    }
}

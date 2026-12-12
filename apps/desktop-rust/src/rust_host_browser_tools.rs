//! CEF tool arguments and schemas for the native Browser consumer.

#[path = "rust_host_browser_tools_extra.rs"]
mod extra;

use super::{element, input_text, Tool};
use serde_json::{json, Map, Value};

pub(super) fn schema(tool: Tool, tab: &Value, target: &Value) -> Option<Value> {
    let (description, properties, required) = match tool {
        Tool::WaitFor => (
            "Wait up to ten seconds for text to appear or disappear, or wait for the specified time.",
            json!({"time":{"type":"number","exclusiveMinimum":0,"maximum":10},
                "text":{"type":"string"},"text_gone":{"type":"string"},"tab_id":tab}),
            &[][..],
        ),
        Tool::Find => (
            "Find accessible text or a regular expression and return matching observed references. Supply exactly one of text, query or regex.",
            json!({"text":{"type":"string"},"query":{"type":"string","description":"Alias for text."},"regex":{"type":"string","description":"Regular expression, optionally /pattern/i."},"tab_id":tab}),
            &[][..],
        ),
        Tool::Press => (
            "Send a key or keyboard chord to the focused page control, such as Enter, Tab, Escape or Control+A.",
            json!({"key":{"type":"string","maxLength":64},"tab_id":tab}),
            &["key"][..],
        ),
        Tool::SelectOption => {
            let mut properties = target.clone();
            properties["text"] = json!({"type":"string","description":"Visible option label."});
            (
                "Choose a dropdown option by its visible label and the control's index, name or selector.",
                properties,
                &["text"][..],
            )
        }
        Tool::Hover => (
            "Move the Browser pointer over an observed control by index, name or selector.",
            target.clone(),
            &[][..],
        ),
        Tool::HandleDialog => (
            "Accept or dismiss the current JavaScript alert, confirm or prompt dialog.",
            json!({"accept":{"type":"boolean"},"promptText":{"type":"string"},"tab_id":tab}),
            &["accept"][..],
        ),
        Tool::Back => (
            "Go back in the controlled tab's navigation history and observe the page.",
            json!({"tab_id":tab}),
            &[][..],
        ),
        Tool::Forward => (
            "Go forward in the controlled tab's navigation history and observe the page.",
            json!({"tab_id":tab}),
            &[][..],
        ),
        _ => return extra::schema(tool, tab, target),
    };
    Some(
        json!({"name":tool.name(),"description":description,"parameters":{
            "type":"object","properties":properties,"required":required,
        }}),
    )
}

pub(super) fn prepare(
    tool: Tool,
    fields: &Map<String, Value>,
    args: &mut Map<String, Value>,
) -> Result<&'static str, String> {
    Ok(match tool {
        Tool::WaitFor => {
            if !["time", "text", "text_gone"]
                .iter()
                .any(|key| fields.contains_key(*key))
            {
                return Err("Provide time, text or text_gone".into());
            }
            let seconds = match fields.get("time") {
                None => 10.0,
                Some(value) => value
                    .as_f64()
                    .filter(|n| n.is_finite() && *n > 0.0 && *n <= 10.0)
                    .ok_or("Wait time must be greater than zero and at most ten seconds")?,
            };
            args.insert("seconds".into(), json!(seconds));
            for (input, output) in [("text", "text"), ("text_gone", "textGone")] {
                if fields.contains_key(input) {
                    args.insert(output.into(), json!(text(fields, input, 16_000)?));
                }
            }
            "wait_for"
        }
        Tool::Find => {
            let keys: Vec<_> = ["text", "query", "regex"]
                .into_iter()
                .filter(|key| fields.contains_key(*key))
                .collect();
            if keys.len() != 1 {
                return Err("Provide exactly one of text, query or regex".into());
            }
            args.insert(
                if keys[0] == "regex" { "regex" } else { "text" }.into(),
                json!(text(fields, keys[0], 2_048)?),
            );
            "find_element"
        }
        Tool::Press => {
            args.insert("key".into(), json!(text(fields, "key", 64)?));
            "press"
        }
        Tool::SelectOption => {
            args.extend(element(fields)?);
            args.insert("text".into(), input_text(fields)?);
            "select_option"
        }
        Tool::Hover => {
            args.extend(element(fields)?);
            "hover_element"
        }
        Tool::HandleDialog => {
            args.insert(
                "accept".into(),
                fields
                    .get("accept")
                    .and_then(Value::as_bool)
                    .ok_or("Choose whether to accept the Browser dialog")?
                    .into(),
            );
            if let Some(value) = fields.get("promptText") {
                let value = value
                    .as_str()
                    .filter(|value| value.encode_utf16().count() <= 2_048)
                    .ok_or("Browser prompt text must contain at most 2048 UTF-16 code units")?;
                args.insert("promptText".into(), json!(value));
            }
            "handle_dialog"
        }
        Tool::Back => "back",
        Tool::Forward => "forward",
        _ => extra::prepare(tool, fields, args)?,
    })
}

pub(super) fn capture(
    fields: &Map<String, Value>,
    cef: bool,
    args: &mut Map<String, Value>,
) -> Result<(), String> {
    if fields
        .keys()
        .any(|key| key != "filename" && !(cef && matches!(key.as_str(), "full_page" | "clip")))
    {
        return Err("Unsupported Browser capture option".into());
    }
    if let Some(value) = fields.get("full_page") {
        args.insert(
            "fullPage".into(),
            value.as_bool().ok_or("full_page must be a boolean")?.into(),
        );
    }
    if let Some(clip) = fields.get("clip") {
        if fields.get("full_page") == Some(&Value::Bool(true))
            || !clip.as_object().is_some_and(|rect| rect.len() == 4)
            || ["x", "y"]
                .iter()
                .any(|&key| clip[key].as_u64().is_none_or(|n| n > u32::MAX as u64))
            || ["width", "height"].iter().any(|&key| {
                !clip[key]
                    .as_u64()
                    .is_some_and(|n| (1..=10_000).contains(&n))
            })
        {
            return Err("Capture one rectangle with nonnegative coordinates and dimensions between 1 and 10000".into());
        }
        args.insert("clip".into(), clip.clone());
    }
    Ok(())
}

pub(super) fn snapshot(fields: &Map<String, Value>, cef: bool) -> Result<Option<Value>, String> {
    let mut options = Map::new();
    for key in ["target", "depth", "boxes"] {
        let Some(value) = fields.get(key) else {
            continue;
        };
        if !cef {
            return Err("Scoped Browser snapshots require the CEF backend".into());
        }
        let value = match key {
            "target" => json!(text(fields, key, 1_024)?),
            "depth" => value
                .as_u64()
                .ok_or("Snapshot depth must be a non-negative integer")?
                .into(),
            "boxes" => value
                .as_bool()
                .ok_or("Snapshot boxes must be a boolean")?
                .into(),
            _ => unreachable!("snapshot options are fixed"),
        };
        options.insert(key.into(), value);
    }
    Ok((!options.is_empty()).then_some(Value::Object(options)))
}

fn text<'a>(fields: &'a Map<String, Value>, key: &str, limit: usize) -> Result<&'a str, String> {
    fields
        .get(key)
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty() && value.len() <= limit)
        .ok_or_else(|| format!("{key} must be non-empty text of at most {limit} bytes"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scoped_capture_rejects_mixed_modes_and_unsupported_backends() {
        for tool in [Tool::Screenshot, Tool::TakeScreenshot] {
            let rect = json!({"x":0,"y":0,"width":512,"height":300});
            let capture = json!({"clip":rect}).to_string();
            assert!(tool.prepare_for(&capture, false).is_err());
            assert_eq!(tool.prepare_for(&capture, true).unwrap().args["clip"], rect);
            assert_eq!(
                tool.prepare_for(r#"{"full_page":true}"#, true)
                    .unwrap()
                    .args["fullPage"],
                true
            );
            for invalid in [
                json!({"clip":rect,"full_page":true}),
                json!({"full_page":"yes"}),
                json!({"clip":{"x":-1,"y":1,"height":2,"width":2}}),
                json!({"clip":{"x":0,"y":0,"height":0,"width":5}}),
            ] {
                assert!(tool.prepare_for(&invalid.to_string(), true).is_err());
            }
        }
    }

    #[test]
    fn core_backend_never_advertises_or_prepares_cef_operations() {
        assert_eq!(Tool::available(false).count(), 15);
        assert_eq!(Tool::available(true).count(), 41);
        for tool in Tool::ALL {
            assert_eq!(tool.schema_for(true)["name"], tool.name());
            if tool.is_cef_only() {
                assert!(tool.prepare_for("{}", false).is_err());
            }
        }
    }

    #[test]
    fn cef_tools_preserve_method_arguments_and_explicit_tab() {
        for (tool, raw, method, expected) in [
            (
                Tool::WaitFor,
                json!({"text_gone":"Loading","tab_id":7}),
                "wait_for",
                json!({"seconds":10.0,"textGone":"Loading","tabId":7}),
            ),
            (
                Tool::Find,
                json!({"query":"Submit","tab_id":7}),
                "find_element",
                json!({"text":"Submit","tabId":7}),
            ),
            (
                Tool::Find,
                json!({"regex":"/^Submit$/i","tab_id":7}),
                "find_element",
                json!({"regex":"/^Submit$/i","tabId":7}),
            ),
            (
                Tool::Press,
                json!({"key":"Control+A"}),
                "press",
                json!({"key":"Control+A"}),
            ),
            (
                Tool::SelectOption,
                json!({"target":"#plan","text":"Premium"}),
                "select_option",
                json!({"target":"#plan","text":"Premium"}),
            ),
            (
                Tool::Hover,
                json!({"index":8}),
                "hover_element",
                json!({"index":8}),
            ),
            (
                Tool::HandleDialog,
                json!({"accept":true,"promptText":""}),
                "handle_dialog",
                json!({"accept":true,"promptText":""}),
            ),
            (Tool::Back, json!({"tab_id":7}), "back", json!({"tabId":7})),
            (Tool::Forward, json!({}), "forward", json!({})),
        ] {
            let action = tool.prepare_for(&raw.to_string(), true).unwrap();
            assert_eq!(action.method, Some(method));
            assert_eq!(action.args, expected);
        }
    }

    #[test]
    fn invalid_model_arguments_are_rejected_before_browser_dispatch() {
        for (tool, raw) in [
            (Tool::WaitFor, json!({})),
            (Tool::WaitFor, json!({"time":0})),
            (Tool::WaitFor, json!({"time":11})),
            (Tool::WaitFor, json!({"text":" "})),
            (Tool::Find, json!({"text":"a","query":"b"})),
            (Tool::Find, json!({"regex":".*","text":"x"})),
            (Tool::Find, json!({"query":"a".repeat(2_049)})),
            (Tool::Press, json!({"key":" "})),
            (Tool::Press, json!({"key":"a".repeat(65)})),
            (Tool::Hover, json!({"index":0})),
            (Tool::SelectOption, json!({"text":"x"})),
            (Tool::HandleDialog, json!({"accept":"true"})),
            (
                Tool::HandleDialog,
                json!({"accept":true,"promptText":"😀".repeat(1_025)}),
            ),
            (Tool::Back, json!({"tab_id":-1})),
        ] {
            assert!(
                tool.prepare_for(&raw.to_string(), true).is_err(),
                "{} {raw}",
                tool.name()
            );
        }
    }

    #[test]
    fn scoped_snapshots_require_cef_and_preserve_zero_depth_and_false_boxes() {
        let raw = json!({"tab_id":7,"target":"#panel","depth":0,"boxes":false}).to_string();
        assert!(Tool::Snapshot.prepare_for(&raw, false).is_err());
        assert!(Tool::Snapshot.schema_for(false)["parameters"]["properties"]
            .get("depth")
            .is_none());
        assert!(Tool::Snapshot.schema_for(true)["parameters"]["properties"]
            .get("depth")
            .is_some());
        let action = Tool::Snapshot.prepare_for(&raw, true).unwrap();
        assert_eq!(
            action.args,
            json!({"tabId":7,"snapshot":{"target":"#panel","depth":0,"boxes":false}})
        );
        for raw in [
            json!({"depth":-1}),
            json!({"depth":1.5}),
            json!({"target":" "}),
            json!({"boxes":"yes"}),
        ] {
            assert!(Tool::Snapshot.prepare_for(&raw.to_string(), true).is_err());
        }
    }
}

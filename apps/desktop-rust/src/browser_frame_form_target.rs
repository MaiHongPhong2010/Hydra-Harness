//! Explicit iframe form selectors and the document identities retained by one call.
use serde_json::Value;

pub(crate) const CHANGED: &str = "The iframe document or control changed. Observe the page again.";

pub(crate) fn object_error(original: String, authority: Result<(), String>, frames: Option<bool>, owner: Option<bool>) -> String {
    if let Err(error) = authority { return error; }
    if frames == Some(false) || owner == Some(false) { CHANGED.into() } else { original }
}

pub(crate) struct Plan {
    pub frames: Vec<String>,
    pub fields: Vec<Value>,
    pub method: &'static str,
    pub batch: bool,
}

const MAX_FRAME_DEPTH: usize = 4;

fn selectors(value: &str, max: usize) -> Result<Vec<&str>, String> {
    let bytes = value.as_bytes();
    let mut quote = None;
    let mut depth = 0usize;
    let mut comment = false;
    let mut parts = Vec::new();
    let mut start = 0;
    let mut index = 0;
    while index < bytes.len() {
        let byte = bytes[index];
        if comment {
            if byte == b'*' && bytes.get(index + 1) == Some(&b'/') { comment = false; index += 1; }
        } else if byte == b'\\' { index += 1; }
        else if let Some(current) = quote { if byte == current { quote = None; } }
        else if matches!(byte, b'\'' | b'"') { quote = Some(byte); }
        else if byte == b'/' && bytes.get(index + 1) == Some(&b'*') { comment = true; index += 1; }
        else if matches!(byte, b'[' | b'(') { depth += 1; }
        else if matches!(byte, b']' | b')') { depth = depth.saturating_sub(1); }
        else if depth == 0 && byte == b'>' && bytes.get(index + 1) == Some(&b'>') {
            if parts.len() + 1 == max { return Err("Iframe targeting allows up to four nested frames".into()); }
            parts.push(value[start..index].trim());
            start = index + 2;
            index += 1;
        }
        index += 1;
    }
    parts.push(value[start..].trim());
    if parts.len() > 1 && (parts.iter().any(|part| part.is_empty()) || value.len() > 8192 || quote.is_some() || comment || depth != 0) {
        return Err("Provide CSS selectors separated by >>".into());
    }
    Ok(parts)
}

pub(crate) fn frame_path(value: &Value) -> Result<Vec<String>, String> {
    let value = value.as_str().filter(|text| !text.trim().is_empty() && text.len() <= 8192)
        .ok_or("Provide one to four iframe CSS selectors separated by >>")?;
    Ok(selectors(value, MAX_FRAME_DEPTH)?.into_iter().map(str::to_owned).collect())
}

fn split(value: &str) -> Result<Option<(Vec<&str>, &str)>, String> {
    let mut frames = selectors(value, MAX_FRAME_DEPTH + 1)?;
    if frames.len() == 1 { return Ok(None); }
    let field = frames.pop().ok_or("Provide a CSS field selector")?;
    if field.strip_prefix('e').is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|byte| byte.is_ascii_digit() || byte == b'f')) {
        return Err("Iframe forms require a CSS field selector, not an observed top-document ref".into());
    }
    Ok(Some((frames, field)))
}

pub(crate) fn prepared_fields(method: &str, args: &Value) -> Option<Plan> {
    let batch = method == "fill_fields";
    let method = match method { "input_text" => "input_text", "fill_field" | "fill_fields" => "fill_field", "select_option" => "select_option", _ => return None };
    let fields = if batch {
        args["fields"].as_array().filter(|fields| !fields.is_empty() && fields.len() <= 32)?.clone()
    } else { vec![args.clone()] };
    Some(Plan { frames: Vec::new(), fields, method, batch })
}

pub(crate) fn plan(method: &str, args: &Value) -> Result<Option<Plan>, String> {
    let Some(mut plan) = prepared_fields(method, args) else { return Ok(None) };
    let parsed = plan.fields.iter().map(|field| field["target"].as_str().map(split).transpose().map(Option::flatten)).collect::<Result<Vec<_>, _>>()?;
    let Some((frames, _)) = parsed.iter().flatten().next() else { return Ok(None) };
    let frames: Vec<String> = frames.iter().map(|frame| (*frame).to_owned()).collect();
    let mut resolved = Vec::new();
    for (field, target) in plan.fields.iter().zip(parsed) {
        let Some((owner, target)) = target else { return Err("An iframe form batch requires explicit selectors in one iframe for every field".into()); };
        if owner != frames || field.get("index").is_some() || field.get("name").is_some() {
            return Err("An iframe form batch requires CSS targets in one iframe".into());
        }
        let mut field = field.clone();
        field["target"] = Value::String(target.to_owned());
        resolved.push(field);
    }
    plan.frames = frames;
    plan.fields = resolved;
    Ok(Some(plan))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Frame {
    pub id: String,
    pub loader: String,
    pub url: String,
    fragment: Option<String>,
}

impl Frame {
    pub(crate) fn url_with_fragment(&self) -> String {
        format!("{}{}", self.url, self.fragment.as_deref().unwrap_or(""))
    }
}

pub(crate) fn documents(tree: &Value, child: &str) -> Result<(Frame, Frame), String> {
    let invalid = || CHANGED.to_owned();
    let root = &tree["frameTree"];
    if root["frame"].get("parentId").is_some() { return Err(invalid()); }
    let parent = frame(&root["frame"])?;
    let children = root["childFrames"].as_array().ok_or_else(invalid)?;
    let matches = children.iter().filter(|entry| entry["frame"]["id"] == child).collect::<Vec<_>>();
    if matches.len() != 1 || matches[0]["frame"]["parentId"] != parent.id { return Err(invalid()); }
    Ok((parent, frame(&matches[0]["frame"])?))
}

fn frame(value: &Value) -> Result<Frame, String> {
    let text = |key: &str| value[key].as_str().filter(|text| !text.is_empty() && text.len() <= 8192).map(str::to_owned).ok_or_else(|| CHANGED.to_owned());
    let fragment = match value.get("urlFragment") {
        None => None, Some(Value::String(value)) => Some(value.clone()), _ => return Err(CHANGED.into()),
    };
    Ok(Frame { id: text("id")?, loader: text("loaderId")?, url: text("url")?, fragment })
}

pub(crate) struct Pin {
    pub document: u32,
    pub control: u32,
    pub root: Frame,
    pub child: Frame,
    pub owner_node: i64,
}

impl Pin {
    /// Unknown protocol data cannot prove that an unrelated native failure was a stale target.
    pub(crate) fn frames_current(&self, tree: &Value) -> Option<bool> {
        let root = tree.get("frameTree")?;
        if root["frame"].get("parentId").is_some() { return None; }
        if frame(&root["frame"]).ok()? != self.root { return Some(false); }
        let children = match root.get("childFrames") {
            None => return Some(false), Some(Value::Array(children)) => children, _ => return None,
        };
        let mut found = None;
        for entry in children {
            let value = entry.get("frame")?;
            let child = frame(value).ok()?;
            let parent = value["parentId"].as_str()?;
            if child.id != self.child.id { continue; }
            if found.is_some() { return None; }
            found = Some(parent == self.root.id && child == self.child);
        }
        Some(found.unwrap_or(false))
    }

    pub(crate) fn check_frames(&self, document: u32, control: u32, tree: &Value) -> Result<(), String> {
        if document != self.document || control != self.control || control == u32::MAX || self.frames_current(tree) != Some(true) {
            return Err(CHANGED.into());
        }
        Ok(())
    }

    pub(crate) fn check(&self, document: u32, control: u32, tree: &Value, owner: &Value) -> Result<(), String> {
        self.check_frames(document, control, tree)?;
        if owner["node"]["backendNodeId"].as_i64() != Some(self.owner_node) || owner["node"]["frameId"] != self.child.id {
            return Err(CHANGED.into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn selectors_keep_literal_delimiters_and_require_one_bounded_frame_path() {
        assert!(split("[title='literal >> value']").unwrap().is_none());
        assert!(split(r"#literal\>\>name").unwrap().is_none());
        assert_eq!(split("#widget >> input[data-v='a>>b']").unwrap(), Some((vec!["#widget"], "input[data-v='a>>b']")));
        assert_eq!(split("#widget >> #inner >> input").unwrap(), Some((vec!["#widget", "#inner"], "input")));
        assert!(split("#a >> #b >> #c >> #d >> #e >> input").is_err());
        assert_eq!(frame_path(&json!("#widget >> iframe[data-name='x >> y']")).unwrap(), ["#widget", "iframe[data-name='x >> y']"]);
        assert!(frame_path(&json!("#a >> #b >> #c >> #d >> #e")).is_err());
        assert!(frame_path(&json!(" ")).is_err());
        assert!(split("#widget >> ").is_err());
        assert!(split("#widget >> e160").is_err());
        assert!(split("#widget >> e160f1").is_err());
        assert_eq!(split("#widget/* >> literal */ >> input" ).unwrap(), Some((vec!["#widget/* >> literal */"], "input")));
        assert!(plan("input_text", &json!({"target":"#text","text":"root"})).unwrap().is_none());
        assert!(plan("click_element", &json!({"target":"#widget >> button"})).unwrap().is_none());
        let request = json!({"fields":[{"target":"#widget >> #first","text":"one"},{"target":"#widget >> select","text":"Two"}]});
        let resolved = plan("fill_fields", &request).unwrap().unwrap();
        assert_eq!(resolved.fields[0]["target"], "#first");
        assert_eq!(resolved.frames, ["#widget"]);
        assert!(resolved.batch);
        assert_eq!(resolved.method, "fill_field");
        assert!(plan("fill_fields", &json!({"fields":[{"target":"#widget >> input","text":"one"},{"target":"#main","text":"two"}]})).is_err());
        assert!(plan("fill_fields", &json!({"fields":[{"target":"#widget >> #a >> input","text":"one"},{"target":"#widget >> #b >> input","text":"two"}]})).is_err());
        for invalid in [json!({"target":"#widget >> input","index":1}),json!({"target":"#widget >> input","name":"Main"})] {
            assert!(plan("fill_field", &invalid).is_err());
        }
    }

    #[test]
    fn retained_frame_identity_rejects_reload_owner_replacement_and_control_changes() {
        let tree = json!({"frameTree":{"frame":{"id":"main","loaderId":"root","url":"https://example.com"},"childFrames":[{"frame":{"id":"child","parentId":"main","loaderId":"first","url":"https://example.com/form"}}]}});
        let (root, child) = documents(&tree, "child").unwrap();
        let pin = Pin { document: 2, control: 0, root, child, owner_node: 10 };
        let owner = json!({"node":{"backendNodeId":10,"frameId":"child"}});
        assert!(pin.check(2, 0, &tree, &owner).is_ok());
        assert!(pin.check(3, 0, &tree, &owner).is_err());
        assert!(pin.check(2, 1, &tree, &owner).is_err());
        assert!(pin.check(2, u32::MAX, &tree, &owner).is_err());
        let mut replaced = tree.clone(); replaced["frameTree"]["childFrames"][0]["frame"]["loaderId"] = json!("second");
        assert!(pin.check(2, 0, &replaced, &owner).is_err());
        assert!(pin.check(2, 0, &tree, &json!({"node":{"backendNodeId":11,"frameId":"child"}})).is_err());
        assert!(pin.check(2, 0, &tree, &json!({"node":{"backendNodeId":10,"frameId":"other"}})).is_err());
        for (field, value) in [("id", "replaced"), ("loaderId", "new-loader"), ("url", "https://example.com/new")] {
            let mut changed = tree.clone(); changed["frameTree"]["frame"][field] = json!(value);
            assert!(pin.check(2, 0, &changed, &owner).is_err());
        }
        let mut opaque = tree.clone(); opaque["frameTree"]["childFrames"][0]["frame"]["loaderId"] = Value::Null;
        assert!(pin.check(2, 0, &opaque, &owner).is_err());
        let mut nested = tree.clone(); nested["frameTree"]["childFrames"][0]["frame"]["parentId"] = json!("different-parent");
        assert!(documents(&nested, "child").is_err());
        let mut fragment = tree.clone(); fragment["frameTree"]["childFrames"][0]["frame"]["urlFragment"] = json!("#updated");
        assert!(pin.check(2, 0, &fragment, &owner).is_err());
        assert_eq!(documents(&fragment, "child").unwrap().1.url_with_fragment(), "https://example.com/form#updated");
    }

    #[test]
    fn native_errors_require_positive_invalidation_proof_and_never_hide_revoked_authority() {
        let tree = json!({"frameTree":{"frame":{"id":"main","loaderId":"root","url":"https://example.com"},"childFrames":[{"frame":{"id":"child","parentId":"main","loaderId":"first","url":"https://example.com/form"}}]}});
        let (root, child) = documents(&tree, "child").unwrap();
        let pin = Pin { document: 2, control: 0, root, child, owner_node: 10 };
        assert_eq!(pin.frames_current(&tree), Some(true));
        let mut removed = tree.clone(); removed["frameTree"].as_object_mut().unwrap().remove("childFrames");
        assert_eq!(pin.frames_current(&removed), Some(false));
        let mut reload = tree.clone(); reload["frameTree"]["childFrames"][0]["frame"]["loaderId"] = json!("second");
        assert_eq!(pin.frames_current(&reload), Some(false));
        let mut invalid = tree.clone(); invalid["frameTree"]["childFrames"] = json!(false);
        assert_eq!(pin.frames_current(&invalid), None);
        assert_eq!(pin.frames_current(&json!({})), None);
        let mut malformed_child = tree.clone(); malformed_child["frameTree"]["childFrames"] = json!([{"frame":{"id":"unrelated"}}]);
        assert_eq!(pin.frames_current(&malformed_child), None);
        let error = "The parameter is incorrect. (0x80070057)";
        assert_eq!(object_error(error.into(), Ok(()), pin.frames_current(&tree), Some(true)), error);
        assert_eq!(object_error(error.into(), Ok(()), pin.frames_current(&invalid), None), error);
        assert_eq!(object_error(error.into(), Ok(()), Some(true), None), error);
        assert_eq!(object_error(error.into(), Ok(()), pin.frames_current(&removed), None), CHANGED);
        assert_eq!(object_error(error.into(), Ok(()), Some(true), Some(false)), CHANGED);
        assert_eq!(object_error(error.into(), Err("The user took over this Browser".into()), Some(false), Some(false)), "The user took over this Browser");
        assert_eq!(object_error(error.into(), Err("Browsing permission was revoked".into()), Some(false), Some(false)), "Browsing permission was revoked");
    }
}

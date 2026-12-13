//! Program image paths come only from finalized tool images and verified execution-world mapping.

use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
};

#[derive(Debug, PartialEq)]
pub(super) struct Binding {
    pub path: Vec<String>,
    pub attachment: Value,
}

/// Adapt finalized images only in the worker value and returned trusted bindings.
/// Durable dispatch outcomes and model image relays remain unchanged.
/// A missing mapping or incomplete generic substitution leaves the supplied value unchanged.
pub(super) fn project(
    raw: &mut Value,
    content: &Value,
    read_image: bool,
    mut path: impl FnMut(&Value) -> Option<PathBuf>,
) -> Option<Vec<Binding>> {
    let Some(parts) = content.as_array() else {
        return None;
    };
    let images: Vec<_> = parts
        .iter()
        .filter(|part| part["type"] == "image")
        .collect();
    if images.is_empty() || (read_image && images.len() != 1) {
        return None;
    }
    let mut mapped = BTreeMap::new();
    for image in images {
        let attachment = &image["attachment"];
        let Some(id) = attachment["attachmentId"].as_str() else {
            return None;
        };
        let Some(path) = path(attachment).filter(|path| path.is_absolute()) else {
            return None;
        };
        let Some(path) = path.to_str() else {
            return None;
        };
        mapped.insert(id.to_owned(), json!({"path":path,"attachment":attachment,
            "attachmentId":attachment["attachmentId"],"width":attachment["width"],"height":attachment["height"]}));
    }
    if read_image {
        let mut image = mapped.into_values().next().expect("one finalized image");
        let attachment = image["attachment"].clone();
        image["image"] = image["attachment"].clone();
        *raw = image;
        return Some(vec![Binding {
            path: Vec::new(),
            attachment,
        }]);
    }
    let mut candidate = raw.clone();
    let mut replaced = BTreeSet::new();
    let mut bindings = Vec::new();
    let max_bytes = mapped
        .values()
        .filter_map(|image| image["attachment"]["bytes"].as_u64())
        .filter_map(|bytes| usize::try_from(bytes).ok())
        .max()
        .unwrap_or(0);
    if !substitute(
        &mut candidate,
        &mapped,
        max_bytes,
        &mut replaced,
        &mut Vec::new(),
        &mut bindings,
    ) || replaced.len() != mapped.len()
    {
        return None;
    }
    *raw = candidate;
    Some(bindings)
}

fn substitute(
    value: &mut Value,
    images: &BTreeMap<String, Value>,
    max_bytes: usize,
    replaced: &mut BTreeSet<String>,
    location: &mut Vec<String>,
    bindings: &mut Vec<Binding>,
) -> bool {
    if value["type"] == "image" {
        if value.get("data").is_some() || value.get("mimeType").is_some() {
            let Some((id, image)) = inline_image(value, images, max_bytes) else {
                return false;
            };
            replaced.insert(id.clone());
            for field in ["path", "attachment", "attachmentId", "width", "height"] {
                value[field] = image[field].clone();
            }
            bindings.push(Binding {
                path: location.clone(),
                attachment: image["attachment"].clone(),
            });
            return true;
        }
        if let Some(id) = value["attachment"]["attachmentId"].as_str() {
            if let Some(image) = images.get(id) {
                replaced.insert(id.to_owned());
                *value = image.clone();
                bindings.push(Binding {
                    path: location.clone(),
                    attachment: image["attachment"].clone(),
                });
                return true;
            }
        }
    }
    match value {
        Value::Array(items) => {
            for (index, item) in items.iter_mut().enumerate() {
                location.push(index.to_string());
                let complete = substitute(item, images, max_bytes, replaced, location, bindings);
                location.pop();
                if !complete {
                    return false;
                }
            }
        }
        Value::Object(fields) => {
            for (key, item) in fields {
                location.push(key.clone());
                let complete = substitute(item, images, max_bytes, replaced, location, bindings);
                location.pop();
                if !complete {
                    return false;
                }
            }
        }
        _ => {}
    }
    true
}

/// Adapt the MCP adapter's ordered, atomically admitted image batch without trusting other raw fields.
pub(super) fn project_mcp(
    raw: &mut Value,
    content: &Value,
    mut path: impl FnMut(&Value) -> Option<PathBuf>,
) -> Option<Vec<Binding>> {
    let Some(parts) = raw.get("content").and_then(Value::as_array) else {
        return None;
    };
    let indexes: Vec<_> = parts
        .iter()
        .enumerate()
        .filter_map(|(index, part)| (part["type"] == "image").then_some(index))
        .collect();
    let Some(finalized) = content.as_array() else {
        return None;
    };
    let images: Vec<_> = finalized
        .iter()
        .filter(|part| part["type"] == "image")
        .collect();
    if images.is_empty() || indexes.len() != images.len() {
        return None;
    }
    let mut candidate = Value::Array(indexes.iter().map(|index| parts[*index].clone()).collect());
    let bindings = if let Some(mut bindings) = project(&mut candidate, content, false, &mut path) {
        if bindings.len() != indexes.len() {
            return None;
        }
        for binding in &mut bindings {
            if binding.path.len() != 1 {
                return None;
            }
            let index = *indexes.get(binding.path[0].parse::<usize>().ok()?)?;
            binding.path = vec!["content".into(), index.to_string()];
        }
        bindings
    } else {
        candidate = Value::Array(indexes.iter().map(|index| parts[*index].clone()).collect());
        let mut bindings = Vec::with_capacity(images.len());
        for ((part, image), index) in candidate
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .zip(images)
            .zip(&indexes)
        {
            let attachment = &image["attachment"];
            if attachment["attachmentId"].as_str().is_none()
                || part["data"].as_str().is_none()
                || part["mimeType"].as_str().is_none()
            {
                return None;
            }
            let Some(mapped) = path(attachment).filter(|path| path.is_absolute()) else {
                return None;
            };
            let Some(mapped) = mapped.to_str() else {
                return None;
            };
            part["path"] = json!(mapped);
            part["attachment"] = attachment.clone();
            for field in ["attachmentId", "width", "height"] {
                part[field] = attachment[field].clone();
            }
            bindings.push(Binding {
                path: vec!["content".into(), index.to_string()],
                attachment: attachment.clone(),
            });
        }
        bindings
    };
    for (index, value) in indexes
        .into_iter()
        .zip(candidate.as_array_mut().unwrap().drain(..))
    {
        raw["content"][index] = value;
    }
    Some(bindings)
}

fn inline_image<'a>(
    value: &Value,
    images: &'a BTreeMap<String, Value>,
    max_bytes: usize,
) -> Option<(&'a String, &'a Value)> {
    let data = value["data"].as_str()?;
    let mime = value["mimeType"].as_str()?;
    if max_bytes == 0
        || data.is_empty()
        || data.len() > max_bytes.div_ceil(3).checked_mul(4)?
        || !images
            .values()
            .any(|image| image["attachment"]["mediaType"] == mime)
    {
        return None;
    }
    let mut bytes = vec![0; max_bytes.min(data.len() / 4 * 3)];
    let length = STANDARD.decode_slice(data, &mut bytes).ok()?;
    bytes.truncate(length);
    let id = format!("sha256:{}", super::attachments::digest(&bytes));
    let (id, image) = images.get_key_value(&id)?;
    (image["attachment"]["mediaType"] == mime
        && image["attachment"]["bytes"].as_u64() == Some(length as u64))
    .then_some((id, image))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reference(id: &str) -> Value {
        json!({"attachmentId":id,"mediaType":"image/png","width":2,"height":1,"bytes":7})
    }

    fn image(id: &str) -> Value {
        json!({"type":"image","attachment":reference(id)})
    }

    fn path(id: &str) -> PathBuf {
        std::env::temp_dir().join("hydra-code-image-tests").join(id)
    }

    fn binding(path: &[&str], id: &str) -> Binding {
        Binding {
            path: path.iter().map(|part| (*part).to_owned()).collect(),
            attachment: reference(id),
        }
    }

    #[test]
    fn read_image_exposes_the_mapped_copy_and_preserves_the_native_reference_alias() {
        let content = json!([{"type":"text","text":"original file"},image("first")]);
        let saved = content.clone();
        let mut raw = json!({"path":"source.png","image":reference("old"),"attachmentId":"old","width":900,"height":800});
        let bindings = project(&mut raw, &content, true, |attachment| {
            assert_eq!(attachment, &reference("first"));
            Some(path("normalized.png"))
        })
        .unwrap();
        assert_eq!(bindings, vec![binding(&[], "first")]);
        assert_eq!(
            raw,
            json!({"path":path("normalized.png"),"attachment":reference("first"),"image":reference("first"),"attachmentId":"first","width":2,"height":1})
        );
        assert_eq!(content, saved);
    }

    #[test]
    fn generic_values_replace_finalized_images_and_preserve_other_data() {
        let content = json!([image("first"), image("second")]);
        let mut raw = json!({
            "content":[{"type":"text","text":"keep"},image("first"),image("removed")],
            "structuredContent":{"nested":[image("second"),image("first")],"keep":{"value":7}},
            "literal":"{\"type\":\"image\"}"
        });
        let before = raw.clone();
        let mut calls = Vec::new();
        let bindings = project(&mut raw, &content, false, |attachment| {
            let id = attachment["attachmentId"].as_str().unwrap();
            calls.push(id.to_owned());
            Some(path(id))
        })
        .unwrap();
        assert_eq!(
            bindings,
            vec![
                binding(&["content", "1"], "first"),
                binding(&["structuredContent", "nested", "0"], "second"),
                binding(&["structuredContent", "nested", "1"], "first")
            ]
        );
        assert_eq!(calls, ["first", "second"]);
        assert_eq!(raw["content"][0], before["content"][0]);
        assert_eq!(raw["content"][2], image("removed"));
        assert_eq!(
            raw["structuredContent"]["keep"],
            before["structuredContent"]["keep"]
        );
        assert_eq!(raw["literal"], before["literal"]);
        assert_eq!(
            raw["content"][1],
            json!({"path":path("first"),"attachment":reference("first"),"attachmentId":"first","width":2,"height":1})
        );
        assert_eq!(
            raw["structuredContent"]["nested"][0],
            json!({"path":path("second"),"attachment":reference("second"),"attachmentId":"second","width":2,"height":1})
        );
        assert_eq!(raw["structuredContent"]["nested"][1], raw["content"][1]);
    }

    #[test]
    fn incomplete_or_unreadable_images_do_not_partially_change_the_program_value() {
        let content = json!([image("first"), image("second")]);
        for mut raw in [
            json!([image("first")]),
            json!([image("first"), image("second")]),
        ] {
            let before = raw.clone();
            assert_eq!(
                project(&mut raw, &content, false, |attachment| {
                    (attachment["attachmentId"] == "first").then(|| path("first"))
                }),
                None
            );
            assert_eq!(raw, before);
        }
        let mut raw = json!([image("first")]);
        let before = raw.clone();
        assert_eq!(
            project(&mut raw, &content, false, |_| Some(path("available"))),
            None
        );
        assert_eq!(raw, before);
    }

    #[test]
    fn removed_images_and_invalid_paths_never_create_program_images() {
        for content in [
            json!([]),
            json!([image("first"), image("second")]),
            json!([{"type":"image"}]),
        ] {
            let mut raw = json!({"path":"source.png","image":reference("first")});
            let before = raw.clone();
            assert_eq!(
                project(&mut raw, &content, true, |_| Some(path("available"))),
                None
            );
            assert_eq!(raw, before);
        }
        for mapped in [None, Some(PathBuf::from("relative.png"))] {
            let mut raw = json!({"image":reference("first")});
            let before = raw.clone();
            assert_eq!(
                project(&mut raw, &json!([image("first")]), true, |_| {
                    mapped.clone()
                }),
                None
            );
            assert_eq!(raw, before);
        }
        let mut raw = json!([image("removed")]);
        let before = raw.clone();
        assert_eq!(
            project(&mut raw, &json!([]), false, |_| panic!(
                "no finalized image"
            )),
            None
        );
        assert_eq!(raw, before);
    }

    #[test]
    fn inline_mcp_images_require_finalized_bytes_and_mime_before_exposing_paths() {
        let bytes = b"normalized-image";
        let data = STANDARD.encode(bytes);
        let id = format!("sha256:{}", super::super::attachments::digest(bytes));
        let attachment = json!({"attachmentId":id,"mediaType":"image/png","width":2,"height":1,"bytes":bytes.len()});
        let content = json!([{"type":"image","attachment":attachment}]);
        let inline = json!({"type":"image","data":data,"mimeType":"image/png","label":"keep","attachmentId":"spoofed","width":900,"height":800});
        let original = json!({"content":[{"type":"text","text":"keep"},inline],"structuredContent":{"answer":7}});
        let mut raw = original.clone();
        let bindings = project(&mut raw, &content, false, |reference| {
            assert_eq!(reference, &attachment);
            Some(path("normalized.png"))
        })
        .unwrap();
        assert_eq!(
            bindings,
            vec![Binding {
                path: vec!["content".into(), "1".into()],
                attachment: attachment.clone()
            }]
        );
        assert_eq!(raw["content"][1]["path"], json!(path("normalized.png")));
        assert_eq!(raw["content"][1]["attachment"], attachment);
        for field in ["attachmentId", "width", "height"] {
            assert_eq!(raw["content"][1][field], attachment[field]);
        }
        for field in ["type", "data", "mimeType", "label"] {
            assert_eq!(raw["content"][1][field], inline[field]);
        }
        assert_eq!(raw["content"][0], original["content"][0]);
        assert_eq!(raw["structuredContent"], original["structuredContent"]);

        for invalid in [
            json!({"type":"image","data":STANDARD.encode(b"different-image!"),"mimeType":"image/png","attachment":attachment}),
            json!({"type":"image","data":data,"mimeType":"image/jpeg"}),
            json!({"type":"image","data":"not base64","mimeType":"image/png"}),
            json!({"type":"image","data":STANDARD.encode(vec![0; bytes.len()+1]),"mimeType":"image/png"}),
        ] {
            let mut raw = json!({"content":[inline,invalid]});
            let before = raw.clone();
            assert_eq!(
                project(&mut raw, &content, false, |_| Some(path("normalized.png"))),
                None
            );
            assert_eq!(raw, before);
        }
    }

    #[test]
    fn bindings_preserve_literal_keys_and_collect_each_substituted_array_position() {
        let content = json!([image("first")]);
        let mut raw = json!({"slash/key":{"~[]":[0,{"with.dot":image("first")},image("first")]}});
        let bindings = project(&mut raw, &content, false, |_| Some(path("first"))).unwrap();
        assert_eq!(
            bindings,
            vec![
                binding(&["slash/key", "~[]", "1", "with.dot"], "first"),
                binding(&["slash/key", "~[]", "2"], "first")
            ]
        );
        assert_eq!(raw["slash/key"]["~[]"][0], 0);
        assert_eq!(
            raw["slash/key"]["~[]"][1]["with.dot"]["attachment"],
            reference("first")
        );
    }

    #[test]
    fn normalized_mcp_images_bind_only_immediate_admitted_blocks_in_order() {
        let first = reference("sha256:normalized-first");
        let mut second = reference("sha256:normalized-second");
        second["mediaType"] = json!("image/jpeg");
        let content = json!([{"type":"text","text":"before"},{"type":"image","attachment":first},
            {"type":"image","attachment":second}]);
        let inline = json!({"type":"image","mimeType":"image/png","data":STANDARD.encode(b"original bytes")});
        let private = json!({"type":"image","attachment":first,"path":"fabricated"});
        let original = json!({"content":[{"type":"text","text":"before"},inline,{"type":"text","text":"middle"},inline],
            "structuredContent":{"nested":private},"private":private});
        let mut raw = original.clone();
        let bindings = project_mcp(&mut raw, &content, |attachment| {
            Some(path(attachment["attachmentId"].as_str().unwrap()))
        })
        .unwrap();
        assert_eq!(
            bindings,
            vec![
                Binding {
                    path: vec!["content".into(), "1".into()],
                    attachment: first.clone()
                },
                Binding {
                    path: vec!["content".into(), "3".into()],
                    attachment: second.clone()
                }
            ]
        );
        for (index, attachment) in [(1, &first), (3, &second)] {
            assert_eq!(&raw["content"][index]["attachment"], attachment);
            assert_eq!(
                raw["content"][index]["path"],
                json!(path(attachment["attachmentId"].as_str().unwrap()))
            );
            assert_eq!(raw["content"][index]["data"], inline["data"]);
            assert_eq!(raw["content"][index]["mimeType"], inline["mimeType"]);
        }
        assert_eq!(raw["content"][0], original["content"][0]);
        assert_eq!(raw["structuredContent"], original["structuredContent"]);
        assert_eq!(raw["private"], original["private"]);
        for finalized in [
            json!([{"type":"image","attachment":first}]),
            content.clone(),
        ] {
            let mut raw = original.clone();
            assert!(project_mcp(&mut raw, &finalized, |attachment| {
                (attachment["attachmentId"] == first["attachmentId"]).then(|| path("first"))
            })
            .is_none());
            assert_eq!(raw, original);
        }
        let bytes = b"original bytes";
        let mut known = reference(&format!(
            "sha256:{}",
            super::super::attachments::digest(bytes)
        ));
        known["bytes"] = json!(bytes.len());
        let private = json!({"type":"image","attachment":known,"path":"fabricated"});
        let mut raw =
            json!({"content":[{"type":"text","text":"before"},inline],"structuredContent":private});
        let bindings = project_mcp(
            &mut raw,
            &json!([{"type":"image","attachment":known}]),
            |_| Some(path("known")),
        )
        .unwrap();
        assert_eq!(
            bindings,
            vec![Binding {
                path: vec!["content".into(), "1".into()],
                attachment: known
            }]
        );
        assert_eq!(raw["structuredContent"], private);
    }
}

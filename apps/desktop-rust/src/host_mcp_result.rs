//! Project MCP results into ordered model content while retaining the programmatic value.

use serde_json::{json, Value};
use std::{path::Path, sync::Arc};
use tokio::sync::watch;

use super::attachments::{Mime, Prepared, PromptPart};
use super::request_image;

pub(super) struct Projection {
    pub content: Value,
    pub value: Option<Value>,
    pub error: bool,
}

fn diagnostic(block: &Value, reason: &str) -> Value {
    json!({"type":"text","text":format!("[image unavailable: {}; {reason}; raw image data remains available to programmatic callers]",block["mimeType"].as_str().unwrap_or("unknown media type"))})
}

fn project(rows: &[Value], name: &str, mut image: impl FnMut(usize, &Value) -> Value) -> Value {
    let mut content = Vec::new();
    let mut text = Vec::new();
    fn flush(content: &mut Vec<Value>, text: &mut Vec<String>) {
        if !text.is_empty() {
            content.push(json!({"type":"text","text":text.join("\n")}));
            text.clear();
        }
    }
    for (index, row) in rows.iter().enumerate() {
        if !row.is_object() {
            text.push("[unsupported MCP content block: expected an object]".into());
            continue;
        }
        match row["type"].as_str() {
            Some("text")=>if let Some(value)=row["text"].as_str(){text.push(value.into());},
            Some("image")=>{flush(&mut content,&mut text);content.push(image(index,row));},
            Some("resource_link")=>text.push(match(row["name"].as_str(),row["uri"].as_str()){
                (Some(name),Some(uri))=>format!("Resource link: {name} ({uri})"),
                _=>"[resource link unavailable: the MCP block is missing its name or URI]".into(),
            }),
            Some("audio")=>text.push(format!("[audio result unsupported: {}; raw audio data remains available to programmatic callers]",row["mimeType"].as_str().unwrap_or("unknown media type"))),
            Some("resource")=>text.push("[embedded resource unsupported; raw resource data remains available to programmatic callers]".into()),
            kind=>text.push(format!("[unsupported MCP content type: {}]",kind.unwrap_or("undefined"))),
        }
    }
    flush(&mut content, &mut text);
    if content.is_empty() {
        content.push(
            json!({"type":"text","text":format!("({name} returned no model-visible content)")}),
        );
    }
    json!(content)
}

pub(super) async fn prepare(
    raw: Value,
    name: &str,
    image_model: bool,
    profile: &Path,
    owner: Arc<std::fs::File>,
    signal: &watch::Receiver<bool>,
    preparation: request_image::Config,
) -> Result<Projection, &'static str> {
    let rows = raw["content"]
        .as_array()
        .ok_or("MCP tool returned no content array")?;
    let error = raw["isError"] == true;
    let mut value = json!({"content":rows});
    if let Some(structured) = raw.get("structuredContent") {
        value["structuredContent"] = structured.clone();
    }
    let fallback = || {
        project(rows, name, |_, block| {
            diagnostic(
                block,
                "this result was not admitted to durable model context",
            )
        })
    };
    if error || !rows.iter().any(|row| row["type"] == "image") {
        let content = fallback();
        return Ok(Projection {
            content,
            value: (!error).then_some(value),
            error,
        });
    }
    if !image_model {
        let content = project(rows, name, |_, block| {
            diagnostic(block, "the current model does not declare image input")
        });
        return Ok(Projection {
            content,
            value: Some(value),
            error: false,
        });
    }
    let mut parts = Vec::new();
    let mut indexes = Vec::new();
    let mut invalid = std::collections::BTreeMap::new();
    for (index, row) in rows
        .iter()
        .enumerate()
        .filter(|(_, row)| row["type"] == "image")
    {
        let mime = serde_json::from_value::<Mime>(row["mimeType"].clone());
        match (mime, row["data"].as_str()) {
            (Ok(media_type), Some(data)) => {
                parts.push(PromptPart::Image {
                    media_type,
                    data: data.into(),
                    name: None,
                });
                indexes.push(index);
            }
            (Err(_), _) => {
                invalid.insert(
                    index,
                    "the declared media type is not PNG, JPEG, WebP, or GIF",
                );
            }
            (_, None) => {
                invalid.insert(index, "the image data is not canonical base64");
            }
        }
    }
    if !invalid.is_empty() {
        let content = project(rows, name, |index, block| {
            diagnostic(
                block,
                invalid
                    .get(&index)
                    .copied()
                    .unwrap_or("another image in the same result was invalid"),
            )
        });
        return Ok(Projection {
            content,
            value: Some(value),
            error: false,
        });
    }
    let profile = profile.to_owned();
    let cancel = signal.clone();
    let admitted = tokio::task::spawn_blocking(move || {
        let _owner = owner;
        if *cancel.borrow() {
            return Err("the tool call was canceled before image storage".to_owned());
        }
        let prepared = Prepared::with_config(parts, preparation)
            .map_err(|error| format!("image admission rejected the result: {error}"))?;
        if *cancel.borrow() {
            return Err("the tool call was canceled before image storage".to_owned());
        }
        prepared
            .objects
            .publish(&profile)
            .map_err(|_| "durable image storage rejected the result".to_owned())?;
        Ok(prepared.content)
    })
    .await
    .map_err(|_| "MCP image preparation did not complete")?;
    if *signal.borrow() {
        return Err("MCP tool call canceled");
    }
    let content = match admitted {
        Ok(images) => {
            let mut refs = indexes
                .iter()
                .zip(images.as_array().unwrap())
                .map(|(index, image)| (*index, image.clone()));
            project(rows, name, |index, _| {
                let (position, image) = refs.next().expect("admitted MCP image order");
                assert_eq!(position, index);
                image
            })
        }
        Err(reason) => project(rows, name, |_, block| diagnostic(block, &reason)),
    };
    Ok(Projection {
        content,
        value: Some(value),
        error: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::{engine::general_purpose::STANDARD, Engine};

    #[tokio::test]
    async fn finalized_mcp_images_use_configured_normalization_without_changing_raw_program_values()
    {
        let image = image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
            16,
            8,
            image::Rgba([20, 40, 60, 255]),
        ));
        let mut source = std::io::Cursor::new(Vec::new());
        image
            .write_to(&mut source, image::ImageFormat::Png)
            .unwrap();
        let data = STANDARD.encode(source.into_inner());
        let raw = json!({"content":[{"type":"text","text":"before"},
            {"type":"image","mimeType":"image/png","data":data},
            {"type":"text","text":"after"}],"structuredContent":{"answer":7}});
        let profile = tempfile::tempdir().unwrap();
        let owner = Arc::new(std::fs::File::create(profile.path().join("owner")).unwrap());
        let (_, cancel) = watch::channel(false);
        let preparation = request_image::Config {
            normalized_image_max_pixels: 2,
            normalized_image_max_dimension: 2,
            ..Default::default()
        };
        let result = prepare(
            raw.clone(),
            "fixture",
            true,
            profile.path(),
            Arc::clone(&owner),
            &cancel,
            preparation,
        )
        .await
        .unwrap();
        assert!(!result.error);
        assert_eq!(
            result.value.unwrap(),
            json!({"content":raw["content"],"structuredContent":raw["structuredContent"]})
        );
        assert_eq!(result.content[0], raw["content"][0]);
        assert_eq!(result.content[2], raw["content"][2]);
        let reference = &result.content[1]["attachment"];
        assert!(reference["width"].as_u64().unwrap() * reference["height"].as_u64().unwrap() <= 2);
        let stored = super::super::attachments::Reference::from_value(reference)
            .unwrap()
            .read_verified(profile.path())
            .unwrap();
        assert!(stored.width <= 2 && stored.height <= 2);
        let rejected = prepare(
            raw,
            "fixture",
            true,
            profile.path(),
            owner,
            &cancel,
            request_image::Config {
                max_image_bytes: 1,
                ..preparation
            },
        )
        .await
        .unwrap();
        assert!(!rejected.error);
        assert!(rejected
            .content
            .as_array()
            .unwrap()
            .iter()
            .all(|part| part["type"] == "text"));
        assert!(rejected.value.is_some());
    }
}

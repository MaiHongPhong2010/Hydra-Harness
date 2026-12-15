//! Prepare pi-ai image occurrences before selecting a provider's wire format.

use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Value};
use std::{collections::HashMap, fs::File, io, path::Path, sync::Arc};

use super::{
    model::Protocol,
    pi_ai_image_policy::ModelPolicy,
    request_image::{self, Representation},
};

#[derive(Clone)]
pub(super) struct RouteImages {
    pub policy: ModelPolicy,
    pub preparation: request_image::Config,
    pub owner: Arc<File>,
}

impl RouteImages {
    pub fn record(&self) -> Value {
        let mut record = self.policy.record();
        record["preparation"] = self.preparation.record();
        record
    }

    pub async fn provider_messages(
        &self,
        profile: &Path,
        messages: &[Value],
        protocol: Protocol,
        normalized_image_access: bool,
    ) -> io::Result<Vec<Value>> {
        let binding = self.clone();
        let profile = profile.to_owned();
        let messages = messages.to_vec();
        tokio::task::spawn_blocking(move || {
            let _owner = binding.owner;
            let references = request_image::image_parts(&messages)
                .map(|part| part["attachment"].clone())
                .collect::<Vec<_>>();
            let versions = request_image::prepare_batch(
                &profile,
                &references,
                |reference| binding.policy.target(reference),
                binding.preparation,
                binding.policy.budget(),
                Representation::PiAi,
            )?;
            let images = versions
                .iter()
                .map(|image| {
                    let url = format!(
                        "data:{};base64,{}",
                        image.media_type,
                        STANDARD.encode(&image.data)
                    );
                    let part = json!({"type":"image_url","image_url":{"url":url}});
                    (image.attachment_id.as_str(), (image, part))
                })
                .collect::<HashMap<_, _>>();
            let mut wire = Vec::with_capacity(messages.len());
            let mut pending = Vec::new();
            for mut message in messages {
                if message.get("hydraReasoningOnly").is_some() {
                    continue;
                }
                let is_tool = message["role"] == "tool";
                if !is_tool {
                    flush_tool_images(&mut wire, &mut pending);
                }
                if let Some(parts) = message["content"].as_array_mut() {
                    let mut normalized = Vec::with_capacity(parts.len());
                    for part in std::mem::take(parts) {
                        if part["type"] == "image" {
                            let attachment = &part["attachment"];
                            let (image, block) = attachment["attachmentId"]
                                .as_str()
                                .and_then(|id| images.get(id))
                                .ok_or_else(|| {
                                    io::Error::new(
                                        io::ErrorKind::InvalidData,
                                        "Missing prepared pi-ai image",
                                    )
                                })?;
                            let source = normalized_image_access
                                .then(|| super::image_access::normalized_text(&profile, attachment))
                                .flatten();
                            let preview =
                                request_image::preview_text(attachment, image, source.as_deref());
                            normalized.push(json!({"type":"text","text":preview}));
                            if is_tool && protocol == Protocol::Completions {
                                pending.push(block.clone());
                            } else {
                                normalized.push(block.clone());
                            }
                        } else {
                            normalized.push(part);
                        }
                    }
                    *parts = normalized;
                    if is_tool && protocol == Protocol::Completions {
                        message["content"] = json!(parts
                            .iter()
                            .filter_map(|part| part["text"].as_str())
                            .collect::<Vec<_>>()
                            .join("\n"));
                    }
                }
                wire.push(message);
            }
            flush_tool_images(&mut wire, &mut pending);
            Ok(wire)
        })
        .await?
    }
}

pub(super) fn flush_tool_images(messages: &mut Vec<Value>, images: &mut Vec<Value>) {
    if !images.is_empty() {
        let content: Vec<_> =
            std::iter::once(json!({"type":"text","text":"Attached image(s) from tool result:"}))
                .chain(images.drain(..))
                .collect();
        messages.push(json!({"role":"user","content":content}));
    }
}

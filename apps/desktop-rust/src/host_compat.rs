//! Completions request controls shared by declared and installed model routes.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;

use super::model::Protocol;

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Compat {
    pub force_adaptive_thinking: Option<bool>,
    supports_store: Option<bool>,
    supports_developer_role: Option<bool>,
    supports_reasoning_effort: Option<bool>,
    supports_usage_in_streaming: Option<bool>,
    max_tokens_field: Option<String>,
    requires_tool_result_name: Option<bool>,
    requires_assistant_after_tool_result: Option<bool>,
    requires_thinking_as_text: Option<bool>,
    requires_reasoning_content_on_assistant_messages: Option<bool>,
    thinking_format: Option<String>,
    zai_tool_stream: Option<bool>,
}

impl Compat {
    pub fn record(&self) -> Value {
        let mut value = serde_json::to_value(self).expect("typed compatibility fields");
        value
            .as_object_mut()
            .unwrap()
            .retain(|_, value| !value.is_null());
        value
    }

    pub fn merged(provider: &Option<Self>, model: &Option<Self>) -> Self {
        let mut value = serde_json::Map::new();
        for compat in [provider, model].into_iter().flatten() {
            value.extend(compat.record().as_object().unwrap().clone());
        }
        serde_json::from_value(Value::Object(value)).expect("typed compatibility fields")
    }

    pub fn validate(&self, api: Protocol) -> Result<(), &'static str> {
        if self.force_adaptive_thinking.is_some() && api != Protocol::Anthropic {
            return Err("forceAdaptiveThinking requires Anthropic Messages");
        }
        let completions = self.supports_store.is_some()
            || self.supports_reasoning_effort.is_some()
            || self.supports_usage_in_streaming.is_some()
            || self.max_tokens_field.is_some()
            || self.requires_tool_result_name.is_some()
            || self.requires_assistant_after_tool_result.is_some()
            || self.requires_thinking_as_text.is_some()
            || self
                .requires_reasoning_content_on_assistant_messages
                .is_some()
            || self.thinking_format.is_some()
            || self.zai_tool_stream.is_some();
        if completions && api != Protocol::Completions {
            return Err("configured compatibility control requires Chat Completions");
        }
        if self.supports_developer_role.is_some() && api != Protocol::Completions {
            return Err("this developer role control currently requires Chat Completions");
        }
        if self
            .max_tokens_field
            .as_deref()
            .is_some_and(|value| !["max_tokens", "max_completion_tokens"].contains(&value))
        {
            return Err("maxTokensField must be max_tokens or max_completion_tokens");
        }
        if self.thinking_format.as_deref().is_some_and(|value| {
            ![
                "openai",
                "deepseek",
                "qwen",
                "zai",
                "openrouter",
                "together",
                "ant-ling",
            ]
            .contains(&value)
        }) {
            return Err("this thinkingFormat is not yet implemented by the native Host");
        }
        Ok(())
    }

    pub fn parameters(
        &self,
        parameters: &Value,
        reasoning_model: bool,
        enabled: Option<bool>,
    ) -> Value {
        let mut result = parameters.clone();
        let effort = result.get("reasoning_effort").cloned();
        if self.supports_reasoning_effort == Some(false) {
            result.as_object_mut().unwrap().remove("reasoning_effort");
        }
        if reasoning_model {
            let enabled = enabled == Some(true);
            match self.thinking_format.as_deref() {
                Some("deepseek") => {
                    result["thinking"] = json!({"type":if enabled {"enabled"} else {"disabled"}});
                }
                Some("zai") => {
                    if !enabled {
                        result.as_object_mut().unwrap().remove("reasoning_effort");
                    }
                    result["thinking"] = if enabled {
                        json!({"type":"enabled","clear_thinking":false})
                    } else {
                        json!({"type":"disabled"})
                    };
                }
                Some("qwen") => {
                    result.as_object_mut().unwrap().remove("reasoning_effort");
                    result["enable_thinking"] = json!(enabled);
                }
                Some("together") => {
                    if !enabled {
                        result.as_object_mut().unwrap().remove("reasoning_effort");
                    }
                    result["reasoning"] = json!({"enabled":enabled});
                }
                Some("openrouter") => {
                    result.as_object_mut().unwrap().remove("reasoning_effort");
                    if let Some(effort) = effort.or_else(|| (!enabled).then(|| json!("none"))) {
                        result["reasoning"] = json!({"effort":effort});
                    }
                }
                Some("ant-ling") => {
                    result.as_object_mut().unwrap().remove("reasoning_effort");
                    if let Some(effort) = effort.filter(|value| enabled && value.is_string()) {
                        result["reasoning"] = json!({"effort":effort});
                    }
                }
                _ => {}
            }
        }
        result
    }

    pub fn request(&self, mut body: Value, reasoning_model: bool, enabled: bool) -> Value {
        if self.zai_tool_stream == Some(true)
            && body["tools"]
                .as_array()
                .is_some_and(|tools| !tools.is_empty())
        {
            body["tool_stream"] = json!(true);
        }
        if self.supports_store == Some(true) {
            body["store"] = json!(false);
        }
        if self.supports_usage_in_streaming != Some(false) {
            body["stream_options"] = json!({"include_usage":true});
        }
        if self.max_tokens_field.as_deref() == Some("max_completion_tokens") {
            if let Some(cap) = body.as_object_mut().unwrap().remove("max_tokens") {
                body["max_completion_tokens"] = cap;
            }
        }
        let mut names = BTreeMap::new();
        let mut messages = Vec::new();
        let mut after_tool = false;
        for mut message in body["messages"]
            .as_array()
            .expect("Completions messages")
            .clone()
        {
            let role = message["role"].as_str().unwrap_or_default().to_owned();
            if role == "system" && reasoning_model && self.supports_developer_role == Some(true) {
                message["role"] = json!("developer");
            }
            if after_tool
                && role == "user"
                && self.requires_assistant_after_tool_result == Some(true)
            {
                messages.push(json!({"role":"assistant","content":"Done."}));
            }
            after_tool = role == "tool";
            if role == "assistant" {
                for call in message["tool_calls"].as_array().into_iter().flatten() {
                    if let (Some(id), Some(name)) =
                        (call["id"].as_str(), call["function"]["name"].as_str())
                    {
                        names.insert(id.to_owned(), name.to_owned());
                    }
                }
                if self.requires_thinking_as_text == Some(true) {
                    if let Some(reasoning) = message
                        .as_object_mut()
                        .unwrap()
                        .remove("reasoning_content")
                        .and_then(|value| value.as_str().map(str::to_owned))
                        .filter(|text| !text.is_empty())
                    {
                        let text = message["content"].as_str().unwrap_or_default();
                        message["content"] = json!(if text.is_empty() {
                            reasoning
                        } else {
                            format!("{reasoning}\n\n{text}")
                        });
                    }
                }
                if enabled
                    && self.requires_reasoning_content_on_assistant_messages == Some(true)
                    && message.get("reasoning_content").is_none()
                {
                    message["reasoning_content"] = json!("");
                }
            } else if role == "tool" && self.requires_tool_result_name == Some(true) {
                if let Some(name) = message["tool_call_id"]
                    .as_str()
                    .and_then(|id| names.get(id))
                {
                    message["name"] = json!(name);
                }
            }
            messages.push(message);
        }
        body["messages"] = json!(messages);
        body
    }

    pub fn schema() -> Value {
        let mut fields = serde_json::Map::new();
        for field in [
            "forceAdaptiveThinking",
            "supportsStore",
            "supportsDeveloperRole",
            "supportsReasoningEffort",
            "supportsUsageInStreaming",
            "requiresToolResultName",
            "requiresAssistantAfterToolResult",
            "requiresThinkingAsText",
            "requiresReasoningContentOnAssistantMessages",
            "zaiToolStream",
        ] {
            fields.insert(field.into(), json!({"type":"boolean"}));
        }
        for (field, values) in [
            (
                "thinkingFormat",
                vec![
                    "openai",
                    "deepseek",
                    "qwen",
                    "zai",
                    "openrouter",
                    "together",
                    "ant-ling",
                ],
            ),
            (
                "maxTokensField",
                vec!["max_tokens", "max_completion_tokens"],
            ),
        ] {
            fields.insert(field.into(),json!({"type":"union","list":values.into_iter().map(|value|json!({"type":"const","value":value})).collect::<Vec<_>>()}));
        }
        json!({"type":"object","dict":fields})
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn configured(format: &str) -> Compat {
        serde_json::from_value(json!({"thinkingFormat":format})).unwrap()
    }

    #[test]
    fn installed_thinking_formats_emit_their_own_parameters() {
        for (format, expected) in [
            ("openai", json!({"reasoning_effort":"high"})),
            (
                "deepseek",
                json!({"reasoning_effort":"high","thinking":{"type":"enabled"}}),
            ),
            ("qwen", json!({"enable_thinking":true})),
            (
                "zai",
                json!({"reasoning_effort":"high","thinking":{"type":"enabled","clear_thinking":false}}),
            ),
            ("openrouter", json!({"reasoning":{"effort":"high"}})),
            (
                "together",
                json!({"reasoning_effort":"high","reasoning":{"enabled":true}}),
            ),
            ("ant-ling", json!({"reasoning":{"effort":"high"}})),
        ] {
            let compat = configured(format);
            assert!(compat.validate(Protocol::Completions).is_ok(), "{format}");
            assert!(compat.validate(Protocol::Responses).is_err(), "{format}");
            assert_eq!(
                compat.parameters(&json!({"reasoning_effort":"high"}), true, Some(true)),
                expected,
                "{format}"
            );
            assert_eq!(
                compat.parameters(&json!({"temperature":0.5}), false, Some(true)),
                json!({"temperature":0.5}),
                "{format}"
            );
        }
    }

    #[test]
    fn disabled_reasoning_uses_each_installed_wire_format() {
        for (format, expected) in [
            ("openai", json!({})),
            ("deepseek", json!({"thinking":{"type":"disabled"}})),
            ("qwen", json!({"enable_thinking":false})),
            ("zai", json!({"thinking":{"type":"disabled"}})),
            ("openrouter", json!({"reasoning":{"effort":"none"}})),
            ("together", json!({"reasoning":{"enabled":false}})),
            ("ant-ling", json!({})),
        ] {
            for enabled in [Some(false), None] {
                assert_eq!(
                    configured(format).parameters(&json!({}), true, enabled),
                    expected,
                    "{format}"
                );
            }
        }
        assert_eq!(
            configured("openrouter").parameters(
                &json!({"reasoning_effort":"disabled"}),
                true,
                Some(false)
            ),
            json!({"reasoning":{"effort":"disabled"}})
        );
        for format in ["zai", "together"] {
            assert!(configured(format)
                .parameters(&json!({"reasoning_effort":"none"}), true, Some(false))
                .get("reasoning_effort")
                .is_none());
        }
    }

    #[test]
    fn nested_reasoning_keeps_mapped_effort_when_top_level_effort_is_unsupported() {
        for format in ["openrouter", "ant-ling"] {
            let compat: Compat = serde_json::from_value(
                json!({"thinkingFormat":format,"supportsReasoningEffort":false}),
            )
            .unwrap();
            assert_eq!(
                compat.parameters(&json!({"reasoning_effort":"max"}), true, Some(true)),
                json!({"reasoning":{"effort":"max"}})
            );
        }
        let compat: Compat =
            serde_json::from_value(json!({"thinkingFormat":"zai","supportsReasoningEffort":false}))
                .unwrap();
        assert_eq!(
            compat.parameters(&json!({"reasoning_effort":"high"}), true, Some(true)),
            json!({"thinking":{"type":"enabled","clear_thinking":false}})
        );
    }

    #[test]
    fn zai_tool_stream_is_explicit_and_only_sent_with_nonempty_tools() {
        for enabled in [false, true] {
            let compat: Compat = serde_json::from_value(json!({"zaiToolStream":enabled})).unwrap();
            assert!(compat.validate(Protocol::Completions).is_ok());
            assert!(compat.validate(Protocol::Anthropic).is_err());
            for tools in [
                None,
                Some(json!([])),
                Some(json!([{"type":"function","function":{"name":"read"}}])),
            ] {
                let mut request = json!({"messages":[]});
                if let Some(tools) = &tools {
                    request["tools"] = tools.clone();
                }
                let actual = compat.request(request, false, false);
                assert_eq!(
                    actual.get("tool_stream"),
                    (enabled
                        && tools
                            .as_ref()
                            .is_some_and(|rows| !rows.as_array().unwrap().is_empty()))
                    .then_some(&json!(true))
                );
            }
        }
    }

    #[test]
    fn unknown_formats_and_unrecognized_compat_fields_still_fail() {
        assert!(configured("quantum")
            .validate(Protocol::Completions)
            .is_err());
        assert!(
            serde_json::from_value::<Compat>(json!({"thinkingFormat":"qwen","unknown":true}))
                .is_err()
        );
        assert!(serde_json::from_value::<Compat>(json!({"zaiToolStream":"true"})).is_err());
    }
}

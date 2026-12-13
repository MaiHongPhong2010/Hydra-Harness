//! Exact title-provider policy and framing, independent of conversation requests.

use super::session_log::{invalid, MAX_SAFE_INTEGER};
use serde_json::{json, Value};
use std::io;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Mode {
    FirstPrompt,
    AllPrompts,
}

impl Mode {
    pub fn id(self) -> &'static str {
        match self {
            Self::FirstPrompt => "session-title-first-prompt-llm",
            Self::AllPrompts => "session-title-all-prompts-llm",
        }
    }

    pub fn namespace(self) -> &'static str {
        self.id()
    }
}

#[derive(Clone)]
pub(super) struct Config {
    pub target_words: u64,
    pub target_cjk_characters: u64,
    pub max_input_bytes: usize,
    pub max_tokens: u64,
    pub timeout_ms: u64,
    pub route: Option<(String, String)>,
}

impl Config {
    pub fn defaults() -> Value {
        json!({"targetWords":5,"targetCjkCharacters":10,"maxInputBytes":4096,"maxOutputTokens":64,"timeoutMs":60000})
    }

    pub fn schema() -> Value {
        let number = json!({"type":"number","min":1,"max":MAX_SAFE_INTEGER,"step":1});
        let timeout = json!({"type":"number","min":1,"max":2_147_483_647_u64,"step":1});
        json!({"targetWords":number,"targetCjkCharacters":number,"maxInputBytes":number,
            "maxOutputTokens":number,"timeoutMs":timeout,"provider":{"type":"string"},"model":{"type":"string"}})
    }

    pub fn parse(value: &Value) -> io::Result<Self> {
        let fields = value
            .as_object()
            .ok_or_else(|| invalid("session-title-llm settings must be a mapping"))?;
        if fields.keys().any(|key| {
            !matches!(
                key.as_str(),
                "targetWords"
                    | "targetCjkCharacters"
                    | "maxInputBytes"
                    | "maxOutputTokens"
                    | "timeoutMs"
                    | "provider"
                    | "model"
            )
        }) {
            return Err(invalid("unknown session-title-llm setting"));
        }
        let defaults = Self::defaults();
        let positive = |key: &str| {
            super::usage::number(value.get(key).or_else(|| defaults.get(key)))?
                .filter(|count| *count > 0)
                .ok_or_else(|| invalid("session-title-llm limits must be positive safe integers"))
        };
        let timeout_ms = positive("timeoutMs")?;
        if timeout_ms > 2_147_483_647 {
            return Err(invalid("session-title-llm timeoutMs exceeds 2147483647"));
        }
        let route = match (fields.get("provider"), fields.get("model")) {
            (None, None) => None,
            (Some(provider), Some(model)) => {
                let text = |value: &Value| {
                    value
                        .as_str()
                        .filter(|text| !text.is_empty())
                        .map(str::to_owned)
                        .ok_or_else(|| {
                            invalid("session-title-llm route must contain nonempty strings")
                        })
                };
                Some((text(provider)?, text(model)?))
            }
            _ => {
                return Err(invalid(
                    "session-title-llm provider and model must be supplied together",
                ))
            }
        };
        Ok(Self {
            target_words: positive("targetWords")?,
            target_cjk_characters: positive("targetCjkCharacters")?,
            max_input_bytes: usize::try_from(positive("maxInputBytes")?)
                .map_err(|_| invalid("session-title-llm maxInputBytes exceeds this platform"))?,
            max_tokens: positive("maxOutputTokens")?,
            timeout_ms,
            route,
        })
    }

    pub fn system(&self) -> String {
        format!(
            "Create a concise title for an AI coding-assistant session from the supplied human messages.\n\
             Return only the title on one line, **in plain text of natural language**, with no quotes, prefix, explanation, Markdown, XML, or terminal control codes. No code is allowed.\n\
             Use the language of the messages.\n\
             Aim for about {} words in non-CJK languages or {} CJK characters.",
            self.target_words, self.target_cjk_characters
        )
    }

    /// Keep source text and sequence citations exact; oversized framed input is refused.
    pub fn frame(&self, messages: &[(u64, String)]) -> io::Result<String> {
        if messages.is_empty() {
            return Err(invalid(
                "session-title-llm requires at least one source message",
            ));
        }
        let messages: Vec<_> = messages
            .iter()
            .map(|(seq, text)| json!({"seq":seq,"text":text}))
            .collect();
        let input = format!(
            "Generate the session title from this JSON array of human messages:\n{}",
            serde_json::to_string(&messages)?
        );
        if input.len() > self.max_input_bytes {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "session-title-llm input is {} bytes, exceeding maxInputBytes {}",
                    input.len(),
                    self.max_input_bytes
                ),
            ));
        }
        Ok(input)
    }
}

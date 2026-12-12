//! Typed preset persona sections and strict one-pass prompt-template interpolation.

use serde_json::Value;
use std::{fmt, io};

pub(super) const NAMESPACE: &str = "persona";
pub(super) const PERSONA_PREFIX_SECTION: &str = "deployment:persona-prefix";
pub(super) const PERSONA_SUFFIX_SECTION: &str = "deployment:persona-suffix";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Config {
    pub prefix: String,
    pub suffix: String,
    pub complete: bool,
    pub include_runtime_context: bool,
}
impl Config {
    pub fn parse(value: &Value) -> io::Result<Self> {
        let fields = value
            .as_object()
            .ok_or_else(|| invalid("configuration must be an object"))?;
        if fields.keys().any(|key| {
            ![
                "prefix",
                "text",
                "suffix",
                "complete",
                "includeRuntimeContext",
            ]
            .contains(&key.as_str())
        }) {
            return Err(invalid("configuration contains an unknown field"));
        }
        let prefix = match (fields.get("prefix"), fields.get("text")) {
            (Some(_), Some(_)) => {
                return Err(invalid("prefix and legacy text cannot both be supplied"))
            }
            (Some(value), None) | (None, Some(value)) => value
                .as_str()
                .ok_or_else(|| invalid("prefix must be a string"))?
                .to_owned(),
            (None, None) => return Err(invalid("prefix is required")),
        };
        let suffix = fields
            .get("suffix")
            .map(|value| {
                value
                    .as_str()
                    .map(str::to_owned)
                    .ok_or_else(|| invalid("suffix must be a string"))
            })
            .transpose()?
            .unwrap_or_default();
        let complete = fields
            .get("complete")
            .map(|value| {
                value
                    .as_bool()
                    .ok_or_else(|| invalid("complete must be a boolean"))
            })
            .transpose()?
            .unwrap_or(false);
        let include_runtime_context = fields
            .get("includeRuntimeContext")
            .map(|value| {
                value
                    .as_bool()
                    .ok_or_else(|| invalid("includeRuntimeContext must be a boolean"))
            })
            .transpose()?
            .unwrap_or(true);
        Ok(Self {
            prefix,
            suffix,
            complete,
            include_runtime_context,
        })
    }
    pub fn render(&self, variables: &Variables<'_>) -> Result<Rendered, Error> {
        let prefix = trim(&interpolate(
            &self.prefix,
            PERSONA_PREFIX_SECTION,
            variables,
        )?)
        .to_owned();
        let suffix = if self.complete {
            String::new()
        } else {
            trim(&interpolate(
                &self.suffix,
                PERSONA_SUFFIX_SECTION,
                variables,
            )?)
            .to_owned()
        };
        Ok(Rendered {
            prefix,
            suffix,
            complete: self.complete,
            include_runtime_context: self.include_runtime_context,
        })
    }
}
fn invalid(message: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        format!("{NAMESPACE}: {message}"),
    )
}

/// Effective selected provider/model aliases and the Session's legacy cwd variable.
pub(super) struct Variables<'a> {
    pub provider: Option<&'a str>,
    pub model: Option<&'a str>,
    pub cwd: Option<&'a str>,
}
impl Variables<'_> {
    fn get(&self, name: &str) -> Option<Option<&str>> {
        match name {
            "provider" => Some(self.provider),
            "model" => Some(self.model),
            "cwd" => Some(self.cwd),
            _ => None,
        }
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Rendered {
    pub prefix: String,
    pub suffix: String,
    pub complete: bool,
    pub include_runtime_context: bool,
}
impl Rendered {
    /// Assemble only system sections; the owner independently admits required runtime context and ordinary messages.
    pub fn assemble(&self, sections: &[&str]) -> String {
        if self.complete {
            return self.prefix.clone();
        }
        std::iter::once(self.prefix.as_str())
            .chain(sections.iter().copied())
            .chain(std::iter::once(self.suffix.as_str()))
            .map(trim)
            .filter(|text| !text.is_empty())
            .collect::<Vec<_>>()
            .join("\n\n")
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Error {
    pub message: String,
}
impl fmt::Display for Error {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}
impl std::error::Error for Error {}
fn fail(message: String) -> Error {
    Error { message }
}
fn variable_name(value: &str) -> bool {
    value.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
        && value
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
}
fn interpolate(text: &str, section: &str, variables: &Variables<'_>) -> Result<String, Error> {
    let mut rendered = String::new();
    let mut last = 0;
    while let Some(offset) = text[last..].find("{{") {
        let open = last + offset;
        let tail = &text[open + 2..];
        let Some(close) = tail.find("}}") else {
            rendered.push_str(&text[last..open + 2]);
            last = open + 2;
            continue;
        };
        let name = &tail[..close];
        if name.contains(['{', '}']) {
            return Err(fail(format!("malformed prompt variable reference in section {section:?} (references are complete simple {{{{name}}}} groups)")));
        }
        if !variable_name(name) {
            return Err(fail(format!("malformed prompt variable reference in section {section:?} (variable names match ^[a-z][a-z0-9_]*$)")));
        }
        let reference = ["{{", name, "}}"].concat();
        let registered=variables.get(name).ok_or_else(||fail(format!("unknown prompt variable {reference:?} in section {section:?}; registered variables: provider, model, cwd")))?;
        let value=registered.ok_or_else(||fail(format!("prompt variable {reference:?} has no value for this assembly (section {section:?})")))?;
        rendered.push_str(&text[last..open]);
        rendered.push_str(value);
        last = open + 2 + close + 2;
    }
    rendered.push_str(&text[last..]);
    Ok(rendered)
}
fn trim(value: &str) -> &str {
    value.trim_matches(|character|matches!(character,'\u{0009}'..='\u{000d}'|'\u{0020}'|'\u{00a0}'|'\u{1680}'|'\u{2000}'..='\u{200a}'|'\u{2028}'|'\u{2029}'|'\u{202f}'|'\u{205f}'|'\u{3000}'|'\u{feff}'))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    fn variables() -> Variables<'static> {
        Variables {
            provider: Some("selected-provider"),
            model: Some("sent-model-alias"),
            cwd: Some("C:/work"),
        }
    }
    #[test]
    fn defaults_require_a_prefix_and_legacy_text_is_an_exclusive_alias() {
        let mut value = json!({"suffix":"","complete":false,"includeRuntimeContext":true});
        assert!(Config::parse(&value).is_err());
        value["prefix"] = json!("");
        let config = Config::parse(&value).unwrap();
        assert_eq!(config.prefix, "");
        assert_eq!(config.suffix, "");
        assert!(!config.complete);
        assert!(config.include_runtime_context);
        let legacy = Config::parse(
            &json!({"text":"Legacy identity","complete":true,"includeRuntimeContext":false}),
        )
        .unwrap();
        assert_eq!(legacy.prefix, "Legacy identity");
        assert!(legacy.complete);
        assert!(!legacy.include_runtime_context);
        for value in [
            json!(null),
            json!([]),
            json!({}),
            json!({"prefix":null}),
            json!({"text":3}),
            json!({"prefix":"x","text":"x"}),
            json!({"prefix":"x","suffix":null}),
            json!({"prefix":"x","complete":1}),
            json!({"prefix":"x","includeRuntimeContext":null}),
            json!({"prefix":"x","unexpected":true}),
        ] {
            assert!(Config::parse(&value).is_err(), "{value}");
        }
    }
    #[test]
    fn rendered_sections_use_effective_aliases_trim_and_place_suffix_last() {
        let config=Config::parse(&json!({"prefix":"  {{provider}} uses {{model}} in {{cwd}}.  ","suffix":"\u{feff}Suffix\u{feff}"})).unwrap();
        let rendered = config.render(&variables()).unwrap();
        assert_eq!(
            rendered.prefix,
            "selected-provider uses sent-model-alias in C:/work."
        );
        assert_eq!(rendered.suffix, "Suffix");
        assert_eq!(
            rendered.assemble(&["  Runtime guidance  ", ""]),
            "selected-provider uses sent-model-alias in C:/work.\n\nRuntime guidance\n\nSuffix"
        );
        let empty = Config::parse(&json!({"prefix":" \n ","suffix":""}))
            .unwrap()
            .render(&variables())
            .unwrap();
        assert_eq!(empty.assemble(&["Body"]), "Body");
    }
    #[test]
    fn complete_prefix_bypasses_suffix_errors_and_cannot_gain_other_sections() {
        let config = Config::parse(
            &json!({"prefix":"Only {{model}}.","suffix":"{{not_registered}}","complete":true}),
        )
        .unwrap();
        let rendered = config.render(&variables()).unwrap();
        assert_eq!(
            rendered.assemble(&["Tool guidance", "Runtime guidance"]),
            "Only sent-model-alias."
        );
        assert_eq!(rendered.suffix, "");
        assert!(rendered.include_runtime_context);
        let config =
            Config::parse(&json!({"prefix":"","complete":true,"includeRuntimeContext":false}))
                .unwrap();
        let rendered = config.render(&variables()).unwrap();
        assert_eq!(rendered.assemble(&["Other"]), "");
        assert!(!rendered.include_runtime_context);
    }
    #[test]
    fn templates_reject_malformed_unknown_and_undefined_groups_without_rescanning_values() {
        for template in [
            "{{}}",
            "{{ model }}",
            "{{Model}}",
            "{{model.name}}",
            "{{model{}}",
            "{{{model}}}",
            "{{unknown}}",
            "{{constructor}}",
        ] {
            let config = Config::parse(&json!({"prefix":template})).unwrap();
            assert!(config.render(&variables()).is_err(), "{template}");
        }
        let config = Config::parse(&json!({"prefix":"{{model}}"})).unwrap();
        let missing = Variables {
            provider: Some("p"),
            model: None,
            cwd: None,
        };
        let error = config.render(&missing).unwrap_err();
        assert!(error.message.contains("{{model}}"));
        assert!(error.message.contains("has no value"));
        let replacement = Variables {
            provider: None,
            model: Some("{{unknown}}"),
            cwd: None,
        };
        assert_eq!(config.render(&replacement).unwrap().prefix, "{{unknown}}");
        assert_eq!(
            Config::parse(&json!({"prefix":"Lone {{ unfinished {{ again"}))
                .unwrap()
                .render(&variables())
                .unwrap()
                .prefix,
            "Lone {{ unfinished {{ again"
        );
        assert_eq!(
            Config::parse(&json!({"prefix":"Orphan }} remains."}))
                .unwrap()
                .render(&variables())
                .unwrap()
                .prefix,
            "Orphan }} remains."
        );
    }
}

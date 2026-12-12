//! Pure metadata admission for Host-reserved generated Creation bundles.
//!
//! Mirrors the insert/identity checks in DeepSeek's pinned generated-bundle.ts.
//! This stage neither resolves JavaScript exports nor checks contained built files,
//! portable links, installation or mounting. Those stages must finish before use.
//! Cordis recognizes literal `__jsExpr` objects as executable expressions, so these
//! are forbidden even when no YAML tag was used to construct them.

use serde::{
    de::{MapAccess, SeqAccess, Visitor},
    Deserialize, Deserializer,
};
use serde_json::Number;
use std::{collections::BTreeSet, fmt};
use yaml_rust2::{
    parser::{Event, Parser},
    scanner::{Scanner, TScalarStyle, TokenType},
    yaml::Hash,
    Yaml,
};

const PATCH: &str = "./cordis.patch.yml";
const MAX_DEPTH: usize = 48;

/// JSON with source-ordered object properties, including nested export conditions.
/// Duplicate keys replace their earlier value without changing the key's position.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum ExportValue {
    Null,
    Bool(bool),
    Number(Number),
    String(String),
    Array(Vec<ExportValue>),
    Object(Vec<(String, ExportValue)>),
}

impl ExportValue {
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::String(value) => Some(value),
            _ => None,
        }
    }

    pub fn as_object(&self) -> Option<&[(String, Self)]> {
        match self {
            Self::Object(value) => Some(value),
            _ => None,
        }
    }

    pub fn get(&self, key: &str) -> Option<&Self> {
        self.as_object()?
            .iter()
            .find(|(name, _)| name == key)
            .map(|(_, value)| value)
    }
}

impl<'de> Deserialize<'de> for ExportValue {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct OrderedJson;
        impl<'de> Visitor<'de> for OrderedJson {
            type Value = ExportValue;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a JSON value")
            }

            fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                Ok(ExportValue::Null)
            }
            fn visit_bool<E: serde::de::Error>(self, value: bool) -> Result<Self::Value, E> {
                Ok(ExportValue::Bool(value))
            }
            fn visit_i64<E: serde::de::Error>(self, value: i64) -> Result<Self::Value, E> {
                Ok(ExportValue::Number(value.into()))
            }
            fn visit_u64<E: serde::de::Error>(self, value: u64) -> Result<Self::Value, E> {
                Ok(ExportValue::Number(value.into()))
            }
            fn visit_f64<E: serde::de::Error>(self, value: f64) -> Result<Self::Value, E> {
                Number::from_f64(value)
                    .map(ExportValue::Number)
                    .ok_or_else(|| E::custom("invalid JSON number"))
            }
            fn visit_str<E: serde::de::Error>(self, value: &str) -> Result<Self::Value, E> {
                Ok(ExportValue::String(value.into()))
            }
            fn visit_string<E: serde::de::Error>(self, value: String) -> Result<Self::Value, E> {
                Ok(ExportValue::String(value))
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut source: A) -> Result<Self::Value, A::Error> {
                let mut values = Vec::new();
                while let Some(value) = source.next_element()? {
                    values.push(value);
                }
                Ok(ExportValue::Array(values))
            }

            fn visit_map<A: MapAccess<'de>>(self, mut source: A) -> Result<Self::Value, A::Error> {
                let mut values: Vec<(String, ExportValue)> = Vec::new();
                let mut positions: std::collections::BTreeMap<String, usize> =
                    std::collections::BTreeMap::new();
                while let Some((key, value)) = source.next_entry::<String, ExportValue>()? {
                    if let Some(&position) = positions.get(&key) {
                        values[position].1 = value;
                    } else {
                        positions.insert(key.clone(), values.len());
                        values.push((key, value));
                    }
                }
                Ok(ExportValue::Object(values))
            }
        }
        deserializer.deserialize_any(OrderedJson)
    }
}

/// Validated metadata only; `exports` remains untouched for JS package resolution.
pub(super) struct Manifest {
    pub name: String,
    pub version: String,
    pub main: Option<String>,
    pub exports: Option<ExportValue>,
    pub client: bool,
    pub rows: Vec<Row>,
}

pub(super) struct Row {
    pub id: String,
    pub name: String,
    /// Complete validated row mapping, including id/name and ordinary plugin options.
    pub options: Hash,
}

/// Context-free failures never contain package data, configuration or file paths.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Error {
    PackageJson,
    PackageMetadata,
    PatchYaml,
    UnsupportedYaml,
    PatchShape,
    ForeignContribution,
    DuplicateId,
}

impl fmt::Display for Error {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::PackageJson => "invalid generated package JSON",
            Self::PackageMetadata => "invalid generated package metadata",
            Self::PatchYaml => "invalid generated patch YAML",
            Self::UnsupportedYaml => "generated patches require plain YAML data",
            Self::PatchShape => "generated patches require nonempty root insert operations",
            Self::ForeignContribution => "generated rows must belong to their reserved package",
            Self::DuplicateId => "generated row IDs must be unique",
        })
    }
}

impl std::error::Error for Error {}

/// Validate exact reserved identity and own-package insert rows without executing code.
/// Missing exports and explicit JSON null remain distinct for the later JS resolver.
pub(super) fn validate(
    reserved_name: &str,
    package_json: &[u8],
    patch_yaml: &[u8],
) -> Result<Manifest, Error> {
    let package: ExportValue =
        serde_json::from_slice(package_json).map_err(|_| Error::PackageJson)?;
    package.as_object().ok_or(Error::PackageMetadata)?;
    if reserved_name.is_empty()
        || package.get("name").and_then(ExportValue::as_str) != Some(reserved_name)
    {
        return Err(Error::PackageMetadata);
    }
    let version = package
        .get("version")
        .and_then(ExportValue::as_str)
        .filter(|version| !version.is_empty())
        .ok_or(Error::PackageMetadata)?;
    let main = package
        .get("main")
        .map(|main| {
            main.as_str()
                .map(str::to_owned)
                .ok_or(Error::PackageMetadata)
        })
        .transpose()?;
    let dsh = package.get("dsh").ok_or(Error::PackageMetadata)?;
    let bundle = dsh.get("bundle").ok_or(Error::PackageMetadata)?;
    if bundle.get("patch").and_then(ExportValue::as_str) != Some(PATCH) {
        return Err(Error::PackageMetadata);
    }
    let client = match dsh.get("client") {
        None => false,
        Some(ExportValue::Object(_)) => true,
        Some(_) => return Err(Error::PackageMetadata),
    };
    let patch = std::str::from_utf8(patch_yaml).map_err(|_| Error::PatchYaml)?;
    let rows = inserted_rows(reserved_name, plain_yaml(patch)?)?;
    Ok(Manifest {
        name: reserved_name.into(),
        version: version.into(),
        main,
        exports: package.get("exports").cloned(),
        client,
        rows,
    })
}

fn inserted_rows(package: &str, patch: Yaml) -> Result<Vec<Row>, Error> {
    let Yaml::Array(operations) = patch else {
        return Err(Error::PatchShape);
    };
    if operations.is_empty() {
        return Err(Error::PatchShape);
    }
    let id_prefix = format!("{package}:");
    let module_prefix = format!("{package}/");
    let mut ids = BTreeSet::new();
    let mut rows = Vec::new();
    for operation in operations {
        let Yaml::Hash(mut operation) = operation else {
            return Err(Error::PatchShape);
        };
        if operation.len() != 1 {
            return Err(Error::PatchShape);
        }
        let Some(Yaml::Array(insert)) = operation.remove(&Yaml::String("insert".into())) else {
            return Err(Error::PatchShape);
        };
        if insert.is_empty() {
            return Err(Error::PatchShape);
        }
        for row in insert {
            let Yaml::Hash(options) = row else {
                return Err(Error::PatchShape);
            };
            let id = text_field(&options, "id").ok_or(Error::PatchShape)?;
            let name = text_field(&options, "name").ok_or(Error::PatchShape)?;
            if let Some(group) = options.get(&Yaml::String("group".into())) {
                if group != &Yaml::Boolean(false) {
                    return Err(Error::PatchShape);
                }
            }
            if !id.starts_with(&id_prefix) || (name != package && !name.starts_with(&module_prefix))
            {
                return Err(Error::ForeignContribution);
            }
            if !ids.insert(id.to_owned()) {
                return Err(Error::DuplicateId);
            }
            rows.push(Row {
                id: id.into(),
                name: name.into(),
                options,
            });
        }
    }
    Ok(rows)
}

fn text_field<'a>(mapping: &'a Hash, name: &str) -> Option<&'a str> {
    match mapping.get(&Yaml::String(name.into()))? {
        Yaml::String(value) if !value.is_empty() => Some(value),
        _ => None,
    }
}

fn plain_yaml(input: &str) -> Result<Yaml, Error> {
    // Scanner tokens distinguish syntax from quoted or block scalar contents,
    // and expose directives that the event parser would otherwise consume.
    let mut scanner = Scanner::new(input.chars());
    for token in scanner.by_ref() {
        if matches!(
            token.1,
            TokenType::VersionDirective(..)
                | TokenType::TagDirective(..)
                | TokenType::Tag(..)
                | TokenType::Anchor(_)
                | TokenType::Alias(_)
        ) {
            return Err(Error::UnsupportedYaml);
        }
    }
    if scanner.get_error().is_some() {
        return Err(Error::PatchYaml);
    }
    let mut parser = Parser::new_from_str(input);
    if next(&mut parser)? != Event::StreamStart || next(&mut parser)? != Event::DocumentStart {
        return Err(Error::PatchYaml);
    }
    let value = read_node(&mut parser, 0)?;
    if next(&mut parser)? != Event::DocumentEnd || next(&mut parser)? != Event::StreamEnd {
        return Err(Error::PatchYaml);
    }
    Ok(value)
}

fn next<I: Iterator<Item = char>>(parser: &mut Parser<I>) -> Result<Event, Error> {
    parser
        .next_token()
        .map(|(event, _)| event)
        .map_err(|_| Error::PatchYaml)
}

fn at<I: Iterator<Item = char>>(parser: &mut Parser<I>, expected: &Event) -> Result<bool, Error> {
    parser
        .peek()
        .map(|(event, _)| event == expected)
        .map_err(|_| Error::PatchYaml)
}

fn read_node<I: Iterator<Item = char>>(
    parser: &mut Parser<I>,
    depth: usize,
) -> Result<Yaml, Error> {
    if depth > MAX_DEPTH {
        return Err(Error::UnsupportedYaml);
    }
    match next(parser)? {
        Event::Scalar(text, style, 0, None) => Ok(if style == TScalarStyle::Plain {
            Yaml::from_str(&text)
        } else {
            Yaml::String(text)
        }),
        Event::SequenceStart(0, None) => {
            let mut values = Vec::new();
            while !at(parser, &Event::SequenceEnd)? {
                values.push(read_node(parser, depth + 1)?);
            }
            next(parser)?;
            Ok(Yaml::Array(values))
        }
        Event::MappingStart(0, None) => {
            let mut mapping = Hash::new();
            while !at(parser, &Event::MappingEnd)? {
                let Yaml::String(key) = read_node(parser, depth + 1)? else {
                    return Err(Error::UnsupportedYaml);
                };
                // Cordis evaluates __jsExpr objects regardless of their YAML syntax.
                // Merge keys would introduce a second interpretation of row fields.
                if key == "__jsExpr" || key == "<<" {
                    return Err(Error::UnsupportedYaml);
                }
                let key = Yaml::String(key);
                if mapping.contains_key(&key) {
                    return Err(Error::UnsupportedYaml);
                }
                let value = read_node(parser, depth + 1)?;
                mapping.insert(key, value);
            }
            next(parser)?;
            Ok(Yaml::Hash(mapping))
        }
        Event::Alias(_)
        | Event::Scalar(..)
        | Event::SequenceStart(..)
        | Event::MappingStart(..) => Err(Error::UnsupportedYaml),
        _ => Err(Error::PatchYaml),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    const NAME: &str = "@generated/example";
    const PATCH_TEXT: &str =
        "- insert:\n  - id: '@generated/example:main'\n    name: '@generated/example'\n";

    fn package() -> Value {
        json!({ "name": NAME, "version": "0.0.1", "dsh": {"bundle": {"patch": PATCH}} })
    }

    fn check(package: Value, patch: &str) -> Result<Manifest, Error> {
        validate(
            NAME,
            &serde_json::to_vec(&package).unwrap(),
            patch.as_bytes(),
        )
    }

    fn rejected(result: Result<Manifest, Error>, expected: Error) {
        assert!(matches!(result, Err(error) if error == expected));
    }

    #[test]
    fn retains_metadata_and_ordinary_plain_options_without_resolving_entries() {
        let mut package = package();
        package["main"] = json!("./not-checked-here.js");
        package["exports"] = json!({".": {"import": ["./first.mjs", "./second.js"], "custom": null}, "./*": "./lib/*.js"});
        package["dsh"]["client"] = json!({"custom": true});
        let expected_exports: ExportValue =
            serde_json::from_value(package["exports"].clone()).unwrap();
        let patch = "- insert:\n  - id: '@generated/example:main'\n    name: '@generated/example/subpath'\n    group: false\n    disabled: true\n    config:\n      path: './ordinary-plugin-data.yml'\n      include: true\n      text: '!js *literal %YAML'\n      values: [null, false, 1, 2.5, .inf, '1']\n";
        let result = check(package, patch).unwrap();
        assert_eq!(result.name, NAME);
        assert_eq!(result.version, "0.0.1");
        assert_eq!(result.main.as_deref(), Some("./not-checked-here.js"));
        assert_eq!(result.exports, Some(expected_exports));
        assert!(result.client);
        assert_eq!(result.rows.len(), 1);
        assert_eq!(result.rows[0].id, "@generated/example:main");
        assert_eq!(result.rows[0].name, "@generated/example/subpath");
        assert!(result.rows[0]
            .options
            .contains_key(&Yaml::String("config".into())));
    }

    #[test]
    fn package_identity_patch_and_optional_types_are_checked() {
        let mut candidate = package();
        candidate["name"] = json!("@generated/foreign");
        rejected(check(candidate, PATCH_TEXT), Error::PackageMetadata);
        for version in [json!(""), Value::Null, json!(1)] {
            let mut candidate = package();
            candidate["version"] = version;
            rejected(check(candidate, PATCH_TEXT), Error::PackageMetadata);
        }
        for patch in ["cordis.patch.yml", "../cordis.patch.yml"] {
            let mut candidate = package();
            candidate["dsh"]["bundle"]["patch"] = json!(patch);
            rejected(check(candidate, PATCH_TEXT), Error::PackageMetadata);
        }
        for client in [Value::Null, json!([]), json!(true)] {
            let mut candidate = package();
            candidate["dsh"]["client"] = client;
            rejected(check(candidate, PATCH_TEXT), Error::PackageMetadata);
        }
        let mut candidate = package();
        candidate["main"] = Value::Null;
        rejected(check(candidate, PATCH_TEXT), Error::PackageMetadata);
        assert!(validate(NAME, b"not-json", PATCH_TEXT.as_bytes()).is_err());
    }

    #[test]
    fn exports_remain_unrestricted_and_missing_differs_from_null() {
        assert!(check(package(), PATCH_TEXT).unwrap().exports.is_none());
        for exports in [
            Value::Null,
            json!("./entry.js"),
            json!(["./entry.js"]),
            json!(false),
            json!({"unknown-condition": "./entry.js"}),
        ] {
            let mut candidate = package();
            candidate["exports"] = exports.clone();
            let expected: ExportValue = serde_json::from_value(exports).unwrap();
            assert_eq!(
                check(candidate, PATCH_TEXT).unwrap().exports,
                Some(expected)
            );
        }
    }

    #[test]
    fn conditional_export_declaration_order_and_nested_arrays_are_retained() {
        fn parsed(exports: &str) -> ExportValue {
            let source = format!(
                r#"{{"name":"@generated/example","version":"0.0.1","dsh":{{"bundle":{{"patch":"./cordis.patch.yml"}}}},"exports":{exports}}}"#
            );
            validate(NAME, source.as_bytes(), PATCH_TEXT.as_bytes())
                .unwrap()
                .exports
                .unwrap()
        }
        let default_first = parsed(r#"{".":{"default":"./fallback.js","node":"./node.js"}}"#);
        let node_first = parsed(r#"{".":{"node":"./node.js","default":"./fallback.js"}}"#);
        let keys = |value: &ExportValue| {
            value
                .get(".")
                .unwrap()
                .as_object()
                .unwrap()
                .iter()
                .map(|(key, _)| key.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(keys(&default_first), vec!["default", "node"]);
        assert_eq!(keys(&node_first), vec!["node", "default"]);
        assert_ne!(default_first, node_first);
        let nested = parsed(
            r#"[{"node":[null,{"default":"./first.js","import":"./second.js"}],"default":false},["./third.js",7,true]]"#,
        );
        let ExportValue::Array(top) = nested else {
            panic!("expected export array");
        };
        let ExportValue::Array(branch) = top[0].get("node").unwrap() else {
            panic!("expected nested branch array");
        };
        assert_eq!(branch[0], ExportValue::Null);
        let branch_keys: Vec<_> = branch[1]
            .as_object()
            .unwrap()
            .iter()
            .map(|(key, _)| key.as_str())
            .collect();
        assert_eq!(branch_keys, vec!["default", "import"]);
        assert_eq!(
            top[1],
            ExportValue::Array(vec![
                ExportValue::String("./third.js".into()),
                ExportValue::Number(7.into()),
                ExportValue::Bool(true)
            ])
        );
        let duplicate = parsed(r#"{"default":"./old.js","node":"./node.js","default":"./new.js"}"#);
        let object = duplicate.as_object().unwrap();
        assert_eq!(
            object
                .iter()
                .map(|(key, _)| key.as_str())
                .collect::<Vec<_>>(),
            vec!["default", "node"]
        );
        assert_eq!(duplicate.get("default").unwrap().as_str(), Some("./new.js"));
    }

    #[test]
    fn only_nonempty_root_inserts_and_non_group_rows_are_accepted() {
        for patch in [
            "[]",
            "{}",
            "- insert: []",
            "- id: foreign\n  disabled: true",
            "- insert: []\n  id: foreign",
        ] {
            rejected(check(package(), patch), Error::PatchShape);
        }
        for group in ["true", "null", "'false'"] {
            rejected(
                check(package(), &format!("{PATCH_TEXT}    group: {group}\n")),
                Error::PatchShape,
            );
        }
        assert!(check(package(), &format!("{PATCH_TEXT}    group: false\n")).is_ok());
    }

    #[test]
    fn exact_package_prefixes_and_cross_operation_id_uniqueness_are_enforced() {
        rejected(
            check(
                package(),
                &PATCH_TEXT.replace("example:main", "example-other:main"),
            ),
            Error::ForeignContribution,
        );
        rejected(
            check(
                package(),
                &PATCH_TEXT.replace(
                    "name: '@generated/example'",
                    "name: '@generated/example-other'",
                ),
            ),
            Error::ForeignContribution,
        );
        assert!(check(
            package(),
            &PATCH_TEXT.replace(
                "name: '@generated/example'",
                "name: '@generated/example/client'"
            )
        )
        .is_ok());
        rejected(
            check(package(), &format!("{PATCH_TEXT}{PATCH_TEXT}")),
            Error::DuplicateId,
        );
    }

    #[test]
    fn yaml_syntax_cannot_smuggle_aliases_tags_directives_or_duplicate_keys() {
        for patch in [
            format!("{PATCH_TEXT}    config: &item {{value: 1}}\n"),
            format!("{PATCH_TEXT}    config: *item\n"),
            format!("{PATCH_TEXT}    config: !!js private-marker\n"),
            format!("{PATCH_TEXT}    config: !<tag:yaml.org,2002:str> private-marker\n"),
            format!("%YAML 1.2\n---\n{PATCH_TEXT}"),
            format!("%OTHER private-marker\n---\n{PATCH_TEXT}"),
            format!("{PATCH_TEXT}    name: private-marker\n"),
            format!("{PATCH_TEXT}    config: {{key: 1, \"k\\u0065y\": 2}}\n"),
            format!("{PATCH_TEXT}    config: {{\"__js\\u0045xpr\": private-marker}}\n"),
            format!("{PATCH_TEXT}    config: {{'<<': {{name: private-marker}}}}\n"),
        ] {
            rejected(check(package(), &patch), Error::UnsupportedYaml);
        }
        rejected(
            check(package(), &format!("{PATCH_TEXT}---\n{PATCH_TEXT}")),
            Error::PatchYaml,
        );
        let invalid = validate(
            NAME,
            &serde_json::to_vec(&package()).unwrap(),
            b"private-marker: [",
        )
        .err()
        .unwrap();
        assert!(!invalid.to_string().contains("private-marker"));
    }
}

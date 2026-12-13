//! Admit an explicitly declared web client registration from a captured Creator package.
//!
//! The checked outer script only registers its deferred factory; this is not a
//! JavaScript sandbox. Publishing a factory still trusts its browser code. Package
//! dependencies must also be present in the Host's visible packaged client graph.

use super::{creation_bundle_artifact::Artifact, creation_bundle_entries::EntryKind};
use hyper::body::Bytes;
use oxc::{
    allocator::Allocator,
    ast::ast::{
        Argument, BindingPattern, CallExpression, Expression, FormalParameters, ObjectPropertyKind,
        PropertyKey, PropertyKind, Statement,
    },
    parser::Parser,
    semantic::SemanticBuilder,
    span::SourceType,
};
use serde_json::Value;
use std::{collections::BTreeSet, io};

const MAX_CLIENT_BYTES: usize = 16 * 1024 * 1024;
const MAX_DEPENDENCIES: usize = 64;
const MAX_PACKAGE_NAME: usize = 214;

/// Exact static module table from packages/client/web/src/platform.ts and seed.ts.
const SEED_MODULES: &[&str] = &[
    "react",
    "react/jsx-runtime",
    "react-dom",
    "react-dom/client",
    "@hydraharness/cordis",
    "@hydraharness/harness-client-ui-slots",
    "@hydraharness/harness-client-ui-primitives",
];

pub(super) fn is_seed_module(request: &str) -> bool {
    SEED_MODULES.contains(&request)
}

pub(super) struct ClientEntry {
    pub bytes: Bytes,
    pub inject: Vec<String>,
    pub external: Vec<String>,
}

/// Extract an opted-in web factory; old unwrapped ESM candidates remain unserved.
/// This reads immutable captured nodes and never evaluates package or client code.
pub(super) fn from_artifact(artifact: &Artifact) -> io::Result<Option<ClientEntry>> {
    let package: Value =
        serde_json::from_slice(artifact.file_bytes("package.json")?).map_err(|_| invalid())?;
    let Some(client) = package.get("dsh").and_then(|dsh| dsh.get("client")) else {
        return Ok(None);
    };
    let Some(client) = client.as_object() else {
        return Err(invalid());
    };
    if client.get("platform").and_then(Value::as_str) != Some("web") {
        return Ok(None);
    }
    let mut entries = artifact
        .entries
        .iter()
        .filter(|entry| entry.kind == EntryKind::Client);
    let entry = entries.next().ok_or_else(invalid)?;
    if entries.next().is_some() {
        return Err(invalid());
    }
    let bytes = artifact.file_bytes(&entry.target)?;
    if bytes.len() > MAX_CLIENT_BYTES {
        return Err(invalid());
    }
    let source = std::str::from_utf8(bytes).map_err(|_| invalid())?;
    if !registration(source, &artifact.name)? {
        return Ok(None);
    }
    let inject = dependencies(client.get("inject"), false)?;
    let external = dependencies(client.get("external"), true)?;
    Ok(Some(ClientEntry {
        bytes: Bytes::copy_from_slice(bytes),
        inject,
        external,
    }))
}

fn dependencies(value: Option<&Value>, external: bool) -> io::Result<Vec<String>> {
    let Some(value) = value else {
        return Ok(Vec::new());
    };
    let values = value.as_array().ok_or_else(invalid)?;
    if values.len() > MAX_DEPENDENCIES {
        return Err(invalid());
    }
    let mut seen = BTreeSet::new();
    let mut output = Vec::new();
    for value in values {
        let value = value.as_str().ok_or_else(invalid)?;
        if !package_id(value) && !(external && is_seed_module(value)) {
            return Err(invalid());
        }
        if seen.insert(value) {
            output.push(value.into());
        }
    }
    Ok(output)
}

fn package_id(value: &str) -> bool {
    if value.len() > MAX_PACKAGE_NAME {
        return false;
    }
    let Some(package) = value.strip_prefix("@hydraharness/") else {
        return false;
    };
    let package = package.strip_suffix("/client").unwrap_or(package);
    let mut bytes = package.bytes();
    bytes
        .next()
        .is_some_and(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
        && bytes.all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || b"._-".contains(&byte)
        })
}

fn registration(source: &str, package: &str) -> io::Result<bool> {
    let allocator = Allocator::default();
    let parsed = Parser::new(&allocator, source, SourceType::mjs()).parse();
    if !parsed.diagnostics.is_empty() {
        return Err(invalid());
    }
    let program = parsed.program;
    let semantic = SemanticBuilder::new()
        .with_check_syntax_error(true)
        .build(&program);
    if !semantic.diagnostics.is_empty() {
        return Err(invalid());
    }
    let has_registration = program.body.iter().any(|statement| match statement {
        Statement::ExpressionStatement(statement) => loader_call(&statement.expression).is_some(),
        _ => false,
    });
    if !has_registration
        && program.body.iter().any(|statement| {
            matches!(
                statement,
                Statement::ImportDeclaration(_)
                    | Statement::ExportAllDeclaration(_)
                    | Statement::ExportDefaultDeclaration(_)
                    | Statement::ExportNamedDeclaration(_)
            )
        })
    {
        return Ok(false);
    }
    if program
        .directives
        .iter()
        .any(|directive| directive.expression.value != "use strict")
    {
        return Err(invalid());
    }
    let mut statements = program
        .body
        .iter()
        .filter(|statement| !matches!(statement, Statement::EmptyStatement(_)));
    let Some(Statement::ExpressionStatement(statement)) = statements.next() else {
        return Err(invalid());
    };
    if statements.next().is_some() {
        return Err(invalid());
    }
    let call = loader_call(&statement.expression).ok_or_else(invalid)?;
    let [Argument::ObjectExpression(object)] = call.arguments.as_slice() else {
        return Err(invalid());
    };
    if object.properties.len() != 2 {
        return Err(invalid());
    }
    let mut id = false;
    let mut factory = false;
    for property in &object.properties {
        let ObjectPropertyKind::ObjectProperty(property) = property else {
            return Err(invalid());
        };
        if property.kind != PropertyKind::Init
            || property.computed
            || property.method
            || property.shorthand
        {
            return Err(invalid());
        }
        let key = match &property.key {
            PropertyKey::StaticIdentifier(key) => key.name.as_str(),
            PropertyKey::StringLiteral(key) => key.value.as_str(),
            _ => return Err(invalid()),
        };
        match key {
            "id" if !id => {
                if !matches!(expression(&property.value), Expression::StringLiteral(value) if value.value == package)
                {
                    return Err(invalid());
                }
                id = true;
            }
            "factory" if !factory => {
                let valid = match expression(&property.value) {
                    Expression::ArrowFunctionExpression(function) => {
                        !function.r#async && parameters(&function.params)
                    }
                    Expression::FunctionExpression(function) => {
                        !function.r#async
                            && !function.generator
                            && function.body.is_some()
                            && parameters(&function.params)
                    }
                    _ => false,
                };
                if !valid {
                    return Err(invalid());
                }
                factory = true;
            }
            _ => return Err(invalid()),
        }
    }
    if !id || !factory {
        return Err(invalid());
    }
    // The Host serves registrations as classic scripts. A module parse alone
    // would admit module-only expressions inside the otherwise deferred factory.
    let allocator = Allocator::default();
    let classic = Parser::new(&allocator, source, SourceType::script()).parse();
    if !classic.diagnostics.is_empty() {
        return Err(invalid());
    }
    let semantic = SemanticBuilder::new()
        .with_check_syntax_error(true)
        .build(&classic.program);
    if !semantic.diagnostics.is_empty() {
        return Err(invalid());
    }
    Ok(true)
}

fn parameters(parameters: &FormalParameters<'_>) -> bool {
    if parameters.rest.is_some() {
        return false;
    }
    matches!(parameters.items.as_slice(), [parameter] if parameter.initializer.is_none()
        && matches!(&parameter.pattern, BindingPattern::BindingIdentifier(identifier) if identifier.name == "require"))
}

fn expression<'a, 'b>(mut value: &'b Expression<'a>) -> &'b Expression<'a> {
    while let Expression::ParenthesizedExpression(parenthesis) = value {
        value = &parenthesis.expression;
    }
    value
}

fn loader_call<'a, 'b>(value: &'b Expression<'a>) -> Option<&'b CallExpression<'a>> {
    let Expression::CallExpression(call) = expression(value) else {
        return None;
    };
    if call.optional {
        return None;
    }
    let Expression::StaticMemberExpression(load) = expression(&call.callee) else {
        return None;
    };
    if load.optional || load.property.name != "load" {
        return None;
    }
    let Expression::StaticMemberExpression(loader) = expression(&load.object) else {
        return None;
    };
    if loader.optional || loader.property.name != "__ModuleLoader__" {
        return None;
    }
    matches!(expression(&loader.object), Expression::Identifier(window) if window.name == "window")
        .then_some(call)
}

fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "generated web client entry is invalid",
    )
}

#[cfg(test)]
mod tests {
    use super::super::{creation_bundle_artifact::Node, creation_bundle_entries::Entry};
    use super::*;
    use serde_json::json;
    use std::collections::BTreeMap;

    const NAME: &str = "@dsh-local/client-fixture";
    fn wrapper(factory: &str) -> String {
        format!("window.__ModuleLoader__.load({{ id: {NAME:?}, factory: {factory} }});")
    }
    fn artifact(source: &[u8], client: Value) -> Artifact {
        let package = json!({"name":NAME,"dsh":{"client":client}}).to_string();
        Artifact {
            name: NAME.into(),
            version: "1".into(),
            digest: String::new(),
            entries: vec![Entry {
                kind: EntryKind::Client,
                row_id: None,
                specifier: format!("{NAME}/client"),
                target: "./client.js".into(),
            }],
            nodes: BTreeMap::from([
                (
                    "package.json".into(),
                    Node::File {
                        bytes: package.into_bytes(),
                        executable: false,
                    },
                ),
                (
                    "client.js".into(),
                    Node::File {
                        bytes: source.to_vec(),
                        executable: false,
                    },
                ),
            ]),
        }
    }

    #[test]
    fn admits_shipped_arrow_and_function_factories_without_evaluating_body() {
        for factory in ["(require) => { var module = {exports:{}}; var exports = module.exports; return module.exports; }", "function(require) { throw new Error('must not evaluate'); }"] {
            let source = wrapper(factory);
            let artifact = artifact(source.as_bytes(), json!({"platform":"web", "inject":["@hydraharness/harness-client-runtime", "@hydraharness/harness-client-runtime"], "external":["react", "@hydraharness/harness-client-runtime/client", "react"]}));
            let result = from_artifact(&artifact).unwrap().unwrap();
            assert_eq!(result.bytes.as_ref(), source.as_bytes());
            assert_eq!(result.inject, vec!["@hydraharness/harness-client-runtime"]);
            assert_eq!(result.external, vec!["react", "@hydraharness/harness-client-runtime/client"]);
        }
    }

    #[test]
    fn missing_platform_or_plain_esm_remains_unserved() {
        let source = wrapper("(require) => ({})");
        assert!(from_artifact(&artifact(source.as_bytes(), json!({})))
            .unwrap()
            .is_none());
        assert!(from_artifact(&artifact(
            b"export default function () {}",
            json!({"platform":"web"})
        ))
        .unwrap()
        .is_none());
        assert!(
            from_artifact(&artifact(source.as_bytes(), json!({"platform":"other"})))
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn rejects_wrong_id_or_additional_registration_and_top_level_effects() {
        let valid = wrapper("(require) => ({})");
        for source in [
            valid.replace(NAME, "@dsh-local/foreign"),
            format!("{valid}{valid}"),
            format!("window.foreign(); {valid}"),
            format!("{valid}\nexport default 1;"),
            "window.__ModuleLoader__.load({id: 'broken', factory: ".into(),
        ] {
            assert!(
                from_artifact(&artifact(source.as_bytes(), json!({"platform":"web"}))).is_err()
            );
        }
    }

    #[test]
    fn classic_script_registration_rejects_module_only_factory_expressions() {
        let source = wrapper("(require) => { return import.meta.url; }");
        assert!(from_artifact(&artifact(source.as_bytes(), json!({"platform":"web"}))).is_err());
        assert!(from_artifact(&artifact(
            b"export default import.meta.url;",
            json!({"platform":"web"})
        ))
        .unwrap()
        .is_none());
    }

    #[test]
    fn rejects_dynamic_registration_properties_and_eager_factory_calls() {
        for source in [
            format!("window.__ModuleLoader__.load({{id: {NAME:?}, factory: makeFactory()}})"),
            format!("window.__ModuleLoader__.load({{id: {NAME:?}, get factory() {{ return require; }} }})"),
            format!("window.__ModuleLoader__.load({{id: {NAME:?}, ['factory']: (require)=>{{}} }})"),
            format!("window.__ModuleLoader__.load({{id: {NAME:?}, factory: async (require)=>{{}} }})"),
            format!("window.__ModuleLoader__.load({{id: {NAME:?}, factory: (require=sideEffect())=>{{}} }})"),
            format!("window.__ModuleLoader__.load({{id: {NAME:?}, factory: (require)=>{{}}, ...other }})"),
        ] { assert!(from_artifact(&artifact(source.as_bytes(), json!({"platform":"web"}))).is_err()); }
    }

    #[test]
    fn limits_dependencies_to_packaged_names_and_exact_external_seeds() {
        let source = wrapper("(require) => ({})");
        for client in [
            json!({"platform":"web","inject":["react"]}),
            json!({"platform":"web","external":["@dsh-local/peer"]}),
            json!({"platform":"web","external":["@hydraharness/pkg/../other"]}),
            json!({"platform":"web","external":["react/unknown"]}),
            json!({"platform":"web","inject":"@hydraharness/pkg"}),
            json!({"platform":"web","external":[false]}),
            json!({"platform":"web","external":vec!["react";65]}),
        ] {
            assert!(from_artifact(&artifact(source.as_bytes(), client)).is_err());
        }
        for seed in SEED_MODULES {
            assert!(is_seed_module(seed));
        }
        assert!(!is_seed_module("react/unknown"));
        assert!(!is_seed_module(
            "@hydraharness/harness-client-runtime/client"
        ));
    }

    #[test]
    fn rejects_invalid_utf8_and_oversized_sources() {
        assert!(from_artifact(&artifact(&[0xff], json!({"platform":"web"}))).is_err());
        assert!(from_artifact(&artifact(
            &vec![b' '; MAX_CLIENT_BYTES + 1],
            json!({"platform":"web"})
        ))
        .is_err());
    }
}

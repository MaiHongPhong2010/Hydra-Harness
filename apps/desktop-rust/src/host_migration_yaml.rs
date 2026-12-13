//! Read Cordis patch YAML without evaluating expressions or exposing values in diagnostics.

use std::{collections::BTreeMap, io};
use yaml_rust2::{
    parser::{Event, Parser, Tag},
    scanner::TScalarStyle,
    Yaml,
};

pub(super) const MAX_DEPTH: usize = 48;

#[derive(Clone, Default, PartialEq)]
pub(super) enum Node {
    #[default]
    Null,
    Bool(bool),
    Text(String),
    Expression(String),
    Integer(i64),
    Real(String),
    Map(BTreeMap<String, Node>),
    List(Vec<Node>),
}

pub(super) fn patches(input: &str) -> io::Result<Vec<Node>> {
    let mut parser = Parser::new_from_str(input);
    if next(&mut parser)? != Event::StreamStart || next(&mut parser)? != Event::DocumentStart {
        return Err(invalid("expected a YAML patch document"));
    }
    let Node::List(rows) = read_node(&mut parser, 0)? else {
        return Err(invalid("expected a top-level YAML patch array"));
    };
    if next(&mut parser)? != Event::DocumentEnd || next(&mut parser)? != Event::StreamEnd {
        return Err(invalid("expected exactly one YAML patch document"));
    }
    Ok(rows)
}

fn next<I: Iterator<Item = char>>(parser: &mut Parser<I>) -> io::Result<Event> {
    parser
        .next_token()
        .map(|(event, _)| event)
        .map_err(|error| invalid(format!("invalid YAML at line {}", error.marker().line())))
}

fn read_node<I: Iterator<Item = char>>(parser: &mut Parser<I>, depth: usize) -> io::Result<Node> {
    if depth > MAX_DEPTH {
        return Err(invalid("YAML nesting limit exceeded"));
    }
    match next(parser)? {
        Event::Scalar(text, style, _, tag) => scalar(text, style, tag),
        Event::SequenceStart(_, None) => {
            let mut rows = Vec::new();
            while !at(parser, &Event::SequenceEnd)? {
                rows.push(read_node(parser, depth + 1)?);
            }
            next(parser)?;
            Ok(Node::List(rows))
        }
        Event::MappingStart(_, None) => {
            let mut rows = BTreeMap::new();
            while !at(parser, &Event::MappingEnd)? {
                let Node::Text(key) = read_node(parser, depth + 1)? else {
                    return Err(invalid("YAML patch mapping keys must be strings"));
                };
                if rows.contains_key(&key) {
                    return Err(invalid("duplicate YAML patch mapping key"));
                }
                rows.insert(key, read_node(parser, depth + 1)?);
            }
            next(parser)?;
            Ok(Node::Map(rows))
        }
        Event::Alias(_) => Err(invalid(
            "YAML aliases need manual conversion before migration",
        )),
        _ => Err(invalid("unsupported YAML patch node")),
    }
}

fn at<I: Iterator<Item = char>>(parser: &mut Parser<I>, expected: &Event) -> io::Result<bool> {
    parser
        .peek()
        .map(|(event, _)| event == expected)
        .map_err(|error| invalid(format!("invalid YAML at line {}", error.marker().line())))
}

fn scalar(text: String, style: TScalarStyle, tag: Option<Tag>) -> io::Result<Node> {
    if let Some(tag) = tag {
        if tag.handle == "tag:yaml.org,2002:" || tag.handle == "!!" {
            return match tag.suffix.as_str() {
                "js" => Ok(Node::Expression(text)),
                "str" => Ok(Node::Text(text)),
                "null" if matches!(Yaml::from_str(&text), Yaml::Null) => Ok(Node::Null),
                "bool" => match Yaml::from_str(&text) {
                    Yaml::Boolean(value) => Ok(Node::Bool(value)),
                    _ => Err(invalid("invalid !!bool scalar")),
                },
                "int" => match Yaml::from_str(&text) {
                    Yaml::Integer(value) => Ok(Node::Integer(value)),
                    _ => Err(invalid("invalid !!int scalar")),
                },
                "float" => match Yaml::from_str(&text) {
                    Yaml::Integer(_) | Yaml::Real(_) => Ok(Node::Real(text)),
                    _ => Err(invalid("invalid !!float scalar")),
                },
                _ => Err(invalid("unsupported YAML scalar tag in patch")),
            };
        }
        return Err(invalid("unsupported YAML scalar tag in patch"));
    }
    if style == TScalarStyle::Plain {
        return Ok(match Yaml::from_str(&text) {
            Yaml::Null => Node::Null,
            Yaml::Boolean(value) => Node::Bool(value),
            Yaml::Integer(value) => Node::Integer(value),
            Yaml::Real(value) => Node::Real(value),
            _ => Node::Text(text),
        });
    }
    Ok(Node::Text(text))
}

pub(super) fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_numeric_kinds_and_quoted_scalars() {
        let rows =
            patches("- [0, -42, 0x20, 1.25, 6.02e23, !!float 4, '1.25', !!str 42]\n").unwrap();
        let Node::List(values) = &rows[0] else {
            panic!("expected a scalar list")
        };
        assert!(
            matches!(&values[..], [Node::Integer(0), Node::Integer(-42), Node::Integer(32), Node::Real(decimal), Node::Real(exponent), Node::Real(explicit), Node::Text(quoted), Node::Text(text)]
            if decimal == "1.25" && exponent == "6.02e23" && explicit == "4" && quoted == "1.25" && text == "42")
        );
    }

    #[test]
    fn retains_nonfinite_numbers_and_expressions_without_evaluating_them() {
        let rows = patches("- [.nan, .inf, !!js process.env.PRIVATE_VALUE]\n").unwrap();
        let Node::List(values) = &rows[0] else {
            panic!("expected a scalar list")
        };
        assert!(
            matches!(&values[..], [Node::Real(nan), Node::Real(infinity), Node::Expression(expression)]
            if nan == ".nan" && infinity == ".inf" && expression == "process.env.PRIVATE_VALUE")
        );
    }

    #[test]
    fn malformed_explicit_numeric_tags_do_not_disclose_the_value() {
        for tag in ["int", "float"] {
            let error = match patches(&format!("- !!{tag} private-value-marker\n")) {
                Ok(_) => panic!("invalid numeric tag accepted"),
                Err(error) => error,
            };
            assert!(!error.to_string().contains("private-value-marker"));
        }
    }
}

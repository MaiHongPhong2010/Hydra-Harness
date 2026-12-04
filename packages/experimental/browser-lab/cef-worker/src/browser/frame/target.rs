//! Parses the target vocabulary shared by the standard Browser tools.

use super::{Json, inspection::main_node_for_ref};

const MAX_FRAME_DEPTH: usize = 8;

pub(in crate::browser) enum Target {
    Observed(i64),
    Framed {
        view: u64,
        node: i64,
    },
    Name(String),
    Css {
        frames: Vec<String>,
        selector: String,
    },
}

impl Target {
    pub(in crate::browser) fn parse(tab: i32, args: &Json) -> Result<Self, String> {
        if !args["index"].is_null() {
            return args["index"]
                .as_i64()
                .filter(|index| *index > 0)
                .map(Self::Observed)
                .ok_or_else(|| "Expected a valid observed Browser index".into());
        }
        if !args["target"].is_null() {
            let target = bounded_text(&args["target"])
                .ok_or("Expected an observed reference or CSS selector")?;
            if let Some(reference) = target
                .strip_prefix('e')
                .and_then(|id| id.parse::<u64>().ok())
                .filter(|id| *id > 0)
            {
                return main_node_for_ref(tab, reference).map(Self::Observed);
            }
            if let Some((view, node)) = target
                .strip_prefix('f')
                .and_then(|rest| rest.split_once('e'))
                && let (Ok(view), Ok(node)) = (view.parse::<u64>(), node.parse::<i64>())
                && view > 0
                && node > 0
            {
                return Ok(Self::Framed { view, node });
            }
            let mut segments: Vec<_> = target
                .split(">>")
                .map(|part| part.trim().to_owned())
                .collect();
            if segments.iter().any(String::is_empty) || segments.len() > MAX_FRAME_DEPTH + 1 {
                return Err(
                    "Expected a CSS selector and at most eight valid iframe selectors".into(),
                );
            }
            let selector = segments.pop().expect("split always returns a selector");
            return Ok(Self::Css {
                frames: segments,
                selector,
            });
        }
        bounded_text(&args["name"])
            .map(|name| Self::Name(name.to_owned()))
            .ok_or_else(|| "Expected an observed index, name, or unique CSS selector".into())
    }
}

fn bounded_text(value: &Json) -> Option<&str> {
    value
        .as_str()
        .map(str::trim)
        .filter(|text| !text.is_empty() && text.len() <= 2_048)
}

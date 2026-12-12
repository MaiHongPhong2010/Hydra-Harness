//! Literal action-card fences from one finalized assistant text block.

use serde_json::{Map, Value};

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Proposal {
    pub action: String,
    pub title: String,
    pub brief: String,
    pub details: Map<String, Value>,
}

struct OpenFence<'a> {
    marker: u8,
    length: usize,
    indent: usize,
    closing_indent: usize,
    content: Option<Vec<&'a str>>,
}

impl<'a> OpenFence<'a> {
    fn closes(&self, line: &str) -> bool {
        let Some(line) = regexp_line(line) else {
            return false;
        };
        let spaces = leading_spaces(line);
        if spaces > self.closing_indent {
            return false;
        }
        let rest = &line.as_bytes()[spaces..];
        let count = rest.iter().take_while(|&&byte| byte == self.marker).count();
        count >= self.length
            && rest[count..]
                .iter()
                .all(|byte| matches!(byte, b' ' | b'\t'))
    }

    fn push(&mut self, line: &'a str) {
        if let Some(content) = &mut self.content {
            content.push(&line[leading_spaces(line).min(self.indent)..]);
        }
    }

    fn proposal(self) -> Option<Proposal> {
        parse(&self.content?.join("\n"))
    }
}

/// Find the first valid card in one text block, independently of neighboring blocks.
/// Other-language fences mask nested markers; unclosed fences extend to the end.
/// The caller owns finalized-text selection, turn admission, and session eligibility.
pub(super) fn first(text: &str) -> Option<Proposal> {
    let mut fence: Option<OpenFence<'_>> = None;
    let mut lines = text.split('\n').peekable();
    while let Some(raw) = lines.next() {
        let line = if lines.peek().is_some() {
            raw.strip_suffix('\r').unwrap_or(raw)
        } else {
            raw
        };
        if fence.as_ref().is_some_and(|open| open.closes(line)) {
            if let Some(proposal) = fence.take().and_then(OpenFence::proposal) {
                return Some(proposal);
            }
        } else if let Some(open) = &mut fence {
            open.push(line);
        } else {
            fence = opened(line);
        }
    }
    fence.and_then(OpenFence::proposal)
}

fn leading_spaces(text: &str) -> usize {
    text.as_bytes()
        .iter()
        .take_while(|&&byte| byte == b' ')
        .count()
}

// The upstream non-multiline expression rejects remaining JavaScript line terminators.
fn regexp_line(line: &str) -> Option<&str> {
    (!line.contains(['\r', '\u{2028}', '\u{2029}'])).then_some(line)
}

fn opened(line: &str) -> Option<OpenFence<'_>> {
    let line = regexp_line(line)?;
    let indent = leading_spaces(line);
    if indent > 3 {
        return None;
    }
    let rest = &line.as_bytes()[indent..];
    let marker_end = if matches!(rest.first(), Some(b'-' | b'+' | b'*')) {
        Some(1)
    } else {
        let digits = rest.iter().take_while(|byte| byte.is_ascii_digit()).count();
        (digits > 0 && digits <= 9 && matches!(rest.get(digits), Some(b'.' | b')')))
            .then_some(digits + 1)
    };
    let item_width = marker_end.and_then(|end| {
        let spaces = rest[end..].iter().take_while(|&&byte| byte == b' ').count();
        (1..=4).contains(&spaces).then_some(end + spaces)
    });
    let width = indent + item_width.unwrap_or(0);
    let rest = &line.as_bytes()[width..];
    let marker = *rest.first()?;
    if !matches!(marker, b'`' | b'~') {
        return None;
    }
    let length = rest.iter().take_while(|&&byte| byte == marker).count();
    if length < 3 {
        return None;
    }
    let info = &line[width + length..];
    if marker == b'`' && info.contains('`') {
        return None;
    }
    let info = info.trim_matches(ecma_whitespace);
    let end = info
        .bytes()
        .take_while(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
        .count();
    let card = info[..end].eq_ignore_ascii_case("action-card");
    Some(OpenFence {
        marker,
        length,
        indent: width,
        closing_indent: if item_width.is_some() { width + 3 } else { 3 },
        content: card.then(Vec::new),
    })
}

fn ecma_whitespace(character: char) -> bool {
    matches!(
        character,
        '\u{0009}'..='\u{000d}'
            | '\u{0020}'
            | '\u{00a0}'
            | '\u{1680}'
            | '\u{2000}'..='\u{200a}'
            | '\u{2028}'
            | '\u{2029}'
            | '\u{202f}'
            | '\u{205f}'
            | '\u{3000}'
            | '\u{feff}'
    )
}

fn parse(text: &str) -> Option<Proposal> {
    // Default serde_json limits reject malformed, non-finite, or excessively nested model JSON.
    let Value::Object(mut fields) = serde_json::from_str::<Value>(text).ok()? else {
        return None;
    };
    let Value::String(action) = fields.remove("action")? else {
        return None;
    };
    let Value::String(title) = fields.remove("title")? else {
        return None;
    };
    let Value::String(brief) = fields.remove("brief")? else {
        return None;
    };
    let Value::Object(details) = fields.remove("details")? else {
        return None;
    };
    let title = title.trim_matches(ecma_whitespace);
    let brief = brief.trim_matches(ecma_whitespace);
    if action.is_empty() || title.is_empty() || brief.is_empty() {
        return None;
    }
    Some(Proposal {
        action,
        title: title.to_owned(),
        brief: brief.to_owned(),
        details,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn card(title: &str) -> String {
        json!({"action":"test_action","title":title,"brief":"Keep count visible","details":{"value":"a"}}).to_string()
    }

    fn block(body: &str) -> String {
        format!("```action-card\n{body}\n```")
    }

    fn fences(text: &str) -> Vec<String> {
        let mut result = Vec::new();
        let mut fence: Option<OpenFence<'_>> = None;
        let mut lines = text.split('\n').peekable();
        while let Some(raw) = lines.next() {
            let line = if lines.peek().is_some() {
                raw.strip_suffix('\r').unwrap_or(raw)
            } else {
                raw
            };
            if fence.as_ref().is_some_and(|open| open.closes(line)) {
                if let Some(content) = fence.take().and_then(|open| open.content) {
                    result.push(content.join("\n"));
                }
            } else if let Some(open) = &mut fence {
                open.push(line);
            } else {
                fence = opened(line);
            }
        }
        if let Some(content) = fence.and_then(|open| open.content) {
            result.push(content.join("\n"));
        }
        result
    }

    #[test]
    fn reads_top_level_markers_and_client_language_prefix_in_text_order() {
        for (text, expected) in [
            (
                "Answer.\n\n```action-card\n{\"a\":1}\n```\n",
                vec!["{\"a\":1}"],
            ),
            (
                "x\n~~~~ Action-Card extra words\n{\"b\":2}\n~~~~\nafter",
                vec!["{\"b\":2}"],
            ),
            ("```action-card{\"c\":3}\n{\"c\":3}\n```", vec!["{\"c\":3}"]),
            ("```action-card\r\n{\"d\":4}\r\n```", vec!["{\"d\":4}"]),
            (
                "```action-card\n1\n```\ntext\n```action-card\n2\n```",
                vec!["1", "2"],
            ),
        ] {
            assert_eq!(fences(text), expected);
        }
    }

    #[test]
    fn outdents_content_and_accepts_unclosed_fences() {
        assert_eq!(
            fences("  ```action-card\n  {\"a\":1}\n    {\"b\":2}\n   ```"),
            ["{\"a\":1}\n  {\"b\":2}"]
        );
        assert_eq!(
            fences("text\n```action-card\n{\"open\":true}"),
            ["{\"open\":true}"]
        );
        assert_eq!(
            fences("````action-card\n{\"a\":1}\n```\n````"),
            ["{\"a\":1}\n```"]
        );
        assert_eq!(
            first(&format!("```action-card\n{}", card("Open")))
                .unwrap()
                .title,
            "Open"
        );
    }

    #[test]
    fn list_item_markers_set_content_column_and_closing_indent() {
        for (text, expected) in [
            (
                "- ```json\n  {\"a\":1}\n  ```\n\nText.\n\n```action-card\n{\"b\":2}\n```",
                "{\"b\":2}",
            ),
            (
                "10. ```action-card\n    {\"c\":3}\n       ```\nafter",
                "{\"c\":3}",
            ),
            (
                "- ```action-card\n  {\"d\":4}\n      ```\n  ```",
                "{\"d\":4}\n    ```",
            ),
            (
                "1. Step\n   ```action-card\n   {\"e\":5}\n   ```",
                "{\"e\":5}",
            ),
        ] {
            assert_eq!(fences(text), [expected]);
        }
        for marker in ["- ", "+ ", "* ", "1) ", "123456789. ", "  2.    "] {
            assert_eq!(
                first(&format!("{marker}```action-card\n{}", card("List")))
                    .unwrap()
                    .title,
                "List"
            );
        }
        assert!(fences("1234567890. ```action-card\n{}\n```").is_empty());
        assert!(fences("-     ```action-card\n{}\n```").is_empty());
    }

    #[test]
    fn ignores_other_languages_nested_fences_quotes_and_deep_indentation() {
        for text in [
            "No card here.",
            "action-card mentioned in prose only",
            "```json\n{\"action-card\":true}\n```",
            "```action-cards\n{}\n```",
            "````md\n```action-card\n{\"e\":5}\n```\n````",
            "    ```action-card\n    {\"f\":6}\n    ```",
            "- Item\n  - Nested\n    ```action-card\n    {\"f\":6}\n    ```",
            "> ```action-card\n> {\"h\":8}\n> ```",
            "```action-card `x`\n{\"g\":7}\n```",
            "\t```action-card\n{}\n```",
            "```action\\-card\n{}\n```",
            "```action&#45;card\n{}\n```",
        ] {
            assert!(fences(text).is_empty(), "{text:?}");
        }
        assert!(first(&format!("````md\n{}\n````", block(&card("Nested")))).is_none());
        assert_eq!(
            first(&format!("```json\n{{}}\n```\n{}", block(&card("Later"))))
                .unwrap()
                .title,
            "Later"
        );
    }

    #[test]
    fn selects_first_valid_json_object_and_trims_only_title_and_brief() {
        let text = format!(
            "{}\n{}\n{}\n{}",
            block("{broken"),
            block(&card(" ")),
            block(&card("  Second  ")),
            block(&card("Later"))
        );
        assert_eq!(first(&text).unwrap().title, "Second");
        let body = json!({"action":"  ","title":"\u{feff}Title\u{a0}","brief":"\t Brief \n","details":{"literal":"  keep\r\n> @x  ","nested":[null,true,1,{"x":"y"}]},"unknown":1});
        let proposal = first(&block(&body.to_string())).unwrap();
        assert_eq!(proposal.action, "  ");
        assert_eq!(proposal.title, "Title");
        assert_eq!(proposal.brief, "Brief");
        assert_eq!(
            proposal.details,
            body["details"].as_object().unwrap().clone()
        );
        assert_eq!(first(&block(&card("\u{0085}"))).unwrap().title, "\u{0085}");
    }

    #[test]
    fn rejects_missing_wrong_typed_blank_and_non_json_fields() {
        for body in [
            "null",
            "[]",
            "1",
            "{}",
            "{broken",
            "{\"action\":\"x\",\"title\":\"a\",\"brief\":\"b\",\"details\":{}} trailing",
            r#"{"action":"","title":"a","brief":"b","details":{}}"#,
            r#"{"action":1,"title":"a","brief":"b","details":{}}"#,
            r#"{"action":"x","title":"a","brief":"","details":{}}"#,
            r#"{"action":"x","title":"a","brief":"b","details":[]}"#,
            r#"{"action":"x","title":"a","brief":"b","details":{"n":1e999}}"#,
            r#"{"action":"x","title":"a","brief":"b","details":{"s":"\ud800"}}"#,
        ] {
            assert!(first(&block(body)).is_none(), "{body:?}");
        }
        assert!(first(&block(&card("\u{feff}\u{3000}\n"))).is_none());
    }

    #[test]
    fn matches_javascript_language_and_line_ending_rules() {
        assert_eq!(fences("~~~\u{feff}ACTION-CARD!\nbody\n~~~\t "), ["body"]);
        assert_eq!(fences("```action-card\r\nbody\r\n```\r"), ["body\n```\r"]);
        assert!(fences("```action-card\u{2028}\nbody\n```").is_empty());
        assert!(fences("```action-card\u{2028}extra\nbody\n```").is_empty());
        assert!(fences("```action-card\rtext\nbody\n```").is_empty());
        assert!(fences("١. ```action-card\nbody\n```").is_empty());
    }
}

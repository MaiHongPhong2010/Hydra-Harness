//! Literal token-phrase search over the selected, unshadowed conversation surface.

use super::context::Context;
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    cmp::Ordering,
    io,
    sync::atomic::{AtomicBool, Ordering as AtomicOrdering},
};
use unicode_general_category::{get_general_category, GeneralCategory};
use unicode_normalization::UnicodeNormalization;

const RESULT_LIMIT: usize = 20;
const QUERY_LIMIT: usize = 500;
const SNIPPET_LIMIT: usize = 240;

pub(super) struct Query {
    tokens: Vec<String>,
}

#[derive(Deserialize)]
struct Request {
    query: String,
}

impl Query {
    pub fn parse(payload: &Value) -> Option<Self> {
        let request: Request = serde_json::from_value(payload.clone()).ok()?;
        let text = request.query.trim_matches(js_space);
        if text.is_empty() || text.encode_utf16().count() > QUERY_LIMIT || text.contains('\0') {
            return None;
        }
        let text = sanitize(text);
        Some(Self {
            tokens: tokenize(&text).into_iter().map(|token| token.key).collect(),
        })
    }
}

struct Token {
    key: String,
    start: usize,
    end: usize,
}

struct Hit {
    session: String,
    snippet: String,
    count: usize,
    length: usize,
    time: i64,
    seq: u64,
}

impl Hit {
    fn rank(&self, other: &Self) -> Ordering {
        other
            .count
            .cmp(&self.count)
            .then_with(|| self.length.cmp(&other.length))
            .then_with(|| other.time.cmp(&self.time))
            .then_with(|| self.session.cmp(&other.session))
            .then_with(|| other.seq.cmp(&self.seq))
    }
}

/// Search one finite Host-authorized corpus cut; cancellation never publishes partial results.
pub(super) fn search<I>(query: Query, corpus: I, cancelled: &AtomicBool) -> io::Result<Value>
where
    I: IntoIterator<Item = io::Result<(String, Vec<Value>)>>,
{
    let mut hits = Vec::new();
    check_cancelled(cancelled)?;
    if query.tokens.is_empty() {
        return Ok(json!({"items":[],"hasMore":false}));
    }
    for item in corpus {
        check_cancelled(cancelled)?;
        let (session, events) = item?;
        let mut best: Option<Hit> = None;
        for event in Context::replay(&events)?.visible_events() {
            check_cancelled(cancelled)?;
            let content = match event["type"].as_str() {
                Some("user/message") => &event["data"]["content"],
                Some("assistant/message") => &event["data"]["message"]["content"],
                _ => continue,
            };
            let mut parts = Vec::new();
            extract(content, &mut parts);
            let text = sanitize(&parts.join("\n"));
            let tokens = tokenize(&text);
            let mut ranges: Vec<(usize, usize)> = Vec::new();
            for phrase in tokens.windows(query.tokens.len()) {
                if phrase
                    .iter()
                    .map(|token| &token.key)
                    .eq(query.tokens.iter())
                {
                    let start = phrase[0].start;
                    let end = phrase.last().unwrap().end;
                    if let Some(previous) = ranges.last_mut().filter(|previous| previous.1 > start)
                    {
                        previous.1 = previous.1.max(end);
                    } else {
                        ranges.push((start, end));
                    }
                }
            }
            let Some((start, _)) = ranges.first().copied() else {
                continue;
            };
            let hit = Hit {
                session: session.clone(),
                snippet: snippet(&text, start),
                count: ranges.len(),
                length: text.chars().count(),
                time: event["time"].as_i64().unwrap(),
                seq: event["seq"].as_u64().unwrap(),
            };
            if best
                .as_ref()
                .is_none_or(|previous| hit.rank(previous).is_lt())
            {
                best = Some(hit);
            }
        }
        if let Some(hit) = best {
            hits.push(hit);
            hits.sort_by(Hit::rank);
            hits.truncate(RESULT_LIMIT + 1);
        }
    }
    hits.sort_by(Hit::rank);
    let more = hits.len() > RESULT_LIMIT;
    let items: Vec<_> = hits
        .into_iter()
        .take(RESULT_LIMIT)
        .map(|hit| json!({"sessionId":hit.session,"snippet":hit.snippet}))
        .collect();
    check_cancelled(cancelled)?;
    Ok(json!({"items":items,"hasMore":more}))
}

fn extract(content: &Value, parts: &mut Vec<String>) {
    let Some(blocks) = content.as_array() else {
        return;
    };
    for block in blocks {
        match block["type"].as_str() {
            Some("text") => add_part(&block["text"], parts),
            Some("tool-call") => {
                add_part(&block["name"], parts);
                add_part(&block["arguments"], parts);
            }
            Some("tool-result") => extract(&block["content"], parts),
            // Reasoning, attachment metadata and extensible blocks have no searchable text.
            _ => {}
        }
    }
}

fn add_part(value: &Value, parts: &mut Vec<String>) {
    if let Some(text) = value
        .as_str()
        .map(|text| text.trim_matches(js_space))
        .filter(|text| !text.is_empty())
    {
        parts.push(text.to_owned());
    }
}

fn sanitize(text: &str) -> String {
    text.chars()
        .map(|ch| {
            if matches!(ch, '\0' | '\u{fdd0}' | '\u{fdd1}') {
                '\u{fffd}'
            } else {
                ch
            }
        })
        .collect()
}

fn tokenize(text: &str) -> Vec<Token> {
    let mut tokens = Vec::new();
    let mut current: Option<(usize, String)> = None;
    for (index, ch) in text.char_indices() {
        let category = get_general_category(ch);
        let word = matches!(
            category,
            GeneralCategory::UppercaseLetter
                | GeneralCategory::LowercaseLetter
                | GeneralCategory::TitlecaseLetter
                | GeneralCategory::ModifierLetter
                | GeneralCategory::OtherLetter
                | GeneralCategory::DecimalNumber
                | GeneralCategory::LetterNumber
                | GeneralCategory::OtherNumber
                | GeneralCategory::PrivateUse
        );
        let mark = matches!(
            category,
            GeneralCategory::NonspacingMark
                | GeneralCategory::SpacingMark
                | GeneralCategory::EnclosingMark
        );
        if word || mark && current.is_some() {
            current
                .get_or_insert_with(|| (index, String::new()))
                .1
                .push(ch);
        } else if let Some((start, value)) = current.take() {
            tokens.push(Token {
                key: token_key(&value),
                start,
                end: index,
            });
        }
    }
    if let Some((start, value)) = current {
        tokens.push(Token {
            key: token_key(&value),
            start,
            end: text.len(),
        });
    }
    tokens
}

fn token_key(token: &str) -> String {
    // Modern decomposition also removes multi-accent Latin marks that SQLite unicode61's default preserves.
    token
        .nfd()
        .filter(|ch| {
            !matches!(
                get_general_category(*ch),
                GeneralCategory::NonspacingMark
                    | GeneralCategory::SpacingMark
                    | GeneralCategory::EnclosingMark
            )
        })
        .flat_map(char::to_lowercase)
        .map(|ch| match ch {
            '\u{3c2}' => '\u{3c3}',
            '\u{17f}' => 's',
            _ => ch,
        })
        .collect()
}

fn snippet(text: &str, match_byte: usize) -> String {
    let mut clean = Vec::new();
    let mut matched = None;
    for (index, ch) in text.char_indices() {
        if index == match_byte {
            matched = Some(clean.len());
        }
        if js_space(ch) {
            if !clean.is_empty() && clean.last() != Some(&' ') {
                clean.push(' ');
            }
        } else {
            clean.push(ch);
        }
    }
    if clean.last() == Some(&' ') {
        clean.pop();
    }
    if clean.len() <= SNIPPET_LIMIT {
        return clean.into_iter().collect();
    }
    let at = matched.unwrap_or_default().min(clean.len() - 1);
    let mut start = at.saturating_sub(SNIPPET_LIMIT / 3);
    let prefix = start > 0;
    let mut suffix = true;
    let mut length = SNIPPET_LIMIT - usize::from(prefix) - 1;
    if at >= start + length {
        start = at - length + 1;
    }
    let end = clean.len().min(start + length);
    if end == clean.len() {
        suffix = false;
        length = SNIPPET_LIMIT - usize::from(prefix);
        start = end.saturating_sub(length);
    }
    let end = clean.len().min(start + length);
    let mut result = String::new();
    if prefix {
        result.push('…');
    }
    result.extend(clean[start..end].iter());
    if suffix {
        result.push('…');
    }
    result
}

fn js_space(ch: char) -> bool {
    matches!(ch, '\u{9}'..='\u{d}' | '\u{20}' | '\u{a0}' | '\u{1680}' | '\u{2000}'..='\u{200a}'
        | '\u{2028}' | '\u{2029}' | '\u{202f}' | '\u{205f}' | '\u{3000}' | '\u{feff}')
}

pub(super) fn check_cancelled(cancelled: &AtomicBool) -> io::Result<()> {
    if cancelled.load(AtomicOrdering::Acquire) {
        Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "session search was aborted",
        ))
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn events(text: &str, time: u64) -> Vec<Value> {
        vec![
            json!({"type":"user/message","seq":0,"time":time,"surfaceOp":"append","data":{"content":[{"type":"text","text":text}],"source":{"kind":"user"}}}),
        ]
    }

    #[test]
    fn search_uses_literal_token_phrase_rank_and_unicode_safe_snippets() {
        let result = search(
            Query::parse(&json!({"query":"\u{feff} NEEDLE   term "})).unwrap(),
            vec![
                ("substring".into(), events("needles term", 9)),
                ("once".into(), events("needle term", 1)),
                ("twice".into(), events("needle term needle term", 0)),
            ]
            .into_iter()
            .map(Ok),
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(
            result,
            json!({"items":[{"sessionId":"twice","snippet":"needle term needle term"},{"sessionId":"once","snippet":"needle term"}],"hasMore":false})
        );
        let text = format!("{} needle {}", "😀".repeat(300), "終".repeat(300));
        let snippet = snippet(&text, text.find("needle").unwrap());
        assert_eq!(snippet.chars().count(), 240);
        assert!(snippet.starts_with('…') && snippet.ends_with('…') && snippet.contains("needle"));
        for value in ["", " ", "x\0y"] {
            assert!(Query::parse(&json!({"query":value})).is_none());
        }
        assert!(Query::parse(&json!({"query":"😀".repeat(251)})).is_none());
    }

    #[test]
    fn search_excludes_shadowed_reasoning_unknown_blocks_and_other_versions() {
        let mut raw = events("old secret needle", 1);
        raw.push(json!({"type":"user/message","seq":1,"time":2,"surfaceOp":{"op":"replace","start":0,"end":0},"data":{"source":{"kind":"plugin","plugin":"test"},"content":[{"type":"text","text":"current"},{"type":"reasoning","text":"needle"},{"type":"future","text":"needle"}]}}));
        let result = search(
            Query::parse(&json!({"query":"needle"})).unwrap(),
            vec![Ok(("one".into(), raw))],
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(result, json!({"items":[],"hasMore":false}));
        assert_eq!(token_key("CAFÉ"), token_key("cafe\u{301}"));
        assert!(search(
            Query::parse(&json!({"query":"needle"})).unwrap(),
            vec![],
            &AtomicBool::new(true)
        )
        .is_err());
    }
}

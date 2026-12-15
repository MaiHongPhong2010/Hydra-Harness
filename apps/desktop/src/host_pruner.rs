//! Optional model-free replacements of text-heavy tool results in the committed surface.

use serde_json::{json, Value};
use std::{collections::HashMap, io};

use super::{
    context::Context,
    session_log::{invalid, MAX_SAFE_INTEGER},
};

pub(super) const NAMESPACE: &str = "compaction-tool-result-pruner";
const MARKER: &str = "\n\n[... tool result middle pruned ...]\n\n";

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct Config {
    threshold: u64,
    head: u64,
    tail: u64,
}

impl Config {
    pub fn defaults() -> Value {
        json!({"thresholdChars":8192,"headChars":4096,"tailChars":1024})
    }
    pub fn schema() -> Value {
        let count = json!({"type":"number","min":0,"max":MAX_SAFE_INTEGER,"step":1});
        json!({"thresholdChars":{"type":"number","min":1,"max":MAX_SAFE_INTEGER,"step":1},"headChars":count,"tailChars":count})
    }
    pub fn parse(value: &Value) -> io::Result<Self> {
        let raw = value
            .as_object()
            .ok_or_else(|| invalid("tool-result pruning must be a mapping"))?;
        let defaults = Self::defaults();
        if raw.keys().any(|key| defaults.get(key).is_none()) {
            return Err(invalid("unknown tool-result pruning setting"));
        }
        let count = |key: &str| -> io::Result<u64> {
            let invalid_count =
                || invalid("pruning character budgets must be nonnegative safe integers");
            super::usage::number(Some(raw.get(key).unwrap_or(&defaults[key])))
                .map_err(|_| invalid_count())?
                .ok_or_else(invalid_count)
        };
        let config = Self {
            threshold: count("thresholdChars")?,
            head: count("headChars")?,
            tail: count("tailChars")?,
        };
        if config.threshold == 0
            || config.head + MARKER.chars().count() as u64 + config.tail > config.threshold
        {
            return Err(invalid(
                "pruning head, marker and tail must fit within the positive threshold",
            ));
        }
        Ok(config)
    }

    fn content(&self, blocks: &[Value]) -> io::Result<Option<Vec<Value>>> {
        let total = blocks
            .iter()
            .filter(|block| block["type"] == "text")
            .try_fold(0, |total, block| {
                block["text"]
                    .as_str()
                    .map(|text| total + text.chars().count() as u64)
                    .ok_or_else(|| invalid("pruned tool text must be a string"))
            })?;
        if total <= self.threshold {
            return Ok(None);
        }
        let end = total - self.tail;
        let mut consumed = 0;
        let mut marked = false;
        let mut output = Vec::with_capacity(blocks.len());
        for block in blocks {
            if block["type"] != "text" {
                output.push(block.clone());
                continue;
            }
            let text = block["text"].as_str().unwrap();
            let mut kept = String::new();
            for point in text.chars() {
                if consumed >= self.head && consumed < end {
                    if !marked {
                        kept.push_str(MARKER);
                        marked = true;
                    }
                } else {
                    kept.push(point);
                }
                consumed += 1;
            }
            if !kept.is_empty() {
                let mut replacement = block.clone();
                replacement["text"] = json!(kept);
                output.push(replacement);
            }
        }
        Ok(Some(output))
    }

    /// Preserve each tab's latest Browser snapshot unless that result failed.
    pub fn replacements(&self, context: &Context) -> io::Result<Vec<Replacement>> {
        let candidates: Vec<_> = context
            .nodes()
            .iter()
            .filter(|node| node.event["type"] == "tool/result")
            .collect();
        let referenced: std::collections::HashSet<_> = candidates
            .iter()
            .filter_map(|node| node.event["data"]["meta"]["mutation"]["baseSeq"].as_u64())
            .collect();
        let mut latest = HashMap::new();
        for node in &candidates {
            if let Some(tab) = browser_tab(&node.event) {
                latest.insert(tab, node.seq());
            }
        }
        let mut replacements = Vec::new();
        for node in candidates {
            if referenced.contains(&node.seq()) {
                continue;
            }
            let event = &node.event;
            let result = &event["data"]["message"]["content"][0];
            let failed = event["data"].get("error").is_some() || result["isError"] == true;
            if browser_tab(event).is_some_and(|tab| latest[&tab] == node.seq()) && !failed {
                continue;
            }
            let blocks = result["content"]
                .as_array()
                .ok_or_else(|| invalid("tool result content must be a list"))?;
            let Some(content) = self.content(blocks)? else {
                continue;
            };
            let mut data = event["data"].clone();
            data["message"]["content"][0]["content"] = json!(content);
            replacements.push(Replacement {
                seq: node.seq(),
                tokens: node.tokens,
                data,
            });
        }
        Ok(replacements)
    }
}

pub(super) struct Replacement {
    seq: u64,
    tokens: u64,
    data: Value,
}
impl Replacement {
    /// Retain as much of the initial request as possible when a suffix alone relieves pressure.
    pub fn preserve_prefix(replacements: &mut Vec<Self>, needed: u64) {
        let mut saved = 0u64;
        for i in (0..replacements.len()).rev() {
            let candidate = &replacements[i];
            let cost = super::context::estimate_message(&candidate.data["message"]);
            saved = saved.saturating_add(candidate.tokens.saturating_sub(cost));
            if saved >= needed {
                replacements.drain(..i);
                return;
            }
        }
    }

    pub fn rows(self) -> Vec<(&'static str, Value, Value)> {
        vec![
            (
                "compaction/prune",
                json!({"shadowedRange":{"start":self.seq,"end":self.seq},"shadowedSeqs":[self.seq],"shadowedTokenCount":self.tokens}),
                Value::Null,
            ),
            (
                "tool/result",
                self.data,
                json!({"surfaceOp":{"op":"replace","start":self.seq,"end":self.seq},"sourceEventSeqs":[self.seq]}),
            ),
        ]
    }
}

fn browser_tab(event: &Value) -> Option<String> {
    let browser = &event["data"]["meta"]["browser"];
    let tab = browser["tabId"].as_f64()?;
    browser["revision"].as_f64()?;
    browser["hash"].as_str()?;
    Some(if tab == 0.0 {
        "0".into()
    } else {
        tab.to_string()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mutation_pruning_preserves_the_longest_affordable_prefix() {
        let mut candidates: Vec<_> = (1..=3)
            .map(|seq| Replacement {
                seq,
                tokens: 104,
                data: json!({"message":{"content":[]}}),
            })
            .collect();
        Replacement::preserve_prefix(&mut candidates, 350);
        assert_eq!(candidates.len(), 3);
        Replacement::preserve_prefix(&mut candidates, 101);
        assert_eq!(candidates[0].seq, 2);
        Replacement::preserve_prefix(&mut candidates, 100);
        assert_eq!(candidates[0].seq, 3);
    }

    #[test]
    fn deepseek_default_threshold_preserves_exact_budget_and_prunes_unicode_code_points() {
        let config = Config::parse(&json!({})).unwrap();
        assert_eq!(
            Config::defaults(),
            json!({"thresholdChars":8192,"headChars":4096,"tailChars":1024})
        );
        assert_eq!(config, config.clone());
        for count in [0, 8191, 8192] {
            assert!(config
                .content(&[json!({"type":"text","text":"😀".repeat(count)})])
                .unwrap()
                .is_none());
        }
        let blocks = [
            json!({"type":"text","text":format!("{}尾", "😀".repeat(8192)),"annotations":{"retain":true}}),
        ];
        let pruned = config.content(&blocks).unwrap().unwrap();
        let expected = format!("{}{MARKER}{}尾", "😀".repeat(4096), "😀".repeat(1023));
        assert_eq!(
            pruned,
            [json!({"type":"text","text":expected,"annotations":{"retain":true}})]
        );
        assert!(config.content(&pruned).unwrap().is_none());
    }

    #[test]
    fn scoped_character_budgets_span_text_blocks_preserve_rich_order_and_insert_one_marker() {
        let config =
            Config::parse(&json!({"thresholdChars":80,"headChars":2,"tailChars":3})).unwrap();
        let image = json!({"type":"image","attachment":{"attachmentId":"sha256:fixture"}});
        let file = json!({"type":"file","attachment":{"attachmentId":"sha256:file"}});
        let blocks = vec![
            json!({"type":"text","text":"😀A"}),
            image.clone(),
            json!({"type":"text","text":"middle".repeat(30),"future":"kept"}),
            file.clone(),
            json!({"type":"text","text":"終尾末"}),
        ];
        assert_eq!(
            config.content(&blocks).unwrap().unwrap(),
            vec![
                json!({"type":"text","text":"😀A"}),
                image,
                json!({"type":"text","text":MARKER,"future":"kept"}),
                file,
                json!({"type":"text","text":"終尾末"})
            ]
        );
        assert!(config
            .content(&[json!({"type":"image","bytes":"x".repeat(40000)})])
            .unwrap()
            .is_none());
    }

    #[test]
    fn invalid_scoped_budgets_reject_before_pruning_and_zero_edges_remain_valid() {
        for value in [
            json!({"thresholdChars":0}),
            json!({"thresholdChars":1}),
            json!({"headChars":-1}),
            json!({"tailChars":0.5}),
            json!({"unknown":1}),
            json!({"thresholdChars":null}),
            json!({"headChars":MAX_SAFE_INTEGER+1}),
        ] {
            assert!(Config::parse(&value).is_err(), "{value}");
        }
        let config = Config::parse(
            &json!({"thresholdChars":MARKER.chars().count(),"headChars":0,"tailChars":0}),
        )
        .unwrap();
        assert_eq!(
            config
                .content(&[json!({"type":"text","text":"x".repeat(100)})])
                .unwrap()
                .unwrap(),
            [json!({"type":"text","text":MARKER})]
        );
    }
}

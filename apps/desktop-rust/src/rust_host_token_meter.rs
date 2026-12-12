//! Replay-aware usage anchors and constant-size public context projections.

use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, io};

use super::{context, session_log::invalid, usage};

#[derive(Clone, Default)]
pub(super) struct Meter {
    step: Option<StepPrice>,
    anchor: Option<Anchor>,
    pub chunks: Chunks,
    pressure: Pressure,
}
#[derive(Clone)]
pub(super) struct Anchor {
    /// Assistant event whose immediately preceding surface the caller snapshots.
    pub seq: u64,
    pub header: Option<Value>,
    pub output_tokens: u64,
    pub reported_tokens: Option<u64>,
    surface: u64,
    tokens: u64,
}

#[derive(Clone, Copy)]
struct StepPrice {
    turn: u64,
    step: u64,
}

impl Meter {
    pub fn has_claim(&self) -> bool {
        self.pressure.claim.is_some()
    }
    pub fn replace_chunks(&mut self, chunks: Chunks) {
        self.chunks = chunks;
        self.pressure.claim = None;
    }
    pub fn anchor(&self) -> Option<&Anchor> {
        self.anchor.as_ref()
    }
    pub fn reprice(&mut self, _seq: u64, previous: u64, current: u64) -> io::Result<()> {
        self.pressure.surface = self
            .pressure
            .surface
            .checked_add(current as i64 - previous as i64)
            .ok_or_else(|| invalid("projected token total overflow"))?;
        Ok(())
    }
    pub fn fold(
        &mut self,
        event: &Value,
        header: Option<&Value>,
        surface: u64,
        node_tokens: u64,
        replay: Option<&[Value]>,
    ) -> io::Result<()> {
        self.pressure.fold(event, node_tokens)?;
        match event["type"].as_str() {
            Some("assistant/chunk") => self.chunks.observe(event),
            Some("step/start") => {
                self.step = Some(StepPrice {
                    turn: coordinate(event, "turn")?,
                    step: coordinate(event, "step")?,
                });
            }
            Some("step/end") => self.step = None,
            Some("assistant/message") => {
                let usage = event["data"]
                    .get("usage")
                    .map(usage::Usage::parse)
                    .transpose()?;
                let step = self.step.filter(|step| {
                    event["data"]["turn"] == step.turn && event["data"]["step"] == step.step
                });
                if step.is_some() {
                    let effective_usage = usage.as_ref().filter(|_| header.is_some());
                    let output = if effective_usage.is_some() {
                        self.output_price(event, node_tokens, replay)?
                    } else {
                        node_tokens
                    };
                    let anchor_surface = surface
                        .checked_add(output)
                        .ok_or_else(|| invalid("token anchor overflow"))?;
                    let estimated = context::estimate_header_optional(header) + anchor_surface;
                    let reported = effective_usage.map(usage::Usage::total).transpose()?;
                    self.anchor = Some(Anchor {
                        seq: event["seq"]
                            .as_u64()
                            .ok_or_else(|| invalid("invalid token anchor sequence"))?,
                        header: header.cloned(),
                        output_tokens: output,
                        reported_tokens: reported,
                        surface: anchor_surface,
                        tokens: estimated.max(reported.unwrap_or(0)),
                    });
                } else if usage.is_some() {
                    return Err(invalid("assistant usage has no matching open step"));
                } else {
                    self.anchor = None;
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn output_price(
        &self,
        event: &Value,
        durable: u64,
        replay: Option<&[Value]>,
    ) -> io::Result<u64> {
        let Some(sources) = event.get("sourceEventSeqs") else {
            return Ok(durable);
        };
        let sources = sources
            .as_array()
            .ok_or_else(|| invalid("assistant output sources must be a list"))?;
        if sources.is_empty() {
            return Ok(0);
        }
        if self.chunks.matches(event, sources) {
            return self.chunks.price();
        }
        let events = replay
            .ok_or_else(|| invalid("assistant output sources disagree with its provider stream"))?;
        let mut chunks = Chunks::default();
        for seq in sources {
            let seq = seq
                .as_u64()
                .filter(|seq| *seq < event["seq"].as_u64().unwrap())
                .ok_or_else(|| invalid("invalid assistant output source"))?;
            let source = events
                .get(seq as usize)
                .filter(|source| {
                    source["type"] == "assistant/chunk"
                        && source["data"]["turn"] == event["data"]["turn"]
                        && source["data"]["step"] == event["data"]["step"]
                })
                .ok_or_else(|| {
                    invalid("assistant usage cites another step or a non-chunk event")
                })?;
            chunks.closed = false;
            chunks.observe(source);
        }
        chunks.price()
    }

    pub fn total(&self, header: Option<&Value>, surface: u64) -> u64 {
        if let Some(anchor) = self
            .anchor
            .as_ref()
            .filter(|anchor| anchor.header.as_ref() == header)
        {
            return (i128::from(anchor.tokens) + i128::from(surface) - i128::from(anchor.surface))
                .max(0) as u64;
        }
        context::estimate_header_optional(header) + surface
    }

    /// Reprice current and pre-assistant input surfaces under the same request route.
    /// A matching anchor requires the caller's owned input snapshot; no storage is read here.
    pub fn total_priced(
        &self,
        header: Option<&Value>,
        surface: u64,
        anchor_priced_input: Option<u64>,
    ) -> io::Result<u64> {
        let overhead = context::estimate_header_optional(header);
        let Some(anchor) = self
            .anchor
            .as_ref()
            .filter(|anchor| anchor.header.as_ref() == header)
        else {
            return overhead
                .checked_add(surface)
                .ok_or_else(|| invalid("route token total overflow"));
        };
        let input = anchor_priced_input
            .ok_or_else(|| invalid("route-priced usage anchor requires its input snapshot"))?;
        let anchor_surface = input
            .checked_add(anchor.output_tokens)
            .ok_or_else(|| invalid("route token anchor overflow"))?;
        let estimated = overhead
            .checked_add(anchor_surface)
            .ok_or_else(|| invalid("route token anchor overflow"))?;
        let baseline = estimated.max(anchor.reported_tokens.unwrap_or(0));
        u64::try_from(
            (i128::from(baseline) + i128::from(surface) - i128::from(anchor_surface)).max(0),
        )
        .map_err(|_| invalid("route token total overflow"))
    }

    pub fn projections(&self, header: Option<&Value>) -> Value {
        let mut pressure = json!({});
        if let Some(window) = self.pressure.window {
            pressure["contextWindow"] = json!(window);
        }
        if let Some((tokens, sampled)) = self.pressure.sample {
            pressure["pressureTokens"] = json!(tokens);
            pressure["projectedTokens"] = json!((i128::from(tokens)
                + i128::from(self.pressure.surface)
                - i128::from(sampled))
            .max(0) as u64);
        }
        let (system, tools) = context::estimate_header_parts(header);
        json!({"contextPressure":pressure,"contextBreakdown":{"systemTokens":system,"toolsTokens":tools,"messageTokens":self.pressure.surface}})
    }
}

#[derive(Clone, Default)]
struct Pressure {
    window: Option<u64>,
    surface: i64,
    sample: Option<(u64, i64)>,
    claim: Option<(u64, u64, u64)>,
}
impl Pressure {
    fn fold(&mut self, event: &Value, node_tokens: u64) -> io::Result<()> {
        if event["type"] == "request/context" {
            self.window = usage::number(event["data"].get("contextWindow"))?;
            if self.window == Some(0) {
                return Err(invalid("context window must be positive"));
            }
        }
        if let Some((_, _, usage)) = usage::sample(event)? {
            self.sample = Some((usage.prompt()?, self.surface));
        }
        let claim = self.claim.take();
        if matches!(
            event["type"].as_str(),
            Some("compaction/summary" | "compaction/prune")
        ) {
            self.claim = Some((
                coordinate_data(&event["data"]["shadowedRange"], "start")?,
                coordinate_data(&event["data"]["shadowedRange"], "end")?,
                coordinate_data(&event["data"], "shadowedTokenCount")?,
            ));
        }
        if let Some(op) = event.get("surfaceOp") {
            let delta = if op == "append" {
                node_tokens as i64
            } else if let Some((start, end, price)) = claim {
                if op["start"] != start || op["end"] != end {
                    return Err(invalid(
                        "replacement disagrees with its adjacent token price",
                    ));
                }
                node_tokens as i64 - price as i64
            } else {
                0
            };
            self.surface = self
                .surface
                .checked_add(delta)
                .ok_or_else(|| invalid("projected token total overflow"))?;
        }
        Ok(())
    }
}

/// Retain counters and a source digest, never the growing provider text or chunk list.
#[derive(Clone, Default)]
pub(super) struct Chunks {
    coordinates: Option<(u64, u64)>,
    blocks: BTreeMap<u64, Price>,
    sources: Sha256,
    count: usize,
    closed: bool,
    truncated: bool,
    broken: bool,
}
#[derive(Clone)]
enum Price {
    Text(u64),
    Tool { name: u64, arguments: u64 },
    Fixed { tokens: u64, tool: bool },
    Unknown,
}
impl Price {
    fn tokens(&self) -> u64 {
        match self {
            Self::Text(chars) => 4 + chars.div_ceil(4),
            Self::Tool { name, arguments } => 4 + name.div_ceil(4) + arguments.div_ceil(4),
            Self::Fixed { tokens, .. } => *tokens,
            Self::Unknown => 0,
        }
    }
}
impl Chunks {
    pub fn observe(&mut self, event: &Value) {
        let data = &event["data"];
        let coordinates = coordinate(event, "turn")
            .ok()
            .zip(coordinate(event, "step").ok());
        if self.closed || self.coordinates != coordinates {
            *self = Self::default();
            self.coordinates = coordinates;
        }
        self.sources
            .update(event["seq"].as_u64().unwrap().to_le_bytes());
        self.count += 1;
        if self.update(&data["chunk"]).is_err() {
            self.broken = true;
        }
    }
    fn update(&mut self, chunk: &Value) -> io::Result<()> {
        let index = || coordinate_data(chunk, "index");
        match chunk["type"].as_str() {
            Some("block-start") => {
                let price = match chunk["blockType"].as_str() {
                    Some("text" | "reasoning") => Price::Text(0),
                    Some("tool-call") => Price::Tool {
                        name: 0,
                        arguments: 0,
                    },
                    _ => Price::Unknown,
                };
                self.blocks.entry(index()?).or_insert(price);
            }
            Some("text-delta" | "reasoning-delta") => {
                let price = self.blocks.entry(index()?).or_insert(Price::Text(0));
                if let Price::Text(chars) = price {
                    *chars += text_length(&chunk["text"])?;
                }
            }
            Some("tool-call-delta") => {
                let price = self.blocks.entry(index()?).or_insert(Price::Tool {
                    name: 0,
                    arguments: 0,
                });
                if let Price::Tool { name, arguments } = price {
                    if let Some(value) = chunk
                        .get("name")
                        .filter(|value| value.as_str().is_some_and(|name| !name.is_empty()))
                    {
                        *name = text_length(value)?;
                    }
                    *arguments += text_length(&chunk["argumentsDelta"])?;
                }
            }
            Some("block-end") => {
                let index = index()?;
                if !matches!(self.blocks.get(&index), Some(Price::Fixed { .. })) {
                    self.blocks.insert(
                        index,
                        Price::Fixed {
                            tokens: context::estimate_block(&chunk["block"]),
                            tool: chunk["block"]["type"] == "tool-call",
                        },
                    );
                }
            }
            Some("finish") => {
                self.closed = true;
                self.truncated = chunk["reason"]["kind"] == "max-tokens";
            }
            Some("usage") => {}
            _ => return Err(invalid("unsupported provider chunk type")),
        }
        Ok(())
    }
    fn matches(&self, event: &Value, sources: &[Value]) -> bool {
        if self.coordinates
            != event["data"]["turn"]
                .as_u64()
                .zip(event["data"]["step"].as_u64())
            || self.count != sources.len()
        {
            return false;
        }
        let mut digest = Sha256::new();
        for seq in sources {
            let Some(seq) = seq.as_u64() else {
                return false;
            };
            digest.update(seq.to_le_bytes());
        }
        digest.finalize() == self.sources.clone().finalize()
    }
    fn price(&self) -> io::Result<u64> {
        if self.broken {
            return Err(invalid("assistant usage cites an invalid provider stream"));
        }
        if self
            .blocks
            .values()
            .any(|price| matches!(price, Price::Unknown))
        {
            return Err(invalid("incomplete provider block has no price"));
        }
        let mut prices = self
            .blocks
            .values()
            .filter(|price| {
                !self.truncated
                    || !matches!(price, Price::Tool { .. } | Price::Fixed { tool: true, .. })
            })
            .peekable();
        Ok(if prices.peek().is_none() {
            0
        } else {
            4 + prices.map(Price::tokens).sum::<u64>()
        })
    }
}

fn coordinate(event: &Value, key: &str) -> io::Result<u64> {
    coordinate_data(&event["data"], key)
}
fn coordinate_data(data: &Value, key: &str) -> io::Result<u64> {
    usage::number(data.get(key))?.ok_or_else(|| invalid("token event is missing its coordinate"))
}
fn text_length(value: &Value) -> io::Result<u64> {
    value
        .as_str()
        .map(|text| text.encode_utf16().count() as u64)
        .ok_or_else(|| invalid("provider delta text is missing"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header(model: &str) -> Value {
        json!({"system":"rules","tools":[],"config":{"provider":"fixture","model":model}})
    }
    fn event(seq: u64, kind: &str, data: Value) -> Value {
        json!({"seq":seq,"type":kind,"data":data})
    }
    fn input(seq: u64) -> Value {
        let mut event = event(
            seq,
            "user/message",
            json!({"role":"user","content":[{"type":"text","text":"new input"}]}),
        );
        event["surfaceOp"] = json!("append");
        event
    }
    fn assistant(seq: u64, usage: Option<Value>) -> Value {
        let mut event = event(
            seq,
            "assistant/message",
            json!({"turn":1,"step":1,"message":{"role":"assistant","content":[{"type":"text","text":"response"}]}}),
        );
        event["surfaceOp"] = json!("append");
        if let Some(usage) = usage {
            event["data"]["usage"] = usage;
        }
        event
    }
    fn fold(
        meter: &mut Meter,
        event: &Value,
        header: Option<&Value>,
        surface: &mut u64,
        tokens: u64,
    ) {
        meter.fold(event, header, *surface, tokens, None).unwrap();
        if event["surfaceOp"] == "append" {
            *surface += tokens;
        }
    }
    fn anchored() -> (Meter, Value, u64) {
        let mut meter = Meter::default();
        let header = header("one");
        let mut surface = 0;
        fold(&mut meter, &input(0), Some(&header), &mut surface, 20);
        fold(
            &mut meter,
            &event(1, "step/start", json!({"turn":1,"step":1})),
            Some(&header),
            &mut surface,
            0,
        );
        fold(&mut meter, &input(2), Some(&header), &mut surface, 30);
        fold(&mut meter, &input(3), Some(&header), &mut surface, 10);
        fold(
            &mut meter,
            &assistant(4, Some(json!({"inputTokens":1000,"outputTokens":20}))),
            Some(&header),
            &mut surface,
            15,
        );
        (meter, header, surface)
    }

    #[test]
    fn usage_anchor_includes_all_inputs_appended_after_step_start_without_changing_public_breakdown(
    ) {
        let (mut meter, header, mut surface) = anchored();
        let anchor = meter.anchor().unwrap();
        assert_eq!(anchor.seq, 4);
        assert_eq!(anchor.header.as_ref(), Some(&header));
        assert_eq!(anchor.output_tokens, 15);
        assert_eq!(anchor.reported_tokens, Some(1020));
        assert_eq!(anchor.surface, 75);
        assert_eq!(meter.total(Some(&header), surface), 1020);
        assert_eq!(
            meter.projections(Some(&header))["contextBreakdown"],
            json!({"systemTokens":6,"toolsTokens":0,"messageTokens":75})
        );
        fold(&mut meter, &input(5), Some(&header), &mut surface, 12);
        assert_eq!(meter.total(Some(&header), surface), 1032);
    }

    #[test]
    fn route_repricing_uses_matching_owned_input_snapshot_and_preserves_stable_projections() {
        let (meter, header, surface) = anchored();
        let projected = meter.projections(Some(&header));
        assert_eq!(
            meter.total_priced(Some(&header), 1000, Some(900)).unwrap(),
            1105
        );
        assert_eq!(
            meter.total_priced(Some(&header), 150, Some(900)).unwrap(),
            255
        );
        assert_eq!(
            meter
                .total_priced(Some(&header), surface, Some(60))
                .unwrap(),
            meter.total(Some(&header), surface)
        );
        assert!(meter.total_priced(Some(&header), 1000, None).is_err());
        let other = self::header("two");
        assert_eq!(meter.total_priced(Some(&other), 700, None).unwrap(), 706);
        assert_eq!(meter.projections(Some(&header)), projected);
        assert!(meter
            .total_priced(Some(&header), 0, Some(u64::MAX))
            .is_err());
        assert!(meter.total_priced(Some(&other), u64::MAX, None).is_err());
    }

    #[test]
    fn underreported_and_headerless_usage_keep_a_full_heuristic_anchor() {
        for logged_header in [Some(header("one")), None] {
            let mut meter = Meter::default();
            let mut surface = 0;
            fold(
                &mut meter,
                &event(0, "step/start", json!({"turn":1,"step":1})),
                logged_header.as_ref(),
                &mut surface,
                0,
            );
            fold(
                &mut meter,
                &input(1),
                logged_header.as_ref(),
                &mut surface,
                200,
            );
            let reported = if logged_header.is_some() { 1 } else { 9000 };
            fold(
                &mut meter,
                &assistant(2, Some(json!({"inputTokens":reported,"outputTokens":1}))),
                logged_header.as_ref(),
                &mut surface,
                10,
            );
            let anchor = meter.anchor().unwrap();
            assert_eq!(anchor.output_tokens, 10);
            assert_eq!(anchor.reported_tokens, logged_header.as_ref().map(|_| 2));
            let overhead = context::estimate_header_optional(logged_header.as_ref());
            assert_eq!(
                meter.total(logged_header.as_ref(), surface),
                overhead + surface
            );
            assert_eq!(
                meter
                    .total_priced(logged_header.as_ref(), 600, Some(590))
                    .unwrap(),
                overhead + 600
            );
        }
    }

    #[test]
    fn usage_samples_without_assistant_commit_never_create_or_replace_an_anchor() {
        let (mut meter, header, mut surface) = anchored();
        fold(
            &mut meter,
            &event(5, "step/end", json!({"turn":1,"step":1})),
            Some(&header),
            &mut surface,
            0,
        );
        fold(
            &mut meter,
            &event(6, "step/start", json!({"turn":2,"step":1})),
            Some(&header),
            &mut surface,
            0,
        );
        fold(
            &mut meter,
            &event(
                7,
                "assistant/chunk",
                json!({"turn":2,"step":1,"chunk":{"type":"usage","usage":{"inputTokens":9000,"outputTokens":0}}}),
            ),
            Some(&header),
            &mut surface,
            0,
        );
        fold(
            &mut meter,
            &event(8, "step/end", json!({"turn":2,"step":1})),
            Some(&header),
            &mut surface,
            0,
        );
        assert_eq!(meter.anchor().unwrap().seq, 4);
        assert_eq!(meter.total(Some(&header), surface), 1020);
        let mut empty = Meter::default();
        empty.fold(&event(0,"assistant/chunk",json!({"turn":1,"step":1,"chunk":{"type":"usage","usage":{"inputTokens":9000,"outputTokens":0}}})),Some(&header),0,0,None).unwrap();
        assert!(empty.anchor().is_none());
    }

    #[test]
    fn max_token_truncation_does_not_price_unfinished_tools_as_assistant_output() {
        let mut meter = Meter::default();
        let header = header("one");
        let mut surface = 0;
        fold(&mut meter, &input(0), Some(&header), &mut surface, 20);
        fold(
            &mut meter,
            &event(1, "step/start", json!({"turn":1,"step":1})),
            Some(&header),
            &mut surface,
            0,
        );
        fold(
            &mut meter,
            &event(
                2,
                "assistant/chunk",
                json!({"turn":1,"step":1,"chunk":{"type":"tool-call-delta","index":0,"name":"write","argumentsDelta":"{unfinished"}}),
            ),
            Some(&header),
            &mut surface,
            0,
        );
        fold(
            &mut meter,
            &event(
                3,
                "assistant/chunk",
                json!({"turn":1,"step":1,"chunk":{"type":"finish","reason":{"kind":"max-tokens"}}}),
            ),
            Some(&header),
            &mut surface,
            0,
        );
        let mut message = assistant(4, Some(json!({"inputTokens":100,"outputTokens":1})));
        message["data"]["message"]["content"] = json!([]);
        message["sourceEventSeqs"] = json!([2, 3]);
        fold(&mut meter, &message, Some(&header), &mut surface, 0);
        assert_eq!(meter.anchor().unwrap().output_tokens, 0);
        assert_eq!(meter.total(Some(&header), surface), 101);
        assert_eq!(
            meter.total_priced(Some(&header), 20, Some(20)).unwrap(),
            101
        );
    }
}

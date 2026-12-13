//! Committed conversation order, balanced replacement ranges and fixed token estimates.

use super::{
    deepseek_timeline,
    image_offload,
    model::{Model, Protocol},
    session_log::invalid,
};
use serde_json::{json, Value};
use std::{
    borrow::Cow,
    collections::{HashMap, HashSet},
    io,
    path::Path,
    sync::Arc,
};

pub(super) const TEXT_ONLY_IMAGE_PROJECTION: &str = "text-only-v1";
pub(super) const TEXT_ONLY_IMAGE_PLACEHOLDER: &str =
    "[image omitted because this model accepts text only; attachment sha256:";

#[derive(Clone, Default)]
pub(super) struct Context {
    nodes: Vec<Node>,
    images: image_offload::State,
    surface_tokens: u64,
    ledger: super::usage::Ledger,
    calls: super::call_log::History,
    meter: super::token_meter::Meter,
    anchor_input: Option<AnchorInput>,
    last_answered: Option<super::profile::Selection>,
    pub titles: super::titles::State,
    pub goals: super::goals::State,
    pub personalization: super::personalization::State,
    pub plan: super::chat::plan::State,
    pub time_context: super::time_context::State,
    pub user_questions: super::user_question_projection::State,
    pub action_cards: Arc<super::action_cards::State>,
    pub team: Option<Arc<super::agent_team::State>>,
    workflow: Arc<super::workflow_projection::State>,
    goal_projection: Value,
    pub header: Option<Value>,
    pub request_context: Option<Value>,
    pub deepseek_timeline: deepseek_timeline::Timeline,
    pub working_directory: Option<String>,
    working_directory_seed_length: u64,
    pub generation: u64,
    pub open_turn: Option<u64>,
    pub compaction: Option<(u64, Value)>,
    summary: Option<Value>,
    stale_orphans: Arc<HashSet<u64>>,
}

pub(super) enum Prepared {
    Full(Box<Context>),
    Chunks(super::token_meter::Chunks),
}

#[derive(Clone)]
pub(super) struct Node {
    pub event: Arc<Value>,
    pub tokens: u64,
    has_images: bool,
    has_files: bool,
}

#[derive(Clone)]
struct AnchorInput {
    nodes: Arc<[Node]>,
    images: image_offload::State,
    tokens: u64,
}

pub(super) struct Measurement {
    pub node_tokens: Vec<u64>,
    pub total_tokens: u64,
}

pub(super) struct ModelInput {
    pub messages: Vec<Value>,
    pub text_only_images: bool,
    pub node_cuts: Vec<usize>,
}

impl Node {
    pub fn seq(&self) -> u64 {
        self.event["seq"].as_u64().unwrap()
    }
}

impl Context {
    /// Replay board ownership from the physical session, including its immutable fork prefix.
    pub fn replay_for_session(
        header: &super::session_log::Header,
        events: &[Value],
    ) -> io::Result<Self> {
        let mut context = Self::replay_with_cards(
            events,
            super::action_cards::State::new(header.origin.as_deref(), header.seed_length()),
            header.seed_length(),
        )?;
        context.user_questions = super::user_question_projection::State::replay(events, header.seed_length())?;
        if header.origin.is_none() && header.delegation_depth() == 0 {
            let team = super::agent_team::State::new(&header.id, header.seed_length())
                .replay_same_session(events)?;
            context.team = Some(Arc::new(team));
        }
        Ok(context)
    }

    /// Preserve physical board ownership while replaying a changed conversation version.
    pub fn replay_same_session(&self, events: &[Value]) -> io::Result<Self> {
        let mut context = Self::replay_with_cards(
            events,
            self.action_cards.empty_for_scope(),
            self.working_directory_seed_length,
        )?;
        context.user_questions = super::user_question_projection::State::replay(
            events, self.user_questions.inherited_event_count(),
        )?;
        if let Some(team) = &self.team {
            context.team = Some(Arc::new(team.replay_same_session(events)?));
        }
        Ok(context)
    }

    pub fn replay(events: &[Value]) -> io::Result<Self> {
        Self::replay_with_cards(events, super::action_cards::State::default(), 0)
    }

    fn replay_with_cards(
        events: &[Value],
        cards: super::action_cards::State,
        working_directory_seed_length: u64,
    ) -> io::Result<Self> {
        let mut context = Self {
            action_cards: Arc::new(cards),
            working_directory_seed_length,
            ..Self::default()
        };
        for event in events {
            super::suggestions::validate_event(event)?;
            super::subagents::validate_admission_event(event)?;
            super::research::validate_event(event)?;
            super::chat::feedback_runtime::validate_event(event)?;
        }
        for event in events
            .iter()
            .filter(|event| event["type"] == "request/header")
        {
            super::service_tier::validate_header(&event["data"]["header"])?;
        }
        let selected = super::session_events::selected(events)?;
        context.workflow = Arc::new(super::workflow_projection::State::replay(events)?);
        context.plan = super::chat::plan::State::replay(selected.iter().copied())?;
        context.user_questions = super::user_question_projection::State::replay(events, 0)?;
        let mut open = None;
        let mut stale = HashSet::new();
        for event in &selected {
            match event["type"].as_str() {
                Some("compaction/start") => open = event["seq"].as_u64(),
                Some("compaction/end") => open = None,
                Some("session/end-seed") => {
                    if let Some(seq) = open.take() {
                        stale.insert(seq);
                    }
                }
                _ => {}
            }
        }
        context.stale_orphans = Arc::new(stale);
        context.ledger = super::usage::Ledger::replay(events)?;
        context.calls = super::call_log::History::replay(events)?;
        context.titles = super::titles::State::replay(events)?;
        for event in events {
            context.personalization.fold(event)?;
        }
        let goals = super::goals::Replay::restore(events).map_err(io::Error::other)?;
        context.goals = goals.state;
        context.goal_projection = json!(goals.projection);
        for event in selected {
            context.fold(event, Some(events), false)?;
        }
        Ok(context)
    }

    /// Ordinary stream chunks do not copy or reprice the accumulated conversation.
    pub fn prepare(&self, events: &[Value]) -> io::Result<Option<Prepared>> {
        for event in events {
            super::suggestions::validate_event(event)?;
            super::subagents::validate_admission_event(event)?;
            super::research::validate_event(event)?;
            super::chat::feedback_runtime::validate_event(event)?;
        }
        if events.iter().all(|event| {
            event["type"] == "assistant/chunk" && event["data"]["chunk"]["type"] != "usage"
        }) {
            let mut chunks = self.meter.chunks.clone();
            for event in events {
                chunks.observe(event);
            }
            return Ok(Some(Prepared::Chunks(chunks)));
        }
        if !events.iter().any(|event| {
            event.get("surfaceOp").is_some()
                || matches!(
                    event["type"].as_str(),
                    Some(
                        "request/header"
                            | "request/context"
                            | "session/title"
                            | "session/title-inherited"
                            | "session/title-llm-request"
                            | "goal/change"
                            | "personalization/personality"
                            | "memory/policy"
                            | "memory/accepted"
                            | image_offload::TYPE
                            | "turn/start"
                            | "turn/end"
                            | "step/start"
                            | "step/end"
                            | "plan/mode"
                            | "team/mode"
                            | "team/task"
                            | "command/run"
                            | "command/done"
                            | "tool/call"
                            | "tool/result"
                            | "tool/code-dispatch"
                            | "tool/ptc-dispatch"
                            | "user/message"
                            | "session/version"
                            | "session/version-selected"
                            | "session/end-seed"
                            | "llm/call-start"
                            | "llm/call-first-output"
                            | "llm/call-end"
                            | super::action_cards::DECISION
                            | super::action_cards::LEGACY_DECISION
                            | super::working_directory::CHANGE
                    )
                )
                || event["type"].as_str().is_some_and(|kind| {
                    kind.starts_with("compaction/") || super::workflow_projection::is_type(kind)
                })
                || event["type"] == "assistant/chunk" && event["data"]["chunk"]["type"] == "usage"
        }) && !self.meter.has_claim()
        {
            return Ok(None);
        }
        let mut next = self.clone();
        if let Some(workflow) = next.workflow.prepare(events)? {
            next.workflow = Arc::new(workflow);
        }
        if let Some(team) = &mut next.team {
            for event in events
                .iter()
                .filter(|event| matches!(event["type"].as_str(), Some("team/mode" | "team/task")))
            {
                Arc::make_mut(team).fold(event);
            }
        }
        for event in events {
            next.fold(event, None, true)?;
        }
        Ok(Some(Prepared::Full(Box::new(next))))
    }

    pub fn apply(&mut self, prepared: Prepared) {
        match prepared {
            Prepared::Full(next) => *self = *next,
            Prepared::Chunks(chunks) => self.meter.replace_chunks(chunks),
        }
    }

    fn fold(&mut self, event: &Value, replay: Option<&[Value]>, totals: bool) -> io::Result<()> {
        image_offload::validate_source(event)?;
        if super::action_cards::State::observes(event) {
            Arc::make_mut(&mut self.action_cards).fold(event);
        }
        self.time_context.fold(event)?;
        if event["type"] == super::working_directory::CHANGE {
            if let Some(path) = super::working_directory::current(
                std::slice::from_ref(event),
                self.working_directory_seed_length,
            )? {
                self.working_directory = Some(path);
            }
        }
        if totals {
            self.ledger.fold(event)?;
            self.calls.fold(event)?;
            self.titles.fold(event)?;
            self.goal_event(event)?;
            self.personalization.fold(event)?;
            self.plan.fold(event)?;
            self.user_questions.fold(event);
        }
        self.compaction_event(event)?;
        if event["type"] == "request/context" {
            self.request_context = Some(event["data"].clone());
        }
        if event["type"] == "request/header" {
            let header = &event["data"]["header"];
            if !header.is_object() {
                return Err(invalid("invalid context request header"));
            }
            if totals {
                super::service_tier::validate_header(header)?;
            }
            self.deepseek_timeline.accept(header, self.nodes.len())?;
            self.header = Some(header.clone());
        }
        if event["type"] == image_offload::TYPE {
            self.fold_image_offload(event)?;
        }
        if event["type"] == "tool/result" && event["surfaceOp"]["op"] == "replace" {
            let op = &event["surfaceOp"];
            if let Some(seq) = op["start"].as_u64().filter(|seq| {
                op["end"] == *seq
                    && event["sourceEventSeqs"]
                        .as_array()
                        .is_some_and(|sources| sources.len() == 1 && sources[0] == *seq)
            }) {
                self.images.inherit(seq, event)?;
            }
        }
        let message = self.images.message(event);
        let node_tokens = message.map_or(0, estimate_message);
        self.meter.fold(
            event,
            self.header.as_ref(),
            self.surface_tokens,
            node_tokens,
            replay,
        )?;
        if event["type"] == "assistant/message" {
            let source = &event["data"]["message"]["source"];
            if let (Some(provider), Some(model)) =
                (source["provider"].as_str(), source["model"].as_str())
            {
                self.last_answered = Some(super::profile::Selection::new(provider, model));
            }
            self.anchor_input = self
                .meter
                .anchor()
                .filter(|anchor| event["seq"].as_u64() == Some(anchor.seq))
                .map(|_| AnchorInput {
                    nodes: self
                        .nodes
                        .iter()
                        .filter(|node| node.has_images || node.has_files)
                        .cloned()
                        .collect(),
                    images: self.images.clone(),
                    tokens: self.surface_tokens,
                });
        }
        let Some(op) = event.get("surfaceOp") else {
            return Ok(());
        };
        let node = Node {
            event: Arc::new(event.clone()),
            tokens: node_tokens,
            has_images: message.is_some_and(|message| contains_image(&message["content"], false)),
            has_files: message.is_some_and(|message| contains_file(&message["content"])),
        };
        if op == "append" {
            self.surface_tokens += node.tokens;
            self.nodes.push(node);
            return Ok(());
        }
        if op["op"] != "replace" {
            return Err(invalid("unknown conversation surface operation"));
        }
        let start = op["start"]
            .as_u64()
            .ok_or_else(|| invalid("invalid replacement start"))?;
        let end = op["end"]
            .as_u64()
            .ok_or_else(|| invalid("invalid replacement end"))?;
        let (first, last) = self.positions(start, end)?;
        let checkpoint = event["data"]["source"]["kind"] == "plugin"
            && event["data"]["source"]["plugin"] == "compact";
        if checkpoint {
            let (_, opened) = self
                .compaction
                .as_ref()
                .ok_or_else(|| invalid("checkpoint has no open compaction"))?;
            let claim = self
                .summary
                .as_ref()
                .ok_or_else(|| invalid("checkpoint has no preceding compaction summary"))?;
            if opened["compactionId"] != event["data"]["source"]["compactionId"]
                || opened.get("sourceCommandId") != event["data"]["source"].get("sourceCommandId")
                || claim["shadowedRange"]["start"] != start
                || claim["shadowedRange"]["end"] != end
            {
                return Err(invalid("checkpoint does not match its compaction summary"));
            }
            self.balanced_span(start, end)?;
        }
        self.surface_tokens = self.surface_tokens
            - self.nodes[first..=last]
                .iter()
                .map(|node| node.tokens)
                .sum::<u64>()
            + node.tokens;
        self.images.discard(
            &self.nodes[first..=last]
                .iter()
                .map(Node::seq)
                .collect::<Vec<_>>(),
        );
        if checkpoint {
            self.deepseek_timeline.begin_series();
        } else {
            self.deepseek_timeline.replace_surface(first, last);
        }
        let removed: HashSet<_> = self.nodes[first..=last]
            .iter()
            .filter(|n| n.event["data"]["meta"]["mutation"]["kind"] == "full")
            .map(Node::seq)
            .collect();
        self.nodes.splice(first..=last, [node]);
        if !removed.is_empty() {
            for retained in &mut self.nodes[first + 1..] {
                let before = retained.tokens;
                super::mutations::restore(retained, &removed)?;
                self.surface_tokens = self.surface_tokens - before + retained.tokens;
            }
        }
        self.generation = self
            .generation
            .checked_add(1)
            .ok_or_else(|| invalid("context generation overflow"))?;
        Ok(())
    }

    fn goal_event(&mut self, event: &Value) -> io::Result<()> {
        self.goals.apply_event(event).map_err(io::Error::other)?;
        if event["type"] == "goal/change" {
            self.goal_projection = json!(self.goals.projection());
        }
        Ok(())
    }

    fn compaction_event(&mut self, event: &Value) -> io::Result<()> {
        let kind = event["type"].as_str().unwrap_or("");
        let data = &event["data"];
        if matches!(kind, "turn/start" | "turn/end") {
            if self
                .compaction
                .as_ref()
                .is_some_and(|(seq, _)| !self.stale_orphans.contains(seq))
            {
                return Err(invalid("turn boundary crosses an open compaction"));
            }
            self.open_turn = if kind == "turn/start" {
                Some(
                    data["turn"]
                        .as_u64()
                        .ok_or_else(|| invalid("invalid compaction turn owner"))?,
                )
            } else {
                None
            };
        }
        if kind == "session/end-seed" {
            self.compaction = None;
            self.summary = None;
            return Ok(());
        }
        if !matches!(
            kind,
            "compaction/start" | "compaction/summary" | "compaction/end"
        ) {
            return Ok(());
        }
        let text = |value: &Value| value.as_str().is_some_and(|value| !value.is_empty());
        if !text(&data["compactionId"])
            || data
                .get("sourceCommandId")
                .is_some_and(|value| !text(value))
        {
            return Err(invalid("invalid compaction identity"));
        }
        let owner = |value: &Value| {
            value.is_null() && self.open_turn.is_none()
                || value
                    .as_u64()
                    .is_some_and(|turn| Some(turn) == self.open_turn)
        };
        if kind == "compaction/start" {
            if self.compaction.is_some() || !data.get("turn").is_some_and(owner) {
                return Err(invalid(
                    "compaction start has an invalid owner or an active predecessor",
                ));
            }
            self.compaction = Some((event["seq"].as_u64().unwrap(), data.clone()));
            self.summary = None;
            return Ok(());
        }
        let (_, opened) = self
            .compaction
            .as_ref()
            .ok_or_else(|| invalid("compaction record has no matching start"))?;
        if data["compactionId"] != opened["compactionId"]
            || data.get("sourceCommandId") != opened.get("sourceCommandId")
            || !owner(&opened["turn"])
        {
            return Err(invalid("compaction identity or turn owner changed"));
        }
        if kind == "compaction/end" {
            if data["turn"] != opened["turn"]
                || data.get("error").is_some_and(|error| !error.is_string())
                || data.get("error").is_none() && self.summary.is_none()
            {
                return Err(invalid(
                    "compaction close has no summary or a mismatched owner",
                ));
            }
            self.compaction = None;
            self.summary = None;
            return Ok(());
        }
        if self.summary.is_some() {
            return Err(invalid("compaction summary is repeated"));
        }
        let start = data["shadowedRange"]["start"]
            .as_u64()
            .ok_or_else(|| invalid("invalid compacted span"))?;
        let end = data["shadowedRange"]["end"]
            .as_u64()
            .ok_or_else(|| invalid("invalid compacted span"))?;
        let (first, last) = self.balanced_span(start, end)?;
        let seqs = data["shadowedSeqs"]
            .as_array()
            .ok_or_else(|| invalid("compaction source sequences must be a list"))?;
        if seqs
            .iter()
            .map(Value::as_u64)
            .ne(self.nodes[first..=last].iter().map(|node| Some(node.seq())))
            || data["shadowedTokenCount"]
                .as_u64()
                .is_none_or(|tokens| tokens > 9_007_199_254_740_991)
            || !data["summary"].is_array()
            || !text(&data["provider"])
            || !text(&data["model"])
            || data["llmStreamCall"] == true && !data["rawOutput"].is_array()
        {
            return Err(invalid(
                "compaction summary does not describe its committed source span",
            ));
        }
        let mut claim = data.clone();
        claim.as_object_mut().unwrap().remove("rawOutput");
        self.summary = Some(claim);
        Ok(())
    }

    pub fn nodes(&self) -> &[Node] {
        &self.nodes
    }

    fn fold_image_offload(&mut self, event: &Value) -> io::Result<()> {
        if event.get("surfaceOp").is_some() {
            return Err(invalid("image offload cannot replace or append a message"));
        }
        let surface = self
            .nodes
            .iter()
            .map(|node| node.event.as_ref())
            .collect::<Vec<_>>();
        let touched: HashSet<_> = self.images.fold(event, &surface)?.into_iter().collect();
        for node in &mut self.nodes {
            let seq = node.seq();
            if touched.contains(&seq) {
                let tokens = estimate_message(self.images.message(&node.event).unwrap());
                self.meter.reprice(seq, node.tokens, tokens)?;
                self.surface_tokens = self.surface_tokens - node.tokens + tokens;
                node.tokens = tokens;
            }
        }
        Ok(())
    }

    pub fn image_offload(
        &self,
        span: Option<(usize, usize)>,
        count: usize,
    ) -> io::Result<Option<Value>> {
        let nodes = span.map_or(self.nodes.as_slice(), |(first, last)| {
            &self.nodes[first..=last]
        });
        let surface = nodes
            .iter()
            .map(|node| node.event.as_ref())
            .collect::<Vec<_>>();
        self.images.select(&surface, count)
    }

    pub fn positions(&self, start: u64, end: u64) -> io::Result<(usize, usize)> {
        let first = self
            .nodes
            .iter()
            .position(|node| node.seq() == start)
            .ok_or_else(|| invalid("replacement start is outside the current surface"))?;
        let last = self
            .nodes
            .iter()
            .position(|node| node.seq() == end)
            .ok_or_else(|| invalid("replacement end is outside the current surface"))?;
        if first > last {
            return Err(invalid("replacement surface positions are reversed"));
        }
        Ok((first, last))
    }

    pub fn balanced_span(&self, start: u64, end: u64) -> io::Result<(usize, usize)> {
        let (first, last) = self.positions(start, end)?;
        let cuts = self.balanced_cuts()?;
        if !cuts[first] || !cuts[last + 1] {
            return Err(invalid("compaction would split a tool call and result"));
        }
        Ok((first, last))
    }

    fn balanced_cuts(&self) -> io::Result<Vec<bool>> {
        let mut pending = 0i64;
        let mut cuts = vec![true];
        for node in &self.nodes {
            match node.event["type"].as_str() {
                Some("assistant/message") => {
                    pending +=
                        node.event["data"]["message"]["content"]
                            .as_array()
                            .map_or(0, |blocks| {
                                blocks
                                    .iter()
                                    .filter(|block| block["type"] == "tool-call")
                                    .count()
                            }) as i64
                }
                Some("tool/result") => pending -= 1,
                _ => {}
            }
            if pending < 0 {
                return Err(invalid("conversation surface has an orphaned tool result"));
            }
            cuts.push(pending == 0);
        }
        Ok(cuts)
    }

    /// Retain the newest indivisible unit even when its requested token budget is zero.
    pub fn head_range(&self, retain: u64) -> io::Result<Option<(u64, u64)>> {
        self.head_range_with(retain, self.nodes.iter().map(|node| node.tokens))
    }

    pub fn head_range_priced(&self, retain: u64, tokens: &[u64]) -> io::Result<Option<(u64, u64)>> {
        if tokens.len() != self.nodes.len() {
            return Err(invalid(
                "route prices do not match the conversation surface",
            ));
        }
        self.head_range_with(retain, tokens.iter().copied())
    }

    fn head_range_with(
        &self,
        retain: u64,
        tokens: impl ExactSizeIterator<Item = u64> + DoubleEndedIterator,
    ) -> io::Result<Option<(u64, u64)>> {
        if self.nodes.len() < 2 {
            return Ok(None);
        }
        let mut accumulated = 0;
        let mut keep = self.nodes.len();
        for (index, tokens) in tokens.enumerate().rev() {
            accumulated += tokens;
            keep = index;
            if accumulated >= retain {
                break;
            }
        }
        let cuts = self.balanced_cuts()?;
        while keep > 0 && !cuts[keep] {
            keep -= 1;
        }
        Ok((keep > 0).then(|| (self.nodes[0].seq(), self.nodes[keep - 1].seq())))
    }

    pub fn total_tokens(&self) -> u64 {
        self.meter.total(self.header.as_ref(), self.surface_tokens)
    }

    /// Read the latest committed assistant's route, including messages removed by compaction.
    pub fn last_answered_selection(&self) -> Option<super::profile::Selection> {
        self.last_answered.clone()
    }

    pub fn needs_route_pricing(&self, model: &Model) -> bool {
        self.nodes
            .iter()
            .any(|node| node.has_files || model.deepseek.is_some() && node.has_images)
            || self.anchor_input.as_ref().is_some_and(|input| {
                input
                    .nodes
                    .iter()
                    .any(|node| node.has_files || model.deepseek.is_some() && node.has_images)
            })
    }

    pub fn has_files(&self) -> bool {
        self.nodes.iter().any(|node| node.has_files)
    }

    /// Price the current surface and the prior input under one resolved request route.
    pub fn measure(&self, model: &Model, local: Option<&Path>) -> io::Result<Measurement> {
        self.measure_with_header(model, local, self.header.as_ref())
    }

    /// Replace the saved request header for pricing without changing the committed surface.
    pub fn measure_with_header(
        &self,
        model: &Model,
        local: Option<&Path>,
        header: Option<&Value>,
    ) -> io::Result<Measurement> {
        self.measure_with_file_access(model, local, None, header)
    }

    /// File paths are available only when the caller supplies effective file-tool access.
    pub fn measure_with_file_access(
        &self,
        model: &Model,
        local: Option<&Path>,
        file_local: Option<&Path>,
        header: Option<&Value>,
    ) -> io::Result<Measurement> {
        if !self.needs_route_pricing(model) {
            return Ok(Measurement {
                node_tokens: self.nodes.iter().map(|node| node.tokens).collect(),
                total_tokens: self.meter.total(header, self.surface_tokens),
            });
        }
        let mut pricing = RoutePricing {
            call: model.deepseek.as_ref(),
            images: model.images,
            protocol: model.protocol,
            local,
            sources: Default::default(),
            files: FileProjection::new(file_local),
        };
        let node_tokens = self
            .nodes
            .iter()
            .map(|node| pricing.node(node, &self.images))
            .collect::<io::Result<Vec<_>>>()?;
        let surface = node_tokens.iter().sum();
        let anchor = self
            .meter
            .anchor()
            .filter(|anchor| anchor.header.as_ref() == header)
            .and(self.anchor_input.as_ref())
            .map(|input| {
                input.nodes.iter().try_fold(input.tokens, |total, node| {
                    Ok::<_, io::Error>(total - node.tokens + pricing.node(node, &input.images)?)
                })
            })
            .transpose()?;
        Ok(Measurement {
            node_tokens,
            total_tokens: self.meter.total_priced(header, surface, anchor)?,
        })
    }

    pub fn projections(&self) -> Value {
        let mut values = self.ledger.projections();
        values["title"] = self.titles.title();
        values["goal"] = self.goal_projection.clone();
        if self.user_questions.relevant() {
            values["userQuestions"] = self.user_questions.view();
        }
        if self.plan.relevant() {
            values["plan"] = self.plan.projection();
        }
        if let Some(team) = self.team.as_ref().filter(|team| team.relevant()) {
            values["agentTeam"] = team.projection();
        }
        values.as_object_mut().unwrap().extend(
            self.meter
                .projections(self.header.as_ref())
                .as_object()
                .unwrap()
                .clone(),
        );
        values
    }

    pub fn request_messages(
        &self,
        model: &Model,
        span: Option<(usize, usize)>,
        local: Option<&Path>,
    ) -> io::Result<ModelInput> {
        self.request_messages_with_file_access(model, span, local, None)
    }

    /// Project file handles using only paths readable by the effective file tools.
    pub fn request_messages_with_file_access(
        &self,
        model: &Model,
        span: Option<(usize, usize)>,
        local: Option<&Path>,
        file_local: Option<&Path>,
    ) -> io::Result<ModelInput> {
        let track_cuts = span.is_none() && deepseek_timeline::supports_updates(model);
        let nodes = span.map_or(self.nodes.as_slice(), |(first, last)| {
            &self.nodes[first..=last]
        });
        let mut text_only_images = false;
        let mut messages = Vec::with_capacity(nodes.len());
        let mut node_cuts = Vec::new();
        let mut files = FileProjection::new(file_local);
        for node in nodes {
            if track_cuts {
                node_cuts.push(messages.len());
            }
            let event = node.event.as_ref();
            let Some(kind) = event["type"].as_str() else {
                continue;
            };
            let message = if kind == "assistant/message" {
                &event["data"]["message"]
            } else if let Some(message) = self.images.message(event) {
                message
            } else {
                continue;
            };
            let projected = files.message(message)?;
            let message = projected.as_ref();
            let wire = if !model.images && contains_image(&message["content"], false) {
                text_only_images = true;
                text_only_message(kind, message, model.protocol)?
            } else {
                let message = local.map_or(Cow::Borrowed(message), |profile| {
                    with_mapped_offload(profile, message)
                });
                if model.protocol == Protocol::DeepSeekMessages
                    || model.pi_ai_images.is_some()
                        && kind == "tool/result"
                        && contains_image(&message["content"], true)
                {
                    rich_message(kind, &message)
                } else {
                    wire_message(kind, &message)
                }
            };
            messages.extend(wire);
        }
        if track_cuts {
            node_cuts.push(messages.len());
        }
        Ok(ModelInput { messages, text_only_images, node_cuts })
    }

    pub fn has_offloaded_images(&self) -> bool {
        self.images.has_offloads()
    }

    pub fn visible_events(&self) -> Vec<Value> {
        self.nodes
            .iter()
            .map(|node| node.event.as_ref().clone())
            .collect()
    }
}

pub(super) fn event_message(event: &Value) -> Option<&Value> {
    match event["type"].as_str()? {
        "user/message" => Some(&event["data"]),
        "assistant/message" => {
            let message = &event["data"]["message"];
            message["content"]
                .as_array()
                .filter(|content| !content.is_empty())
                .map(|_| message)
        }
        "tool/result" => Some(&event["data"]["message"]),
        _ => None,
    }
}

fn text_tokens(text: &str) -> u64 {
    (text.encode_utf16().count() as u64).div_ceil(4)
}

pub(super) fn estimate_message(message: &Value) -> u64 {
    estimate_content(&message["content"]) + 4
}

fn estimate_content(content: &Value) -> u64 {
    content
        .as_array()
        .map_or(0, |blocks| blocks.iter().map(estimate_block).sum())
}

pub(super) fn estimate_block(block: &Value) -> u64 {
    4 + match block["type"].as_str() {
        Some("text" | "reasoning") => text_tokens(block["text"].as_str().unwrap_or("")),
        Some("image") if offload_text(block).is_some() => text_tokens(offload_text(block).unwrap()),
        Some("tool-call") => {
            text_tokens(block["name"].as_str().unwrap_or(""))
                + text_tokens(block["arguments"].as_str().unwrap_or(""))
        }
        Some("tool-result") => estimate_content(&block["content"]),
        _ => json_length(block).div_ceil(4),
    }
}

pub(super) fn estimate_header_optional(header: Option<&Value>) -> u64 {
    let (system, tools) = estimate_header_parts(header);
    system + tools
}
pub(super) fn estimate_header_parts(header: Option<&Value>) -> (u64, u64) {
    let Some(header) = header else { return (0, 0) };
    (
        header["system"]
            .as_str()
            .map_or(0, |system| text_tokens(system) + 4),
        header["tools"]
            .as_array()
            .filter(|tools| !tools.is_empty())
            .map_or(0, |_| json_length(&header["tools"]).div_ceil(4) + 4),
    )
}

/// JSON.stringify length, including ECMAScript numeric spelling and UTF-16 strings.
fn json_length(value: &Value) -> u64 {
    match value {
        Value::Null => 4,
        Value::Bool(value) => {
            if *value {
                4
            } else {
                5
            }
        }
        Value::String(_) => serde_json::to_string(value).unwrap().encode_utf16().count() as u64,
        Value::Number(number) => {
            let number = number.as_f64().unwrap();
            if number == 0.0 {
                1
            } else {
                dragonbox_ecma::Buffer::new().format_finite(number).len() as u64
            }
        }
        Value::Array(values) => {
            2 + values.len().saturating_sub(1) as u64 + values.iter().map(json_length).sum::<u64>()
        }
        Value::Object(values) => {
            2 + values.len().saturating_sub(1) as u64
                + values
                    .iter()
                    .map(|(key, value)| {
                        json_length(&Value::String(key.clone())) + 1 + json_length(value)
                    })
                    .sum::<u64>()
        }
    }
}

fn offload_text(part: &Value) -> Option<&str> {
    (part["type"] == "image" && part["offloaded"] == true)
        .then(|| part["offloadPlaceholder"].as_str())
        .flatten()
}

/// Deterministic request representation of one verbatim file attachment.
pub(super) fn file_handle_text(
    reference: &super::file_store::FileReference,
    path: Option<&str>,
) -> String {
    let name = serde_json::to_string(&reference.name).unwrap();
    let digest = &reference.attachment_id["sha256:".len().."sha256:".len() + 8];
    let identity = format!("File {name} ({} bytes, sha256:{digest})", reference.bytes);
    match path {
        None => format!("[{identity} was uploaded, but the current execution environment cannot access a readable path. Report that limitation if its contents are needed; do not claim to have read it.]"),
        Some(path) => {
            let path = serde_json::to_string(path).unwrap();
            format!("[{identity}: verbatim read-only copy saved at {path}. Read that path with your file tools when its contents are needed; copy it to a writable location before modifying it. When delegating file work, include this saved path in the delegation prompt; only subagents sharing this execution environment can read it.]")
        }
    }
}

struct FileProjection<'a> {
    local: Option<&'a Path>,
    paths: HashMap<String, Option<String>>,
}

impl<'a> FileProjection<'a> {
    fn new(local: Option<&'a Path>) -> Self {
        Self {
            local,
            paths: HashMap::new(),
        }
    }

    fn text(&mut self, attachment: &Value) -> io::Result<String> {
        let reference =
            super::file_store::FileReference::from_value(attachment).map_err(io::Error::other)?;
        let Some(profile) = self.local else {
            return Ok(file_handle_text(&reference, None));
        };
        let key = serde_json::to_string(&reference).map_err(io::Error::other)?;
        let path = self.paths.entry(key).or_insert_with(|| {
            super::file_store::readable_path(profile, &reference)
                .ok()
                .and_then(|path| path.to_str().map(str::to_owned))
        });
        Ok(file_handle_text(&reference, path.as_deref()))
    }

    fn content(&mut self, content: &mut Value) -> io::Result<()> {
        for part in content.as_array_mut().into_iter().flatten() {
            match part["type"].as_str() {
                Some("file") => {
                    *part = json!({"type":"text","text":self.text(&part["attachment"])?})
                }
                Some("tool-result") => self.content(&mut part["content"])?,
                _ => {}
            }
        }
        Ok(())
    }

    fn message<'b>(&mut self, message: &'b Value) -> io::Result<Cow<'b, Value>> {
        if !contains_file(&message["content"]) {
            return Ok(Cow::Borrowed(message));
        }
        let mut projected = message.clone();
        self.content(&mut projected["content"])?;
        Ok(Cow::Owned(projected))
    }
}

fn contains_file(content: &Value) -> bool {
    content.as_array().is_some_and(|parts| {
        parts.iter().any(|part| {
            part["type"] == "file"
                || part["type"] == "tool-result" && contains_file(&part["content"])
        })
    })
}

struct RoutePricing<'a> {
    call: Option<&'a super::deepseek::Call>,
    images: bool,
    protocol: Protocol,
    local: Option<&'a Path>,
    sources: HashMap<String, Option<String>>,
    files: FileProjection<'a>,
}

impl RoutePricing<'_> {
    fn node(&mut self, node: &Node, images: &image_offload::State) -> io::Result<u64> {
        if !node.has_files && (!node.has_images || self.call.is_none()) {
            return Ok(node.tokens);
        }
        let message = images
            .message(&node.event)
            .expect("attachment node has message content");
        self.content(&message["content"], node.tokens)
    }

    fn content(&mut self, content: &Value, mut tokens: u64) -> io::Result<u64> {
        for part in content.as_array().into_iter().flatten() {
            match part["type"].as_str() {
                Some("image") if self.call.is_some() => {
                    tokens = tokens - estimate_block(part) + self.image(part)?
                }
                Some("file") => {
                    tokens = tokens - estimate_block(part)
                        + 4
                        + text_tokens(&self.files.text(&part["attachment"])?)
                }
                Some("tool-result") => tokens = self.content(&part["content"], tokens)?,
                _ => {}
            }
        }
        Ok(tokens)
    }

    fn image(&mut self, part: &Value) -> io::Result<u64> {
        let call = self.call.expect("image pricing requires a DeepSeek route");
        let attachment = &part["attachment"];
        if !self.images {
            return Ok(4 + text_tokens(&text_only_image_text(attachment)?));
        }
        let id = attachment["attachmentId"]
            .as_str()
            .ok_or_else(|| invalid("image attachment ID is missing"))?;
        if let Some(fallback) = offload_text(part) {
            let mapped = self.source(id, attachment).and_then(|source| {
                image_offload::mapped_placeholder_with_source(attachment, source)
            });
            return Ok(4 + text_tokens(mapped.as_deref().unwrap_or(fallback)));
        }
        let reference =
            super::attachments::Reference::from_value(attachment).map_err(io::Error::other)?;
        reference.encoded_bytes().map_err(io::Error::other)?;
        let visual = call.image_visual_tokens(&reference);
        if self.protocol != Protocol::DeepSeekMessages {
            return Ok(4 + visual);
        }
        let target = call.image_target(&reference);
        let source = self.source(id, attachment);
        let preview = super::request_image::preview_text_for_dimensions(
            attachment,
            id,
            (target.width, target.height),
            source,
        );
        Ok(4 + text_tokens(&preview) + visual)
    }

    fn source(&mut self, id: &str, attachment: &Value) -> Option<&str> {
        let profile = self.local?;
        if !self.sources.contains_key(id) {
            self.sources.insert(
                id.to_owned(),
                super::image_access::normalized_text(profile, attachment),
            );
        }
        self.sources.get(id).and_then(|text| text.as_deref())
    }
}

fn with_mapped_offload<'a>(profile: &Path, message: &'a Value) -> Cow<'a, Value> {
    fn map_parts(profile: &Path, content: &Value) -> Option<Vec<Value>> {
        let parts = content.as_array()?;
        let mut mapped = None;
        for (index, part) in parts.iter().enumerate() {
            let replacement = if offload_text(part).is_some() {
                image_offload::mapped_placeholder(profile, &part["attachment"]).map(|text| {
                    let mut part = part.clone();
                    part["offloadPlaceholder"] = json!(text);
                    part
                })
            } else if part["type"] == "tool-result" {
                map_parts(profile, &part["content"]).map(|content| {
                    let mut part = part.clone();
                    part["content"] = Value::Array(content);
                    part
                })
            } else {
                None
            };
            if let Some(replacement) = replacement {
                mapped.get_or_insert_with(|| parts.clone())[index] = replacement;
            }
        }
        mapped
    }

    if let Some(content) = map_parts(profile, &message["content"]) {
        let mut message = message.clone();
        message["content"] = Value::Array(content);
        Cow::Owned(message)
    } else {
        Cow::Borrowed(message)
    }
}

fn rich_message(kind: &str, message: &Value) -> Option<Value> {
    fn append(parts: &[Value], content: &mut Vec<Value>) {
        for part in parts {
            if let Some(text) = offload_text(part) {
                content.push(json!({"type":"text","text":text}));
            } else if part["type"] == "tool-result" {
                if let Some(nested) = part["content"].as_array() {
                    append(nested, content);
                }
            } else {
                content.push(part.clone());
            }
        }
    }

    let parts = message["content"].as_array()?;
    let mut content = Vec::new();
    append(parts, &mut content);
    if kind == "tool/result" {
        let block = parts.first()?;
        return Some(
            json!({"role":"tool","tool_call_id":block["toolCallId"],"content":content,
            "hydraError":block["isError"]}),
        );
    }
    let mut result = json!({"role":message["role"],"content":content});
    if kind == "assistant/message" {
        result["hydraSource"] = message["source"].clone();
    }
    Some(result)
}

fn contains_image(content: &Value, retained_only: bool) -> bool {
    content.as_array().is_some_and(|parts| {
        parts.iter().any(|part| {
            part["type"] == "image" && (!retained_only || offload_text(part).is_none())
                || part["type"] == "tool-result" && contains_image(&part["content"], retained_only)
        })
    })
}

fn project_images_as_text(content: &mut Value) -> io::Result<()> {
    for part in content.as_array_mut().into_iter().flatten() {
        match part["type"].as_str() {
            Some("image") => {
                let text = text_only_image_text(&part["attachment"])?;
                *part = json!({"type":"text","text":text});
            }
            Some("tool-result") => project_images_as_text(&mut part["content"])?,
            _ => {}
        }
    }
    Ok(())
}

fn text_only_image_text(attachment: &Value) -> io::Result<String> {
    let id = attachment["attachmentId"]
        .as_str()
        .ok_or_else(|| invalid("image attachment ID is missing"))?;
    let digest = super::attachments::identifier_digest(id).map_err(io::Error::other)?;
    Ok(format!("{TEXT_ONLY_IMAGE_PLACEHOLDER}{}]", &digest[..8]))
}

fn text_only_message(kind: &str, message: &Value, protocol: Protocol) -> io::Result<Option<Value>> {
    let mut projected = message.clone();
    project_images_as_text(&mut projected["content"])?;
    if protocol != Protocol::DeepSeekMessages
        && kind != "tool/result"
        && projected["role"] != "user"
    {
        return Ok(wire_message(kind, &projected));
    }
    let mut request = rich_message(kind, &projected);
    if let Some(request) = request
        .as_mut()
        .filter(|_| kind == "tool/result" && protocol == Protocol::Completions)
    {
        let text = request["content"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|part| part["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n");
        request["content"] = json!(text);
    }
    Ok(request)
}

fn tool_content<'a>(parts: &'a [Value], text: &mut String, images: &mut Vec<&'a Value>) {
    for part in parts {
        match part["type"].as_str() {
            Some("text") => text.push_str(part["text"].as_str().unwrap_or_default()),
            Some("image") => {
                if let Some(placeholder) = offload_text(part) {
                    text.push_str(placeholder);
                } else {
                    images.push(part);
                }
            }
            Some("tool-result") => {
                if let Some(nested) = part["content"].as_array() {
                    tool_content(nested, text, images);
                }
            }
            _ => {}
        }
    }
}

fn wire_message(kind: &str, message: &Value) -> Option<Value> {
    if kind == "tool/result" {
        let block = &message["content"][0];
        let mut images = Vec::new();
        let mut text = String::new();
        tool_content(block["content"].as_array()?, &mut text, &mut images);
        if text.is_empty() && !images.is_empty() {
            text.push_str("(see attached image)");
        }
        let mut result = json!({"role":"tool","tool_call_id":block["toolCallId"],"content":text,"hydraError":block["isError"]});
        if !images.is_empty() {
            result["toolImages"] = json!(images);
        }
        return Some(result);
    }
    let content = message["content"].as_array()?;
    let with_source = |mut projected: Value| {
        if message["source"]["kind"] == "model" {
            projected["hydraSource"] = message["source"].clone();
        }
        let reasoning: String = content
            .iter()
            .filter(|part| part["type"] == "reasoning")
            .filter_map(|part| part["text"].as_str())
            .collect();
        if !reasoning.is_empty() {
            projected["hydraReasoning"] = json!(reasoning);
        }

        projected
    };
    if message["role"] == "user" && contains_image(&message["content"], true) {
        let parts: Vec<_> = content
            .iter()
            .map(|part| {
                offload_text(part)
                    .map_or_else(|| part.clone(), |text| json!({"type":"text","text":text}))
            })
            .collect();
        return Some(json!({"role":"user","content":parts}));
    }
    let text: String = content
        .iter()
        .filter_map(|part| {
            if part["type"] == "text" {
                part["text"].as_str()
            } else {
                offload_text(part)
            }
        })
        .collect();
    let calls:Vec<_>=content.iter().filter(|block|block["type"]=="tool-call").map(|block|
            json!({"id":block["id"],"type":"function","function":{"name":block["name"],"arguments":block["arguments"]}})).collect();
    if !calls.is_empty() {
        return Some(with_source(
            json!({"role":"assistant","content":(!text.is_empty()).then_some(text),"tool_calls":calls}),
        ));
    }
    let reasoning_only = text.is_empty()
        && message["source"].get("replayState").is_none()
        && content.iter().any(|part| {
            part["type"] == "reasoning"
                && part["text"].as_str().is_some_and(|text| !text.is_empty())
        });
    (!text.is_empty() || message["source"].get("replayState").is_some() || reasoning_only).then(
        || {
            let mut value = with_source(json!({"role":message["role"],"content":text}));
            if reasoning_only {
                value["hydraReasoningOnly"] = json!(true);
            }
            value
        },
    )
}

#[cfg(test)]
mod measurement_tests {
    use super::*;

    fn header(model: &str) -> Value {
        json!({"system":"system","tools":[],"config":{"provider":"fixture","model":model}})
    }

    fn fold(context: &mut Context, seq: u64, kind: &str, data: Value, surface: Option<Value>) {
        let mut event = json!({"seq":seq,"time":0,"type":kind,"data":data});
        if let Some(surface) = surface {
            event["surfaceOp"] = surface;
        }
        context.fold(&event, None, false).unwrap();
    }

    #[test]
    fn mutation_references_restore_the_full_result_on_baseline_replacement() {
        use super::super::{fs_tools, mutations, tools};
        let mut context = Context::default();
        let original = "first line\n".repeat(180);
        let read = tools::Tool::File(fs_tools::Tool::Read);
        let config = mutations::Config::default();
        for seq in 1..=2 {
            let mut data = json!({"turn":1,"step":seq,"message":{"role":"user","content":[{
                "type":"tool-result","toolCallId":format!("read-{seq}"),"isError":false,
                "content":[{"type":"text","text":original}]
            }]}});
            mutations::observe(
                &config,
                context.nodes(),
                read,
                "read",
                r#"{"file_path":"a"}"#,
                None,
                &mut data,
            );
            fold(
                &mut context,
                seq,
                "tool/result",
                data,
                Some(json!("append")),
            );
        }
        let reference = &context.nodes()[1].event["data"]["meta"]["mutation"];
        assert_eq!(reference["kind"], "unchanged");
        assert_eq!(reference["baseSeq"], 1);
        let mut bad = context.nodes()[1].clone();
        Arc::make_mut(&mut bad.event)["data"]["meta"]["mutation"]["original"] = json!("corrupt");
        assert!(mutations::restore(&mut bad, &HashSet::from([1])).is_err());
        fold(
            &mut context,
            3,
            "tool/result",
            json!({"turn":1,"step":1,"message":{"role":"user","content":[]}}),
            Some(json!({"op":"replace","start":1,"end":1})),
        );
        let restored = &context.nodes()[1].event["data"];
        assert_eq!(
            restored["message"]["content"][0]["content"][0]["text"],
            original
        );
        assert_eq!(
            context.surface_tokens,
            context.nodes().iter().map(|n| n.tokens).sum::<u64>()
        );
    }

    fn answered() -> Context {
        let mut context = Context::default();
        fold(
            &mut context,
            0,
            "request/header",
            json!({"header":header("answered")}),
            None,
        );
        fold(
            &mut context,
            1,
            "step/start",
            json!({"turn":1,"step":1}),
            None,
        );
        fold(
            &mut context,
            2,
            "user/message",
            json!({"role":"user","content":[{"type":"text","text":"input admitted after step start"}]}),
            Some(json!("append")),
        );
        fold(
            &mut context,
            3,
            "assistant/message",
            json!({"turn":1,"step":1,"usage":{"inputTokens":50000,"outputTokens":10},"message":{"role":"assistant","source":{"kind":"model","provider":"fixture","model":"answered"},"content":[{"type":"text","text":"answer"}]}}),
            Some(json!("append")),
        );
        fold(
            &mut context,
            4,
            "step/end",
            json!({"turn":1,"step":1}),
            None,
        );
        context
    }

    fn plain_model() -> Model {
        Model::route(
            &Model::client().unwrap(),
            reqwest::Url::parse("https://example.invalid/v1/chat/completions").unwrap(),
            "fixture".into(),
            "target".into(),
            super::super::model::Auth::Anonymous,
            false,
            None,
            Protocol::Completions,
        )
    }

    fn file_reference(name: &str) -> Value {
        json!({"attachmentId":format!("sha256:{}","a".repeat(64)),"name":name,"bytes":0})
    }

    #[test]
    fn file_handles_use_pinned_identity_and_json_quoted_paths() {
        let reference = super::super::file_store::FileReference::from_value(&file_reference("report α.txt")).unwrap();
        assert_eq!(file_handle_text(&reference, None), "[File \"report α.txt\" (0 bytes, sha256:aaaaaaaa) was uploaded, but the current execution environment cannot access a readable path. Report that limitation if its contents are needed; do not claim to have read it.]");
        assert_eq!(file_handle_text(&reference, Some("C:\\saved\\report α.txt")), "[File \"report α.txt\" (0 bytes, sha256:aaaaaaaa): verbatim read-only copy saved at \"C:\\\\saved\\\\report α.txt\". Read that path with your file tools when its contents are needed; copy it to a writable location before modifying it. When delegating file work, include this saved path in the delegation prompt; only subagents sharing this execution environment can read it.]");
    }

    #[test]
    fn every_protocol_projects_and_prices_each_file_occurrence_in_user_and_tool_content() {
        let mut context = Context::default();
        let reference = file_reference("a.txt");
        let renamed = file_reference("renamed.txt");
        fold(&mut context, 0, "user/message", json!({"role":"user","content":[{"type":"text","text":"before"},{"type":"file","attachment":reference},{"type":"text","text":"after"},{"type":"file","attachment":renamed}]}), Some(json!("append")));
        fold(&mut context, 1, "assistant/message", json!({"message":{"role":"assistant","content":[{"type":"tool-call","id":"read","name":"reader","arguments":"{}"}]}}), Some(json!("append")));
        fold(&mut context, 2, "tool/result", json!({"message":{"role":"tool","content":[{"type":"tool-result","toolCallId":"read","isError":false,"content":[{"type":"text","text":"tool before"},{"type":"file","attachment":reference},{"type":"text","text":"tool after"}]}]}}), Some(json!("append")));
        let stable = context.projections();
        let durable = context.visible_events();
        let mut files = FileProjection::new(None);
        let projected: Vec<_> = context.nodes.iter().map(|node| {
            files.message(event_message(&node.event).unwrap()).unwrap().into_owned()
        }).collect();
        let expected: Vec<_> = projected.iter().map(estimate_message).collect();
        let first_handle = projected[0]["content"][1]["text"].as_str().unwrap();
        let renamed_handle = projected[0]["content"][3]["text"].as_str().unwrap();
        assert_ne!(first_handle, renamed_handle);
        assert_eq!(projected[2]["content"][0]["content"][1]["text"], first_handle);
        for protocol in [Protocol::Completions, Protocol::Responses, Protocol::Anthropic, Protocol::DeepSeekMessages, Protocol::Codex] {
            let mut model = plain_model();
            model.protocol = protocol;
            assert!(context.has_files());
            assert!(context.needs_route_pricing(&model));
            let input = context.request_messages(&model, None, None).unwrap();
            let wire = input.messages;
            assert!(!input.text_only_images);
            let wire_text = wire[0]["content"].as_str().map(str::to_owned).unwrap_or_else(|| {
                wire[0]["content"].as_array().unwrap().iter().map(|block| block["text"].as_str().unwrap()).collect()
            });
            assert_eq!(wire_text, format!("before{first_handle}after{renamed_handle}"));
            let serialized = serde_json::to_string(&wire).unwrap();
            assert!(!serialized.contains("\"type\":\"file\""));
            assert!(!serialized.contains("attachmentId"));
            let measurement = context.measure(&model, None).unwrap();
            assert_eq!(measurement.node_tokens, expected);
            assert_eq!(measurement.total_tokens, expected.iter().sum::<u64>());
        }
        assert_eq!(context.projections(), stable);
        assert_eq!(context.visible_events(), durable);
        let mut invalid = reference;
        invalid["bytes"] = json!(-1);
        assert!(FileProjection::new(None).text(&invalid).is_err());
    }

    #[test]
    fn verified_file_paths_require_explicit_access_and_reprice_file_only_input_anchors() {
        let profile = tempfile::tempdir().unwrap();
        let mut staged = super::super::file_store::StagedFile::new(profile.path(), Some("a.txt")).unwrap();
        staged.append(b"verbatim file").unwrap();
        let reference = staged.finish().unwrap();
        let attachment = serde_json::to_value(&reference).unwrap();
        let path = super::super::file_store::readable_path(profile.path(), &reference).unwrap();
        let readable = file_handle_text(&reference, path.to_str());
        let unavailable = file_handle_text(&reference, None);
        let mut context = Context::default();
        fold(&mut context, 0, "request/header", json!({"header":header("files")}), None);
        fold(&mut context, 1, "step/start", json!({"turn":1,"step":1}), None);
        fold(&mut context, 2, "user/message", json!({"role":"user","content":[{"type":"file","attachment":attachment}]}), Some(json!("append")));
        fold(&mut context, 3, "assistant/message", json!({"turn":1,"step":1,"usage":{"inputTokens":50000,"outputTokens":10},"message":{"role":"assistant","content":[{"type":"text","text":"answer"}]}}), Some(json!("append")));
        let model = plain_model();
        let stable = context.projections();
        let denied = context.request_messages_with_file_access(&model, None, Some(profile.path()), None).unwrap().messages;
        assert_eq!(denied[0]["content"], unavailable);
        let granted = context.request_messages_with_file_access(&model, None, None, Some(profile.path())).unwrap().messages;
        assert_eq!(granted[0]["content"], readable);
        let absent = tempfile::tempdir().unwrap();
        let missing = context.request_messages_with_file_access(&model, None, None, Some(absent.path())).unwrap().messages;
        assert_eq!(missing[0]["content"], unavailable);
        assert_eq!(context.measure_with_file_access(&model, None, Some(profile.path()), context.header.as_ref()).unwrap().total_tokens, 50010);
        assert_eq!(context.projections(), stable);

        fold(&mut context, 4, "user/message", json!({"role":"user","content":[{"type":"text","text":"edited input"}]}), Some(json!({"op":"replace","start":2,"end":2})));
        assert!(!context.has_files());
        assert!(context.needs_route_pricing(&model));
        let current = context.nodes.iter().map(|node| node.tokens).sum::<u64>();
        let output = context.nodes[1].tokens;
        for (access, text) in [(None, &unavailable), (Some(profile.path()), &readable)] {
            let measured = context.measure_with_file_access(&model, None, access, context.header.as_ref()).unwrap();
            let input = 8 + text_tokens(text);
            assert_eq!(measured.total_tokens, 50010 + current - input - output);
        }
    }

    #[test]
    fn prospective_header_requires_full_anchor_equality_without_changing_saved_measurement() {
        let context = answered();
        let model = plain_model();
        let projections = context.projections();
        let saved = context.measure(&model, None).unwrap();
        assert_eq!(saved.total_tokens, 50010);
        assert_eq!(
            context
                .measure_with_header(&model, None, context.header.as_ref())
                .unwrap()
                .total_tokens,
            saved.total_tokens
        );

        for prospective in [
            header("other"),
            json!({"system":"changed","tools":[],"config":{"provider":"fixture","model":"answered"}}),
            json!({"system":"system","tools":[{"name":"new_tool"}],"config":{"provider":"fixture","model":"answered"}}),
            json!({"system":"system","tools":[],"config":{"provider":"fixture","model":"answered","imageProjection":"text-only-v1"}}),
        ] {
            let measured = context
                .measure_with_header(&model, None, Some(&prospective))
                .unwrap();
            assert_eq!(measured.node_tokens, saved.node_tokens);
            assert_eq!(
                measured.total_tokens,
                estimate_header_optional(Some(&prospective)) + context.surface_tokens
            );
        }
        assert_eq!(
            context
                .measure_with_header(&model, None, None)
                .unwrap()
                .total_tokens,
            context.surface_tokens
        );
        assert_eq!(context.header, Some(header("answered")));
        assert_eq!(context.projections(), projections);
        assert_eq!(
            context.measure(&model, None).unwrap().total_tokens,
            saved.total_tokens
        );
    }

    #[test]
    fn prospective_deepseek_measurement_uses_target_projection_without_attachment_reads() {
        let profile = tempfile::tempdir().unwrap();
        let credentials = super::super::credentials::Credentials::open(profile.path()).unwrap();
        let provider = super::super::deepseek::Provider::new(
            super::super::deepseek::Config::parse(&json!({"baseURL":"https://example.invalid/anthropic/v1","models":[{"id":"vision","inputModalities":["text","image"]}]})).unwrap(),
            &credentials.snapshot(),
            super::super::deepseek::Runtime::new(profile.path().to_owned(), Arc::new(tempfile::tempfile().unwrap())),
            super::super::request_image::Config::default(),
        ).unwrap();
        let mut model = provider.model("vision").unwrap();
        let mut context = Context::default();
        fold(
            &mut context,
            0,
            "request/header",
            json!({"header":header("old")}),
            None,
        );
        fold(
            &mut context,
            1,
            "step/start",
            json!({"turn":1,"step":1}),
            None,
        );
        fold(
            &mut context,
            2,
            "user/message",
            json!({"role":"user","content":[{"type":"image","attachment":{"attachmentId":format!("sha256:{}","a".repeat(64)),"mediaType":"image/png","bytes":1,"width":1,"height":1}}]}),
            Some(json!("append")),
        );
        fold(
            &mut context,
            3,
            "assistant/message",
            json!({"turn":1,"step":1,"usage":{"inputTokens":50000,"outputTokens":10},"message":{"role":"assistant","source":{"kind":"model","provider":"fixture","model":"old"},"content":[{"type":"text","text":"answer"}]}}),
            Some(json!("append")),
        );
        let stable = context.total_tokens();
        let projections = context.projections();
        assert!(context.needs_route_pricing(&model));
        assert_eq!(context.measure(&model, None).unwrap().total_tokens, stable);
        let prospective = header("vision");
        let vision = context
            .measure_with_header(&model, None, Some(&prospective))
            .unwrap();
        assert_eq!(
            vision.total_tokens,
            estimate_header_optional(Some(&prospective)) + vision.node_tokens.iter().sum::<u64>()
        );
        model.images = false;
        let text = context
            .measure_with_header(&model, None, Some(&prospective))
            .unwrap();
        assert!(text.node_tokens[0] < vision.node_tokens[0]);
        assert_eq!(
            text.total_tokens,
            estimate_header_optional(Some(&prospective)) + text.node_tokens.iter().sum::<u64>()
        );
        assert_eq!(context.projections(), projections);
        assert_eq!(context.total_tokens(), stable);
        assert!(!profile.path().join("attachments").exists());
    }

    #[test]
    fn answered_route_survives_failed_requests_and_compaction_then_tracks_partial_answers() {
        assert!(Context::default().last_answered_selection().is_none());
        let mut context = answered();
        fold(
            &mut context,
            5,
            "request/header",
            json!({"header":header("rejected")}),
            None,
        );
        fold(
            &mut context,
            6,
            "assistant/chunk",
            json!({"turn":2,"step":1,"chunk":{"type":"finish","reason":{"kind":"error"}}}),
            None,
        );
        fold(
            &mut context,
            7,
            "compaction/start",
            json!({"compactionId":"compact","turn":null}),
            None,
        );
        let tokens = context.surface_tokens;
        fold(
            &mut context,
            8,
            "compaction/summary",
            json!({"compactionId":"compact","shadowedRange":{"start":2,"end":3},"shadowedSeqs":[2,3],"shadowedTokenCount":tokens,"summary":[],"provider":"summarizer","model":"summary"}),
            None,
        );
        fold(
            &mut context,
            9,
            "user/message",
            json!({"role":"user","content":[{"type":"text","text":"summary"}],"source":{"kind":"plugin","plugin":"compact","compactionId":"compact"}}),
            Some(json!({"op":"replace","start":2,"end":3})),
        );
        fold(
            &mut context,
            10,
            "compaction/end",
            json!({"compactionId":"compact","turn":null}),
            None,
        );
        assert_eq!(context.nodes.len(), 1);
        assert_eq!(context.nodes[0].seq(), 9);
        let selection = context.last_answered_selection().unwrap();
        assert_eq!(
            (selection.provider.as_str(), selection.model.as_str()),
            ("fixture", "answered")
        );
        assert!(selection.reasoning_effort.is_none());
        assert!(selection.service_tier.is_none());

        fold(
            &mut context,
            11,
            "assistant/message",
            json!({"turn":2,"step":1,"interrupted":true,"message":{"role":"assistant","source":{"kind":"model","provider":"second","model":"partial"},"content":[{"type":"text","text":"partial answer"}]}}),
            Some(json!("append")),
        );
        let selection = context.last_answered_selection().unwrap();
        assert_eq!(
            (selection.provider.as_str(), selection.model.as_str()),
            ("second", "partial")
        );
    }
}

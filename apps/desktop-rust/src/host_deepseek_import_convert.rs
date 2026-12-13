//! Convert a selected DeepSeek export branch into a replayable native Session transcript.

/*
 * DeepSeek export conversion semantics adapted from deepseek-harness, revision
 * 741a7ae1a55f760398cf93ae3fd9dbd97cb07e90.
 *
 * MIT License
 * Copyright (c) 2026 DeepSeek
 *
 * Permission is hereby granted, free of charge, to any person obtaining a copy
 * of this software and associated documentation files (the "Software"), to deal
 * in the Software without restriction, including without limitation the rights
 * to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
 * copies of the Software, and to permit persons to whom the Software is
 * furnished to do so, subject to the following conditions:
 *
 * The above copyright notice and this permission notice shall be included in all
 * copies or substantial portions of the Software.
 *
 * THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
 * IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
 * FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
 * AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
 * LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
 * OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
 * SOFTWARE.
 */

use super::deepseek_import_archive::parse_time;
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

const MAX_INTEGER: u64 = 9_007_199_254_740_991;
const IMPORTED_SOURCE: &str = "deepseek-chat-export";

#[derive(Clone, Debug)]
pub(super) struct Error {
    pub reason: &'static str,
    pub message: &'static str,
}

fn invalid() -> Error {
    Error {
        reason: "invalid-conversation",
        message: "The exported conversation is invalid.",
    }
}

/// One fully converted transcript, ready for atomic publication by the Session store.
pub(super) struct Converted {
    pub created_at: u64,
    pub events: Vec<Value>,
}

/// Export metadata used to locate image bytes or render a synthetic file card.
#[derive(Clone, Debug, Deserialize)]
pub(super) struct FileEntry {
    pub id: String,
    pub file_name: String,
    #[serde(default)]
    pub file_size: u64,
    pub is_image: bool,
    pub export_path: Option<String>,
}

#[derive(Deserialize)]
struct Conversation {
    id: String,
    title: Option<String>,
    current_message_id: Option<u64>,
    inserted_at: String,
    messages: Vec<Message>,
}

#[derive(Deserialize)]
struct Message {
    id: u64,
    parent_id: Option<u64>,
    role: Role,
    status: String,
    inserted_at: String,
    fragments: Vec<Value>,
}

#[derive(Clone, Copy, Deserialize, PartialEq)]
enum Role {
    #[serde(rename = "USER")]
    User,
    #[serde(rename = "ASSISTANT")]
    Assistant,
}

#[derive(Deserialize)]
struct SearchResult {
    url: String,
    title: Option<String>,
    snippet: Option<String>,
    published_at: Option<String>,
}

#[derive(Deserialize)]
struct LinkResult {
    url: Option<String>,
    title: Option<String>,
}

#[derive(Deserialize)]
#[serde(tag = "type")]
enum Fragment {
    #[serde(rename = "REQUEST")]
    Request { content: String },
    #[serde(rename = "RESPONSE")]
    Response { content: String },
    #[serde(rename = "THINK")]
    Think {
        content: String,
        elapsed_secs: Option<f64>,
    },
    #[serde(rename = "TEMPLATE_RESPONSE")]
    Template { content: String },
    #[serde(rename = "TOOL_SEARCH")]
    Search {
        queries: Vec<String>,
        results: Vec<SearchResult>,
        status: Option<String>,
        stage_id: Option<i64>,
    },
    #[serde(rename = "TOOL_OPEN")]
    Open {
        status: String,
        url: Option<String>,
        title: Option<String>,
        stage_id: Option<i64>,
    },
    #[serde(rename = "READ_LINK")]
    Links { results: Vec<LinkResult> },
    #[serde(rename = "FILE")]
    File { files: Vec<FileEntry> },
    #[serde(rename = "TOOL_FIND")]
    Find {
        #[serde(rename = "status")]
        _status: String,
        #[serde(rename = "pattern")]
        _pattern: Option<String>,
        #[serde(rename = "stage_id")]
        _stage_id: Option<i64>,
    },
    #[serde(rename = "TOOL_IMAGE_SEARCH")]
    ImageSearch {
        #[serde(rename = "status")]
        _status: String,
        #[serde(rename = "results")]
        _results: Vec<Value>,
        #[serde(rename = "stage_id")]
        _stage_id: Option<i64>,
    },
    #[serde(rename = "PARTIAL_FILE_READ")]
    PartialRead {
        #[serde(rename = "ratio")]
        _ratio: f64,
    },
    #[serde(rename = "TIP")]
    Tip {
        #[serde(rename = "content")]
        _content: String,
    },
    #[serde(other)]
    Other,
}

/// Convert the selected branch without executing any exported tool or reading arbitrary file paths.
pub(super) fn convert(
    raw: Value,
    expected_id: &str,
    indexed_created_at: u64,
    max_title_bytes: usize,
    mut attachment: impl FnMut(&FileEntry) -> Option<Value>,
) -> Result<Converted, Error> {
    if indexed_created_at > MAX_INTEGER || max_title_bytes == 0 {
        return Err(invalid());
    }
    let raw_messages = raw["messages"].as_array().ok_or_else(invalid)?;
    if raw.get("title").is_none()
        || raw.get("inserted_at").is_none()
        || raw_messages
            .iter()
            .any(|message| message.get("parent_id").is_none())
    {
        return Err(invalid());
    }
    let file: Conversation = serde_json::from_value(raw).map_err(|_| invalid())?;
    if file.id != expected_id
        || file.id.is_empty()
        || file.inserted_at.is_empty()
        || file.current_message_id.is_some_and(|id| id > MAX_INTEGER)
    {
        return Err(invalid());
    }
    let branch = select_branch(&file)?;
    let title = super::titles::normalize(file.title.as_deref().unwrap_or(""), max_title_bytes);
    let mut log = Log::default();
    let mut index = 0;
    let mut turn = 0;
    while index < branch.len() {
        let user = branch[index];
        index += 1;
        if user.role != Role::User {
            continue;
        }
        let reply = branch
            .get(index)
            .copied()
            .filter(|message| message.role == Role::Assistant);
        if reply.is_some() {
            index += 1;
        }
        if reply.is_some_and(|reply| reply.status == "CONTENT_FILTER") {
            continue;
        }
        turn += 1;
        log.turn(turn, user, reply, &mut attachment)?;
        if turn == 1 && !title.is_empty() {
            log.add(
                "session/title",
                json!({"title":title,"messageSeqs":[],"source":{"kind":"user"}}),
                false,
            );
        }
    }
    if turn == 0 {
        return Err(Error {
            reason: "no-turns",
            message: "The conversation has no importable questions.",
        });
    }
    Ok(Converted {
        created_at: log.events[0]["time"].as_u64().unwrap(),
        events: log.events,
    })
}

fn select_branch(file: &Conversation) -> Result<Vec<&Message>, Error> {
    let mut messages = HashMap::new();
    for message in &file.messages {
        if message.id > MAX_INTEGER
            || message.parent_id.is_some_and(|id| id > MAX_INTEGER)
            || messages.insert(message.id, message).is_some()
            || message
                .fragments
                .iter()
                .any(|fragment| !fragment["type"].is_string())
        {
            return Err(invalid());
        }
    }
    let current = file
        .current_message_id
        .and_then(|id| messages.get(&id).copied());
    let mut selected = current
        .or_else(|| messages.values().copied().max_by_key(|message| message.id))
        .ok_or_else(invalid)?;
    let mut visited = HashSet::new();
    let mut branch = Vec::new();
    loop {
        if !visited.insert(selected.id) {
            return Err(invalid());
        }
        branch.push(selected);
        let Some(parent) = selected.parent_id else {
            break;
        };
        selected = messages.get(&parent).copied().ok_or_else(invalid)?;
    }
    branch.reverse();
    Ok(branch)
}

#[derive(Default)]
struct Log {
    time: u64,
    events: Vec<Value>,
}

impl Log {
    fn at(&mut self, time: &str) -> Result<(), Error> {
        self.time = self.time.max(parse_time(time).ok_or_else(invalid)?);
        if self.time > MAX_INTEGER {
            return Err(invalid());
        }
        Ok(())
    }

    fn add(&mut self, kind: &str, data: Value, surface: bool) -> u64 {
        let sequence = self.events.len() as u64;
        let mut event = json!({"type":kind,"seq":sequence,"time":self.time,"data":data});
        if surface {
            event["surfaceOp"] = json!("append");
        }
        self.events.push(event);
        sequence
    }

    fn turn(
        &mut self,
        turn: u64,
        user: &Message,
        reply: Option<&Message>,
        attachment: &mut impl FnMut(&FileEntry) -> Option<Value>,
    ) -> Result<(), Error> {
        self.at(&user.inserted_at)?;
        self.add("turn/start", json!({"turn":turn}), false);
        let mut step = 1;
        self.add("step/start", json!({"turn":turn,"step":step}), false);
        self.add("user/message", user_message(user, attachment)?, true);
        let Some(reply) = reply else {
            self.close(
                turn,
                step,
                failure(
                    "DEEPSEEK_EXPORT_NO_REPLY",
                    "The export contains no reply to this message.",
                ),
            );
            return Ok(());
        };
        self.at(&reply.inserted_at)?;
        let (steps, template) = reply_steps(reply)?;
        if let Some(reason) = excluded_reply(reply, template, steps.is_empty()) {
            self.close(turn, step, reason);
            return Ok(());
        }
        let count = steps.len();
        for (position, part) in steps.into_iter().enumerate() {
            if position > 0 {
                step += 1;
                self.add("step/start", json!({"turn":turn,"step":step}), false);
            }
            self.time = self
                .time
                .checked_add(part.elapsed_ms)
                .filter(|time| *time <= MAX_INTEGER)
                .ok_or_else(invalid)?;
            let mut content = part.content;
            content.extend(part.calls.iter().map(|call| call.block.clone()));
            self.add("assistant/message", json!({"turn":turn,"step":step,"message":{
                "id":id(),"role":"assistant","content":content,
                "source":{"kind":"model","provider":IMPORTED_SOURCE,"model":IMPORTED_SOURCE}},"stream":[]}), true);
            let call_sequences = part.calls.iter().map(|call| self.add("tool/call", json!({
                "turn":turn,"step":step,"callId":call.block["id"],"name":call.block["name"],"arguments":call.block["arguments"]}), false)).collect::<Vec<_>>();
            for (call, sequence) in part.calls.into_iter().zip(call_sequences) {
                let call_id = &call.block["id"];
                let mut data = json!({"turn":turn,"step":step,"message":{
                    "id":id(),"role":"user","source":{"kind":"tool","callId":call_id},
                    "content":[{"type":"tool-result","toolCallId":call_id,"isError":call.error,"content":[{"type":"text","text":call.text}]}]}});
                if let Some(meta) = call.meta {
                    data["meta"] = meta;
                }
                let result = self.add("tool/result", data, true) as usize;
                self.events[result]["sourceEventSeqs"] = json!([sequence]);
            }
            if position + 1 < count {
                self.add("step/end", json!({"turn":turn,"step":step}), false);
            }
        }
        self.close(turn, step, json!({"kind":"completed"}));
        Ok(())
    }

    fn close(&mut self, turn: u64, step: u64, reason: Value) {
        self.add("step/end", json!({"turn":turn,"step":step}), false);
        self.add("turn/end", json!({"turn":turn,"reason":reason}), false);
    }
}

fn id() -> String {
    Uuid::new_v4().to_string()
}

fn fragments(message: &Message) -> Result<Vec<Fragment>, Error> {
    message
        .fragments
        .iter()
        .cloned()
        .map(|fragment| {
            match fragment["type"].as_str() {
                Some("TOOL_OPEN") if fragment.get("url").is_none() => return Err(invalid()),
                Some("FILE")
                    if fragment["files"].as_array().is_some_and(|files| {
                        files.iter().any(|file| file.get("export_path").is_none())
                    }) =>
                {
                    return Err(invalid())
                }
                _ => {}
            }
            serde_json::from_value(fragment).map_err(|_| invalid())
        })
        .collect()
}

fn user_message(
    message: &Message,
    attachment: &mut impl FnMut(&FileEntry) -> Option<Value>,
) -> Result<Value, Error> {
    let mut text = Vec::new();
    let mut content = Vec::new();
    for fragment in fragments(message)? {
        match fragment {
            Fragment::Request { content: line } => text.push(line),
            Fragment::File { files } => {
                for file in files {
                    if file.file_size > MAX_INTEGER {
                        return Err(invalid());
                    }
                    content.push(attachment(&file).unwrap_or_else(|| synthetic_file(&file)));
                }
            }
            _ => {}
        }
    }
    let text = text.join("\n");
    if !text.trim().is_empty() || content.is_empty() {
        content.push(json!({"type":"text","text":text}));
    }
    Ok(json!({"id":id(),"role":"user","content":content,"source":{"kind":"user"}}))
}

fn synthetic_file(file: &FileEntry) -> Value {
    let digest = Sha256::digest(format!("deepseek-chat-export:{}", file.id).as_bytes());
    let digest = digest
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    json!({"type":"file","attachment":{"attachmentId":format!("sha256:{digest}"),
        "name":super::file_store::file_leaf_name(Some(&file.file_name)),"bytes":file.file_size}})
}

#[derive(Default)]
struct Step {
    content: Vec<Value>,
    calls: Vec<Call>,
    elapsed_ms: u64,
    stage: Option<i64>,
}

struct Call {
    block: Value,
    text: String,
    error: bool,
    meta: Option<Value>,
}

fn push_step(steps: &mut Vec<Step>, current: &mut Step) {
    if !current.content.is_empty() || !current.calls.is_empty() {
        steps.push(std::mem::take(current));
    }
}

fn append_content(steps: &mut Vec<Step>, current: &mut Step, block: Value) {
    if !current.calls.is_empty() {
        push_step(steps, current);
    }
    current.content.push(block);
}

fn append_call(steps: &mut Vec<Step>, current: &mut Step, call: Call, stage: Option<i64>) {
    if let Some(stage) = stage {
        if current.stage.is_some_and(|previous| previous != stage) {
            push_step(steps, current);
        }
        current.stage = Some(stage);
    }
    current.calls.push(call);
}

fn reply_steps(message: &Message) -> Result<(Vec<Step>, Option<String>), Error> {
    let mut steps = Vec::new();
    let mut current = Step::default();
    let mut template = None;
    for fragment in fragments(message)? {
        match fragment {
            Fragment::Think {
                content,
                elapsed_secs,
            } => {
                if !content.is_empty() {
                    append_content(
                        &mut steps,
                        &mut current,
                        json!({"type":"reasoning","text":content}),
                    );
                }
                let elapsed = elapsed_secs.unwrap_or(0.0) * 1000.0;
                if !elapsed.is_finite() || elapsed < 0.0 || elapsed > MAX_INTEGER as f64 {
                    return Err(invalid());
                }
                current.elapsed_ms = current
                    .elapsed_ms
                    .checked_add(elapsed.round() as u64)
                    .filter(|elapsed| *elapsed <= MAX_INTEGER)
                    .ok_or_else(invalid)?;
            }
            Fragment::Response { content } if !content.is_empty() => append_content(
                &mut steps,
                &mut current,
                json!({"type":"text","text":content}),
            ),
            Fragment::Search {
                queries,
                results,
                status,
                stage_id,
            } => {
                if status.as_deref() != Some("WIP") {
                    if let Some(call) = search_call(queries, results, status.as_deref()) {
                        append_call(&mut steps, &mut current, call, stage_id);
                    }
                }
            }
            Fragment::Open {
                status,
                url,
                title,
                stage_id,
            } if status != "WIP" => {
                if let Some(url) = nonempty(url) {
                    append_call(
                        &mut steps,
                        &mut current,
                        open_call(&status, url, title),
                        stage_id,
                    );
                }
            }
            Fragment::Links { results } => {
                let lines = results
                    .into_iter()
                    .filter_map(|link| {
                        let title = nonempty(link.title);
                        let url = nonempty(link.url).filter(|url| safe_url(url));
                        match (title, url) {
                            (title, Some(url)) => Some(format!(
                                "[{}]({})",
                                markdown_label(title.as_deref().unwrap_or(&url)),
                                url.replace('(', "%28").replace(')', "%29")
                            )),
                            (Some(title), None) => Some(title),
                            _ => None,
                        }
                    })
                    .collect::<Vec<_>>();
                if !lines.is_empty() {
                    append_content(
                        &mut steps,
                        &mut current,
                        json!({"type":"text","text":lines.join("\n")}),
                    );
                }
            }
            Fragment::Template { content } => {
                if template.is_none() {
                    template = Some(content);
                }
            }
            _ => {}
        }
    }
    push_step(&mut steps, &mut current);
    Ok((steps, template))
}

fn excluded_reply(message: &Message, template: Option<String>, empty: bool) -> Option<Value> {
    if let Some(template) = template {
        return Some(failure("DEEPSEEK_EXPORT_TEMPLATE_RESPONSE", &template));
    }
    if message.status != "FINISHED" {
        let code = match message.status.as_str() {
            "FAILED" => "DEEPSEEK_EXPORT_FAILED",
            "TIMEOUT" => "DEEPSEEK_EXPORT_TIMEOUT",
            "CONTEXT_LENGTH_EXCEEDED" => "DEEPSEEK_EXPORT_CONTEXT_LENGTH_EXCEEDED",
            "INCOMPLETE" => "DEEPSEEK_EXPORT_INCOMPLETE",
            "WIP" => "DEEPSEEK_EXPORT_WIP",
            _ => "DEEPSEEK_EXPORT_UNFINISHED_REPLY",
        };
        return Some(failure(
            code,
            &format!(
                "The original reply ended with status {} and is excluded from the model context.",
                json!(message.status)
            ),
        ));
    }
    empty.then(|| {
        failure(
            "DEEPSEEK_EXPORT_EMPTY_REPLY",
            "The original reply has no importable content.",
        )
    })
}

fn failure(code: &str, message: &str) -> Value {
    json!({"kind":"error","error":{"code":code,"message":message}})
}

fn search_call(
    queries: Vec<String>,
    results: Vec<SearchResult>,
    status: Option<&str>,
) -> Option<Call> {
    let queries = queries
        .into_iter()
        .filter(|query| !query.trim().is_empty())
        .collect::<Vec<_>>();
    let block = json!({"type":"tool-call","id":id(),"name":"web_search","arguments":json!({"queries":queries}).to_string()});
    if status == Some("FAILED") {
        return Some(Call {
            block,
            text: "Error: the export records this search as failed.".into(),
            error: true,
            meta: None,
        });
    }
    if queries.is_empty() {
        return None;
    }
    let mut sources = Vec::new();
    let mut lines = Vec::new();
    for result in results {
        let mut source = json!({"url":result.url});
        if let Some(title) = nonempty(result.title) {
            source["title"] = json!(title);
        }
        if let Some(snippet) = nonempty(result.snippet) {
            source["snippet"] = json!(snippet);
        }
        if let Some(published) = nonempty(result.published_at) {
            source["publishedAt"] = json!(published);
        }
        let title = source["title"].as_str().unwrap_or(&result.url);
        let mut line = format!(
            "- {}",
            if safe_url(&result.url) {
                format!(
                    "[{}]({})",
                    markdown_label(title),
                    result.url.replace('(', "%28").replace(')', "%29")
                )
            } else {
                title.to_owned()
            }
        );
        if let Some(snippet) = source["snippet"].as_str() {
            line.push_str(&format!(" — {snippet}"));
        }
        if let Some(published) = source["publishedAt"].as_str() {
            line.push_str(&format!(" ({published})"));
        }
        lines.push(line);
        sources.push(source);
    }
    let text = if lines.is_empty() {
        "No results found.".into()
    } else {
        format!("Sources:\n{}", lines.join("\n"))
    };
    Some(Call {
        block,
        text,
        error: false,
        meta: Some(json!({"sources":sources,"truncated":false})),
    })
}

fn open_call(status: &str, url: String, title: Option<String>) -> Call {
    let block = json!({"type":"tool-call","id":id(),"name":"web_fetch","arguments":json!({"url":url}).to_string()});
    if status != "FINISHED" {
        return Call {
            block,
            text: "Error: the page could not be opened.".into(),
            error: true,
            meta: None,
        };
    }
    let notice = "The page content is not included in the DeepSeek chat export.";
    let text =
        nonempty(title).map_or_else(|| notice.to_owned(), |title| format!("{title}\n\n{notice}"));
    Call {
        block,
        text,
        error: false,
        meta: Some(json!({"url":url,"statusCode":200,"truncated":false})),
    }
}

fn nonempty(value: Option<String>) -> Option<String> {
    value.filter(|value| !value.trim().is_empty())
}

fn safe_url(value: &str) -> bool {
    reqwest::Url::parse(value)
        .is_ok_and(|url| matches!(url.scheme(), "http" | "https") && url.host_str().is_some())
        && !value
            .chars()
            .any(|ch| ch.is_control() || ch.is_whitespace())
}

fn markdown_label(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace('[', "\\[")
        .replace(']', "\\]")
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIRST: &str = "2026-11-11T10:00:00.000Z";
    const SECOND: &str = "2026-11-11T10:00:01.000Z";

    fn message(id: u64, parent: Option<u64>, role: &str, status: &str, fragments: Value) -> Value {
        json!({"id":id,"parent_id":parent,"role":role,"status":status,
            "inserted_at":if role == "USER" { FIRST } else { SECOND },"fragments":fragments})
    }

    fn conversation(messages: Vec<Value>, current: Option<u64>) -> Value {
        json!({"id":"original","title":"  Imported\n title  ","inserted_at":FIRST,
            "current_message_id":current,"messages":messages})
    }

    fn import(raw: Value) -> Result<Converted, Error> {
        convert(raw, "original", parse_time(FIRST).unwrap(), 80, |_| None)
    }

    fn validate(converted: &Converted) {
        let mut checked = Vec::new();
        for event in &converted.events {
            super::super::session_events::append_record(event.clone(), &mut checked).unwrap();
        }
        assert_eq!(checked, converted.events);
        let context = super::super::context::Context::replay(&checked).unwrap();
        assert!(context.open_turn.is_none());
        assert!(checked
            .windows(2)
            .all(|pair| pair[0]["time"].as_u64() <= pair[1]["time"].as_u64()));
    }

    #[test]
    fn selected_branch_pins_title_and_preserves_reasoning_without_a_system_message() {
        let raw = conversation(
            vec![
                message(
                    0,
                    None,
                    "USER",
                    "FINISHED",
                    json!([{"type":"REQUEST","content":"Which branch?"}]),
                ),
                message(
                    1,
                    Some(0),
                    "ASSISTANT",
                    "FINISHED",
                    json!([{"type":"RESPONSE","content":"Unused branch"}]),
                ),
                message(
                    2,
                    Some(0),
                    "ASSISTANT",
                    "FINISHED",
                    json!([{"type":"THINK","content":"Retained reasoning","elapsed_secs":1.25},{"type":"RESPONSE","content":"Selected answer"}]),
                ),
            ],
            Some(2),
        );
        let converted = import(raw).unwrap();
        validate(&converted);
        assert_eq!(converted.created_at, parse_time(FIRST).unwrap());
        assert!(!converted
            .events
            .iter()
            .any(|event| event["type"] == "system/message"));
        let answer = converted
            .events
            .iter()
            .find(|event| event["type"] == "assistant/message")
            .unwrap();
        assert_eq!(
            answer["data"]["message"]["content"],
            json!([
                {"type":"reasoning","text":"Retained reasoning"},{"type":"text","text":"Selected answer"}
            ])
        );
        assert_eq!(answer["data"]["stream"], json!([]));
        assert_eq!(
            answer["time"].as_u64(),
            Some(parse_time(SECOND).unwrap() + 1250)
        );
        let title = converted
            .events
            .iter()
            .find(|event| event["type"] == "session/title")
            .unwrap();
        assert_eq!(
            title["data"],
            json!({"title":"Imported title","messageSeqs":[],"source":{"kind":"user"}})
        );
        assert!(!json!(converted.events)
            .to_string()
            .contains("Unused branch"));
    }

    #[test]
    fn tool_stages_are_balanced_and_existing_web_cards_can_read_the_results() {
        let raw = conversation(
            vec![
                message(
                    0,
                    None,
                    "USER",
                    "FINISHED",
                    json!([{"type":"REQUEST","content":"Research"}]),
                ),
                message(
                    1,
                    Some(0),
                    "ASSISTANT",
                    "FINISHED",
                    json!([
                        {"type":"THINK","content":"Search first"},
                        {"type":"TOOL_SEARCH","queries":["query"],"results":[{"url":"https://example.com","title":"Page","snippet":"Summary"}],"stage_id":1},
                        {"type":"TOOL_OPEN","status":"FINISHED","url":"https://example.com","title":"Page","stage_id":2},
                        {"type":"READ_LINK","results":[{"title":"Page","url":"https://example.com"},{"title":"Unsafe link","url":"javascript:alert(1)"}]},
                        {"type":"RESPONSE","content":"Final answer"}
                    ]),
                ),
            ],
            None,
        );
        let converted = import(raw).unwrap();
        validate(&converted);
        assert_eq!(
            converted
                .events
                .iter()
                .filter(|event| event["type"] == "step/start")
                .count(),
            3
        );
        for event in converted
            .events
            .iter()
            .filter(|event| event["type"] == "tool/result")
        {
            let call = &converted.events[event["sourceEventSeqs"][0].as_u64().unwrap() as usize];
            assert!(super::super::web::call_view(call).is_some());
            assert!(super::super::web::result_view(event, call).is_some());
        }
        let text = json!(converted.events).to_string();
        assert!(text.contains("[Page](https://example.com)"));
        assert!(!text.contains("javascript:"));
    }

    #[test]
    fn withdrawn_pairs_disappear_while_failed_replies_keep_their_question() {
        let converted = import(conversation(
            vec![
                message(
                    0,
                    None,
                    "USER",
                    "FINISHED",
                    json!([{"type":"REQUEST","content":"Withdrawn question"}]),
                ),
                message(
                    1,
                    Some(0),
                    "ASSISTANT",
                    "CONTENT_FILTER",
                    json!([{"type":"RESPONSE","content":"Withdrawn answer"}]),
                ),
                message(
                    2,
                    Some(1),
                    "USER",
                    "FINISHED",
                    json!([{"type":"REQUEST","content":"Retained question"}]),
                ),
                message(
                    3,
                    Some(2),
                    "ASSISTANT",
                    "TIMEOUT",
                    json!([{"type":"RESPONSE","content":"Unfinished output"}]),
                ),
            ],
            None,
        ))
        .unwrap();
        validate(&converted);
        let serialized = json!(converted.events).to_string();
        assert!(!serialized.contains("Withdrawn"));
        assert!(!serialized.contains("Unfinished output"));
        assert!(serialized.contains("Retained question"));
        assert!(serialized.contains("DEEPSEEK_EXPORT_TIMEOUT"));
    }

    #[test]
    fn synthetic_files_use_valid_canonical_references_and_stored_images_use_callback() {
        let files = json!([{"type":"FILE","files":[
            {"id":"file-1","file_name":"C:\\folder\\unsafe?.pdf","file_size":12,"is_image":false,"export_path":null},
            {"id":"image-1","file_name":"picture.png","file_size":1,"is_image":true,"export_path":"chat_sessions/original_files/picture.png"}
        ]}]);
        let raw = conversation(vec![message(0, None, "USER", "FINISHED", files)], None);
        let image = json!({"type":"image","attachment":{"attachmentId":format!("sha256:{}","a".repeat(64)),"mediaType":"image/png","bytes":1,"width":1,"height":1}});
        let mut visited = Vec::new();
        let converted = convert(raw, "original", parse_time(FIRST).unwrap(), 80, |file| {
            visited.push(file.id.clone());
            file.is_image.then(|| image.clone())
        })
        .unwrap();
        validate(&converted);
        assert_eq!(visited, ["file-1", "image-1"]);
        let content = &converted
            .events
            .iter()
            .find(|event| event["type"] == "user/message")
            .unwrap()["data"]["content"];
        assert_eq!(content[1], image);
        let reference =
            super::super::file_store::FileReference::from_value(&content[0]["attachment"]).unwrap();
        assert_eq!(reference.name, "unsafe_.pdf");
        assert_eq!(reference.bytes, 12);
    }

    #[test]
    fn invalid_tree_mapped_fragment_and_elapsed_time_are_rejected() {
        let user = message(
            0,
            None,
            "USER",
            "FINISHED",
            json!([{"type":"REQUEST","content":"Question"}]),
        );
        assert!(import(conversation(vec![user.clone(), user.clone()], None)).is_err());
        let mut orphan = user.clone();
        orphan["parent_id"] = json!(17);
        assert!(import(conversation(vec![orphan], None)).is_err());
        let mut cycle = user.clone();
        cycle["parent_id"] = json!(0);
        assert!(import(conversation(vec![cycle], None)).is_err());
        let mut malformed = user.clone();
        malformed["fragments"] = json!([{"type":"REQUEST","content":false}]);
        assert!(import(conversation(vec![malformed], None)).is_err());
        let reply = message(
            1,
            Some(0),
            "ASSISTANT",
            "FINISHED",
            json!([{"type":"THINK","content":"Reasoning","elapsed_secs":-1}]),
        );
        assert!(import(conversation(vec![user, reply], None)).is_err());
    }

    #[test]
    fn unknown_fragments_empty_questions_and_template_failures_remain_replayable() {
        let raw = conversation(
            vec![
                message(
                    0,
                    None,
                    "USER",
                    "FINISHED",
                    json!([{"type":"FUTURE_FRAGMENT","arbitrary":true}]),
                ),
                message(
                    1,
                    Some(0),
                    "ASSISTANT",
                    "FINISHED",
                    json!([{"type":"TEMPLATE_RESPONSE","content":"Unavailable reply"},{"type":"RESPONSE","content":"Excluded"}]),
                ),
            ],
            Some(99),
        );
        let converted = import(raw).unwrap();
        validate(&converted);
        let user = converted
            .events
            .iter()
            .find(|event| event["type"] == "user/message")
            .unwrap();
        assert_eq!(user["data"]["content"], json!([{"type":"text","text":""}]));
        assert!(json!(converted.events)
            .to_string()
            .contains("DEEPSEEK_EXPORT_TEMPLATE_RESPONSE"));
        assert!(!converted
            .events
            .iter()
            .any(|event| event["type"] == "assistant/message"));
    }
}

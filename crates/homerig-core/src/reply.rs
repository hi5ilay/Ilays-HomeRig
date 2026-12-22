//! Turns a streamed chat completion into one reply.

use serde_json::Value;

use crate::error::{Error, Result};
use crate::types::{ToolCall, Usage};

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Reply {
    pub content: String,
    pub reasoning: String,
    pub tool_calls: Vec<ToolCall>,
    pub usage: Option<Usage>,
    pub finish_reason: Option<String>,
    /// See [`crate::types::Message::raw`].
    pub raw: Option<Value>,
}

/// Splits a byte stream into the `data:` payloads of server-sent events.
/// Works on bytes because a chunk can end in the middle of a character.
#[derive(Default)]
pub struct SseLines {
    pending: Vec<u8>,
}

impl SseLines {
    pub fn push(&mut self, bytes: &[u8]) -> Vec<String> {
        self.pending.extend_from_slice(bytes);
        let mut payloads = Vec::new();
        while let Some(end) = self.pending.iter().position(|b| *b == b'\n') {
            let line: Vec<u8> = self.pending.drain(..=end).collect();
            let text = String::from_utf8_lossy(&line);
            if let Some(data) = text.trim_end().strip_prefix("data:") {
                payloads.push(data.trim_start().to_string());
            }
        }
        payloads
    }
}

#[derive(Default)]
pub struct ReplyBuilder {
    raw_content: String,
    raw_reasoning: String,
    reply: Reply,
    done: bool,
}

impl ReplyBuilder {
    /// Adds one event payload to the reply.
    pub fn push(&mut self, payload: &str) -> Result<()> {
        if payload == "[DONE]" {
            self.done = true;
            return Ok(());
        }
        let chunk: Value = serde_json::from_str(payload)
            .map_err(|_| Error::BadReply(payload.chars().take(200).collect()))?;
        if let Some(error) = chunk.get("error").filter(|e| !e.is_null()) {
            return Err(Error::Server { status: 200, message: error_text(error) });
        }
        if let Some(usage) = chunk.get("usage").filter(|u| u.is_object()) {
            self.reply.usage = Some(Usage {
                prompt_tokens: usage["prompt_tokens"].as_u64().unwrap_or(0),
                completion_tokens: usage["completion_tokens"].as_u64().unwrap_or(0),
                cached_tokens: usage["prompt_tokens_details"]["cached_tokens"].as_u64(),
            });
        }
        let Some(choice) = chunk["choices"].get(0) else { return Ok(()) };
        if let Some(reason) = choice["finish_reason"].as_str() {
            self.reply.finish_reason = Some(reason.to_string());
            self.done = true;
        }
        self.add_text(&choice["delta"]);
        self.add_tool_calls(&choice["delta"]["tool_calls"]);
        Ok(())
    }

    pub fn current(&self) -> &Reply {
        &self.reply
    }

    /// The finished reply. Tool calls that a model wrote into its text are
    /// picked up here, but only for tools that were really offered.
    pub fn finish(self, tool_names: &[&str]) -> Result<Reply> {
        if !self.done {
            return Err(Error::BadReply("the connection closed before the answer was complete".into()));
        }
        let mut reply = self.reply;
        reply.tool_calls.retain(|call| !call.name.is_empty());
        if reply.tool_calls.is_empty() {
            let (text, calls) = extract_text_calls(&reply.content, tool_names);
            reply.content = text;
            reply.tool_calls = calls;
        }
        for (index, call) in reply.tool_calls.iter_mut().enumerate() {
            if call.id.is_empty() {
                call.id = format!("call_{}_{index}", uuid::Uuid::new_v4().simple());
            }
        }
        Ok(reply)
    }

    fn add_text(&mut self, delta: &Value) {
        let thought = delta["reasoning_content"].as_str().or_else(|| delta["reasoning"].as_str());
        self.raw_reasoning.push_str(thought.unwrap_or_default());
        self.raw_content.push_str(delta["content"].as_str().unwrap_or_default());
        let (inline, visible) = split_think(&self.raw_content);
        self.reply.content = visible.to_string();
        self.reply.reasoning = format!("{}{inline}", self.raw_reasoning);
    }

    fn add_tool_calls(&mut self, deltas: &Value) {
        for (position, delta) in deltas.as_array().into_iter().flatten().enumerate() {
            let index = delta["index"].as_u64().map_or(position, |i| i as usize);
            if index > self.reply.tool_calls.len() + 32 {
                continue;
            }
            while self.reply.tool_calls.len() <= index {
                let empty = ToolCall { id: String::new(), name: String::new(), arguments: String::new() };
                self.reply.tool_calls.push(empty);
            }
            let call = &mut self.reply.tool_calls[index];
            if let Some(id) = delta["id"].as_str() {
                call.id = id.to_string();
            }
            call.name.push_str(delta["function"]["name"].as_str().unwrap_or_default());
            match &delta["function"]["arguments"] {
                Value::String(part) => call.arguments.push_str(part),
                Value::Null => {}
                whole => call.arguments = whole.to_string(),
            }
        }
    }
}

pub fn error_text(error: &Value) -> String {
    error["message"].as_str().or_else(|| error.as_str()).map_or_else(|| error.to_string(), String::from)
}

/// Separates a leading `<think>` block from the visible answer.
fn split_think(raw: &str) -> (&str, &str) {
    let Some(body) = raw.trim_start().strip_prefix("<think>") else { return ("", raw) };
    match body.split_once("</think>") {
        Some((thought, answer)) => (thought.trim(), answer.trim_start()),
        None => (body.trim_start(), ""),
    }
}

fn extract_text_calls(content: &str, tool_names: &[&str]) -> (String, Vec<ToolCall>) {
    let mut text = String::new();
    let mut calls = Vec::new();
    let mut rest = content;
    while let Some((before, after)) = rest.split_once("<tool_call>") {
        let (body, tail) = after.split_once("</tool_call>").unwrap_or((after, ""));
        text.push_str(before);
        match parse_text_call(body.trim()).filter(|c| tool_names.contains(&c.name.as_str())) {
            Some(call) => calls.push(call),
            None => return (content.to_string(), Vec::new()),
        }
        rest = tail;
    }
    text.push_str(rest);
    (text.trim().to_string(), calls)
}

fn parse_text_call(body: &str) -> Option<ToolCall> {
    if let Some(function) = body.strip_prefix("<function=") {
        return parse_xml_call(function);
    }
    let value: Value = serde_json::from_str(body).ok()?;
    let arguments = match value.get("arguments").or_else(|| value.get("parameters")) {
        Some(Value::String(text)) => text.clone(),
        Some(other) => other.to_string(),
        None => "{}".into(),
    };
    Some(ToolCall { id: String::new(), name: value["name"].as_str()?.to_string(), arguments })
}

fn parse_xml_call(function: &str) -> Option<ToolCall> {
    let (name, mut rest) = function.split_once('>')?;
    let mut arguments = serde_json::Map::new();
    while let Some((_, after)) = rest.split_once("<parameter=") {
        let (key, after) = after.split_once('>')?;
        let (value, after) = after.split_once("</parameter>")?;
        let value = value.strip_prefix('\n').unwrap_or(value);
        let value = value.strip_suffix('\n').unwrap_or(value);
        arguments.insert(key.trim().to_string(), Value::String(value.to_string()));
        rest = after;
    }
    let arguments = Value::Object(arguments).to_string();
    Some(ToolCall { id: String::new(), name: name.trim().to_string(), arguments })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn build(chunks: &[Value], tools: &[&str]) -> Result<Reply> {
        let mut builder = ReplyBuilder::default();
        for chunk in chunks {
            builder.push(&chunk.to_string())?;
        }
        builder.finish(tools)
    }

    fn text(content: &str, finish: Option<&str>) -> Value {
        json!({"choices": [{"delta": {"content": content}, "finish_reason": finish}]})
    }

    #[test]
    fn sse_survives_split_characters_and_lines() {
        let mut lines = SseLines::default();
        let bytes = "data: héllo\r\n\r\n: comment\ndata: [DONE]\n".as_bytes();
        let (first, second) = bytes.split_at(8);
        assert!(lines.push(first).is_empty());
        assert_eq!(lines.push(second), vec!["héllo", "[DONE]"]);
    }

    #[test]
    fn joins_tool_call_arguments_sent_in_pieces() {
        let reply = build(&[
            json!({"choices": [{"delta": {"tool_calls": [{"index": 0, "id": "a", "function": {"name": "read_file", "arguments": "{\"pa"}}]}}]}),
            json!({"choices": [{"delta": {"tool_calls": [{"index": 0, "function": {"arguments": "th\":\"x\"}"}}]}, "finish_reason": "tool_calls"}]}),
            json!({"choices": [], "usage": {"prompt_tokens": 7, "completion_tokens": 3}}),
        ], &["read_file"]).unwrap();
        assert_eq!(reply.tool_calls[0].arguments, r#"{"path":"x"}"#);
        assert_eq!(reply.usage.unwrap().prompt_tokens, 7);
    }

    #[test]
    fn separates_inline_thinking() {
        let reply = build(&[text("<think>hm", None), text("m</think>\n\nHi", Some("stop"))], &[]).unwrap();
        assert_eq!((reply.reasoning.as_str(), reply.content.as_str()), ("hmm", "Hi"));
    }

    #[test]
    fn reads_tool_calls_written_as_text() {
        let as_json = r#"Looking.<tool_call>{"name":"read_file","arguments":{"path":"a"}}</tool_call>"#;
        let reply = build(&[text(as_json, Some("stop"))], &["read_file"]).unwrap();
        assert_eq!(reply.content, "Looking.");
        assert_eq!(reply.tool_calls[0].arguments, r#"{"path":"a"}"#);
        let as_xml = "<tool_call>\n<function=read_file>\n<parameter=path>\na b\n</parameter>\n</function>\n</tool_call>";
        let reply = build(&[text(as_xml, Some("stop"))], &["read_file"]).unwrap();
        assert_eq!(reply.tool_calls[0].arguments, r#"{"path":"a b"}"#);
    }

    #[test]
    fn leaves_unknown_text_calls_as_text() {
        let example = r#"<tool_call>{"name":"format_disk"}</tool_call>"#;
        let reply = build(&[text(example, Some("stop"))], &["read_file"]).unwrap();
        assert!(reply.tool_calls.is_empty());
        assert_eq!(reply.content, example);
    }

    #[test]
    fn reports_cut_off_and_failed_streams() {
        assert!(matches!(build(&[text("half", None)], &[]), Err(Error::BadReply(_))));
        let failed = build(&[json!({"error": {"message": "out of memory"}})], &[]);
        assert!(failed.unwrap_err().to_string().contains("out of memory"));
    }
}

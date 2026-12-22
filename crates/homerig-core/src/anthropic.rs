//! Talks to Claude models with an API key, over Anthropic's Messages API.

use std::time::Duration;

use async_trait::async_trait;
use futures_util::StreamExt;
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use crate::error::{Error, Result};
use crate::provider::{image_data, unreachable, ChatRequest, ModelInfo, OnUpdate, Provider};
use crate::reply::{error_text, Reply, SseLines};
use crate::types::{Message, Role, ToolCall, Usage};

const VERSION: &str = "2026-10-21";
/// Lets older thinking be dropped by the server when HomeRig has shortened
/// the messages before it, instead of failing the request.
const BETA: &str = "thinking-binding-controls-2026-08-01";
const MAX_OUTPUT_TOKENS: u64 = 32_000;
const QUERY_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Clone)]
pub struct AnthropicProvider {
    client: reqwest::Client,
    base_url: String,
    api_key: String,
}

impl AnthropicProvider {
    pub fn new(base_url: &str, api_key: Option<String>) -> Result<Self> {
        let api_key = api_key.filter(|k| !k.is_empty()).ok_or_else(|| Error::tool("Add your Claude API key in Settings first."))?;
        let client = reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).build();
        let client = client.map_err(|e| unreachable(base_url, &e))?;
        Ok(Self { client, base_url: base_url.trim().trim_end_matches('/').to_string(), api_key })
    }

    pub async fn models(&self) -> Result<Vec<ModelInfo>> {
        let url = format!("{}/models?limit=1000", self.base_url);
        let response = self.send(self.client.get(&url).timeout(QUERY_TIMEOUT), &url).await?;
        let list: Value = response.json().await.map_err(|e| Error::BadReply(e.without_url().to_string()))?;
        let models = list["data"].as_array().into_iter().flatten().filter_map(|model| {
            let id = model["id"].as_str()?.to_string();
            let label = model["display_name"].as_str().unwrap_or(&id).to_string();
            Some(ModelInfo { label, id, loaded: None, context_tokens: model["max_input_tokens"].as_u64().filter(|n| *n > 0) })
        });
        Ok(models.collect())
    }

    async fn send(&self, request: reqwest::RequestBuilder, url: &str) -> Result<reqwest::Response> {
        let request = request.header("x-api-key", &self.api_key).header("anthropic-version", VERSION).header("anthropic-beta", BETA);
        let response = request.send().await.map_err(|e| unreachable(url, &e))?;
        let status = response.status();
        if status.is_success() {
            return Ok(response);
        }
        let body: Value = response.json().await.unwrap_or_default();
        Err(Error::Server { status: status.as_u16(), message: error_text(&body["error"]) })
    }

    async fn stream(&self, request: ChatRequest<'_>, on_update: &mut OnUpdate<'_>) -> Result<Reply> {
        let url = format!("{}/messages", self.base_url);
        let response = self.send(self.client.post(&url).json(&body(&request)), &url).await?;
        let mut bytes = response.bytes_stream();
        let (mut lines, mut builder) = (SseLines::default(), Builder::default());
        while let Some(chunk) = bytes.next().await {
            for payload in lines.push(&chunk.map_err(|e| unreachable(&url, &e))?) {
                builder.push(&payload)?;
            }
            on_update(&builder.reply);
        }
        builder.finish()
    }
}

#[async_trait]
impl Provider for AnthropicProvider {
    async fn chat(&self, request: ChatRequest<'_>, on_update: &mut OnUpdate<'_>, cancel: &CancellationToken) -> Result<Reply> {
        tokio::select! {
            biased;
            _ = cancel.cancelled() => Err(Error::Cancelled),
            reply = self.stream(request, on_update) => reply,
        }
    }
}

fn body(request: &ChatRequest<'_>) -> Value {
    let system: Vec<&str> = request.messages.iter().filter(|m| m.role == Role::System).map(|m| m.content.as_str()).collect();
    let mut body = json!({
        "model": request.model,
        "max_tokens": request.options.max_tokens.unwrap_or(MAX_OUTPUT_TOKENS),
        "stream": true,
        "cache_control": { "type": "ephemeral" },
        "thinking": { "type": "adaptive", "display": "summarized", "block_binding": { "prefix_mismatch_behavior": "drop_block" } },
        "system": system.join("\n\n"),
        "messages": messages(request.messages),
    });
    if !request.tools.is_empty() {
        let tools = request.tools.iter().map(|t| json!({ "name": t.name, "description": t.description, "input_schema": t.parameters }));
        body["tools"] = tools.collect();
    }
    if let Some(effort) = &request.options.effort {
        body["output_config"] = json!({ "effort": effort });
    }
    body
}

/// Neighbouring messages of one side are joined, because results of several
/// tool calls have to arrive together.
fn messages(messages: &[Message]) -> Vec<Value> {
    let mut wire: Vec<Value> = Vec::new();
    for message in messages.iter().filter(|m| m.role != Role::System) {
        let role = if message.role == Role::Assistant { "assistant" } else { "user" };
        let blocks = blocks(message);
        if blocks.is_empty() {
            continue;
        }
        match wire.last_mut().filter(|last| last["role"] == role) {
            Some(last) => last["content"].as_array_mut().expect("always a list").extend(blocks),
            None => wire.push(json!({ "role": role, "content": blocks })),
        }
    }
    wire
}

fn blocks(message: &Message) -> Vec<Value> {
    if let Some(Value::Array(raw)) = &message.raw {
        return raw.clone();
    }
    if let Some(id) = &message.tool_call_id {
        return vec![json!({ "type": "tool_result", "tool_use_id": id, "content": message.content, "is_error": message.is_error })];
    }
    let images = message.images.iter().filter_map(|path| image_data(path)).map(|(kind, data)| {
        json!({ "type": "image", "source": { "type": "base64", "media_type": kind, "data": data } })
    });
    let text = (!message.content.trim().is_empty()).then(|| json!({ "type": "text", "text": message.content }));
    let calls = message.tool_calls.iter().map(|call| {
        json!({ "type": "tool_use", "id": call.id, "name": call.name, "input": input(&call.arguments) })
    });
    images.chain(text).chain(calls).collect()
}

fn input(arguments: &str) -> Value {
    serde_json::from_str(arguments).ok().filter(Value::is_object).unwrap_or_else(|| json!({}))
}

/// Collects the blocks exactly as they were sent, since thinking has to be
/// returned unchanged, and the readable reply next to them.
#[derive(Default)]
struct Builder {
    blocks: Vec<Value>,
    /// The JSON of the tool call that is arriving.
    partial: String,
    reply: Reply,
    usage: Usage,
    done: bool,
}

impl Builder {
    fn push(&mut self, payload: &str) -> Result<()> {
        let event: Value = serde_json::from_str(payload).map_err(|_| Error::BadReply(payload.chars().take(200).collect()))?;
        match event["type"].as_str().unwrap_or_default() {
            "error" => return Err(Error::Server { status: 200, message: error_text(&event["error"]) }),
            "message_start" => {
                let usage = &event["message"]["usage"];
                let count = |key: &str| usage[key].as_u64().unwrap_or(0);
                let cached = count("cache_read_input_tokens");
                self.usage = Usage {
                    prompt_tokens: count("input_tokens") + cached + count("cache_creation_input_tokens"),
                    completion_tokens: 0,
                    cached_tokens: Some(cached),
                };
            }
            "content_block_start" => {
                self.partial.clear();
                self.blocks.push(event["content_block"].clone());
            }
            "content_block_delta" => self.add(&event["delta"]),
            "content_block_stop" => self.end_block(),
            "message_delta" => {
                self.reply.finish_reason = event["delta"]["stop_reason"].as_str().map(|r| if r == "max_tokens" { "length".into() } else { r.to_string() });
                self.usage.completion_tokens = event["usage"]["output_tokens"].as_u64().unwrap_or(self.usage.completion_tokens);
            }
            "message_stop" => self.done = true,
            _ => {}
        }
        Ok(())
    }

    fn add(&mut self, delta: &Value) {
        let Some(block) = self.blocks.last_mut() else { return };
        for (kind, field) in [("text_delta", "text"), ("thinking_delta", "thinking"), ("signature_delta", "signature")] {
            if delta["type"] != kind {
                continue;
            }
            let part = delta[field].as_str().unwrap_or_default();
            block[field] = json!(format!("{}{part}", block[field].as_str().unwrap_or_default()));
            match field {
                "text" => self.reply.content.push_str(part),
                "thinking" => self.reply.reasoning.push_str(part),
                _ => {}
            }
        }
        self.partial.push_str(delta["partial_json"].as_str().unwrap_or_default());
    }

    fn end_block(&mut self) {
        let Some(block) = self.blocks.last_mut().filter(|b| b["type"] == "tool_use") else { return };
        let arguments = if self.partial.trim().is_empty() { "{}".to_string() } else { std::mem::take(&mut self.partial) };
        block["input"] = input(&arguments);
        let text = |key: &str| block[key].as_str().unwrap_or_default().to_string();
        self.reply.tool_calls.push(ToolCall { id: text("id"), name: text("name"), arguments });
    }

    fn finish(self) -> Result<Reply> {
        if !self.done {
            return Err(Error::BadReply("the connection closed before the answer was complete".into()));
        }
        if self.reply.finish_reason.as_deref() == Some("refusal") {
            return Err(Error::tool("Claude declined to answer this."));
        }
        // An empty text block may not be sent back.
        let blocks = self.blocks.into_iter().filter(|b| b["type"] != "text" || b["text"].as_str().is_some_and(|t| !t.trim().is_empty())).collect();
        Ok(Reply { raw: Some(Value::Array(blocks)), usage: Some(self.usage), ..self.reply })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_thinking_text_and_tool_calls_and_keeps_them_unchanged() {
        let mut builder = Builder::default();
        for event in [
            json!({ "type": "message_start", "message": { "usage": { "input_tokens": 10, "cache_read_input_tokens": 90 } } }),
            json!({ "type": "content_block_start", "content_block": { "type": "thinking", "thinking": "", "signature": "" } }),
            json!({ "type": "content_block_delta", "delta": { "type": "thinking_delta", "thinking": "Hm" } }),
            json!({ "type": "content_block_delta", "delta": { "type": "signature_delta", "signature": "sig" } }),
            json!({ "type": "content_block_stop" }),
            json!({ "type": "content_block_start", "content_block": { "type": "tool_use", "id": "t1", "name": "read_file", "input": {} } }),
            json!({ "type": "content_block_delta", "delta": { "type": "input_json_delta", "partial_json": "{\"path\":" } }),
            json!({ "type": "content_block_delta", "delta": { "type": "input_json_delta", "partial_json": "\"a\"}" } }),
            json!({ "type": "content_block_stop" }),
            json!({ "type": "message_delta", "delta": { "stop_reason": "tool_use" }, "usage": { "output_tokens": 7 } }),
            json!({ "type": "message_stop" }),
        ] {
            builder.push(&event.to_string()).unwrap();
        }
        let reply = builder.finish().unwrap();
        assert_eq!((reply.reasoning.as_str(), reply.tool_calls[0].arguments.as_str()), ("Hm", "{\"path\":\"a\"}"));
        assert_eq!(reply.usage, Some(Usage { prompt_tokens: 100, completion_tokens: 7, cached_tokens: Some(90) }));
        let raw = reply.raw.unwrap();
        assert_eq!((&raw[0]["signature"], &raw[1]["input"]["path"]), (&json!("sig"), &json!("a")));
    }

    #[test]
    fn joins_the_results_of_several_calls() {
        let call = |id: &str| ToolCall { id: id.into(), name: "x".into(), arguments: "{}".into() };
        let wire = messages(&[
            Message::system("s"),
            Message::user("go"),
            Message { tool_calls: vec![call("1"), call("2")], ..Message::assistant("") },
            Message::tool_result("1", "a", false),
            Message::tool_result("2", "b", true),
        ]);
        assert_eq!(wire.iter().map(|m| m["role"].as_str().unwrap()).collect::<Vec<_>>(), ["user", "assistant", "user"]);
        assert_eq!(wire[2]["content"].as_array().unwrap().len(), 2);
    }
}

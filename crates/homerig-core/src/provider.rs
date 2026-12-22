//! Talks to a model server over the OpenAI-compatible chat API.

use std::path::Path;
use std::time::Duration;

use async_trait::async_trait;
use base64::prelude::{Engine as _, BASE64_STANDARD};
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use crate::engine::{self, EngineStats};
use crate::error::{Error, Result};
use crate::reply::{error_text, Reply, ReplyBuilder, SseLines};
use crate::types::{Message, ModelOptions, Role, ToolSpec};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const QUERY_TIMEOUT: Duration = Duration::from_secs(10);
/// Loading a large model from disk can take minutes.
const SWITCH_TIMEOUT: Duration = Duration::from_secs(600);

/// Called with the reply so far.
pub type OnUpdate<'a> = dyn for<'r> FnMut(&'r Reply) + Send + 'a;

pub struct ChatRequest<'a> {
    pub model: &'a str,
    pub messages: &'a [Message],
    pub tools: &'a [ToolSpec],
    pub options: &'a ModelOptions,
}

#[async_trait]
pub trait Provider: Send + Sync {
    /// Sends a request and calls `on_update` with the reply so far each time
    /// more of it arrives.
    async fn chat(
        &self,
        request: ChatRequest<'_>,
        on_update: &mut OnUpdate<'_>,
        cancel: &CancellationToken,
    ) -> Result<Reply>;
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelInfo {
    pub id: String,
    pub label: String,
    /// Whether the server says this model is loaded. `None` if it does not say.
    pub loaded: Option<bool>,
    #[serde(default)]
    pub context_tokens: Option<u64>,
}

#[derive(Clone)]
pub struct HttpProvider {
    client: reqwest::Client,
    base_url: String,
    api_key: Option<String>,
    /// Online services are not asked for things only local servers know.
    is_local: bool,
}

impl HttpProvider {
    /// `base_url` is the address ending in `/v1`; it is added when missing.
    pub fn new(base_url: &str, api_key: Option<String>) -> Result<Self> {
        let trimmed = base_url.trim().trim_end_matches('/');
        let url = reqwest::Url::parse(trimmed)
            .ok()
            .filter(|u| matches!(u.scheme(), "http" | "https") && u.has_host())
            .ok_or_else(|| Error::tool(format!("\"{base_url}\" is not a web address like http://127.0.0.1:8080")))?;
        let base_url = if url.path() == "/" { format!("{trimmed}/v1") } else { trimmed.to_string() };
        let client = reqwest::Client::builder()
            .connect_timeout(CONNECT_TIMEOUT)
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|e| unreachable(&base_url, &e))?;
        Ok(Self { client, base_url, api_key: api_key.filter(|k| !k.is_empty()), is_local: true })
    }

    pub fn online(self) -> Self {
        Self { is_local: false, ..self }
    }

    pub async fn models(&self) -> Result<Vec<ModelInfo>> {
        if let Some(installed) = self.installed_models().await? {
            return Ok(installed);
        }
        let list = self.get(&format!("{}/models", self.base_url)).await?;
        let models = list["data"].as_array().into_iter().flatten().filter_map(|model| {
            let id = model["id"].as_str()?;
            let context_tokens = model["context_length"].as_u64().or_else(|| model["context_window"].as_u64());
            Some(ModelInfo { id: id.into(), label: model["name"].as_str().unwrap_or(id).into(), loaded: None, context_tokens })
        });
        Ok(models.collect())
    }

    /// Makes the server load `model`, on servers that hold one at a time and
    /// need to be told. Does nothing on servers that switch by themselves.
    pub async fn ensure_loaded(&self, model: &str) -> Result<()> {
        let Some(installed) = self.installed_models().await? else { return Ok(()) };
        if installed.iter().any(|m| m.id == model && m.loaded == Some(true)) {
            return Ok(());
        }
        let url = format!("{}/api/models/load", self.root());
        let request = self.client.post(&url).json(&json!({ "model": model })).timeout(SWITCH_TIMEOUT);
        self.send(request, &url).await.map(|_| ())
    }

    pub async fn is_polystrata(&self) -> bool {
        self.get(&format!("{}/health", self.root())).await.is_ok_and(|health| health["service"] == "strata")
    }

    /// How many tokens the server says fit in its context, if it says.
    pub async fn context_tokens(&self, model: &str) -> Option<u64> {
        if !self.is_local {
            return self.models().await.ok()?.into_iter().find(|m| m.id == model)?.context_tokens;
        }
        let root = self.root();
        if let Ok(health) = self.get(&format!("{root}/health")).await {
            if let Some(tokens) = health["max_context"].as_u64() {
                return Some(tokens);
            }
        }
        if let Ok(props) = self.get(&format!("{root}/props")).await {
            if let Some(tokens) = props["default_generation_settings"]["n_ctx"].as_u64() {
                return Some(tokens);
            }
        }
        let running = self.get(&format!("{root}/api/ps")).await.ok()?;
        let entry = running["models"].as_array()?.iter().find(|m| m["name"] == model)?;
        entry["context_length"].as_u64()
    }

    /// What the server reports about its work. `None` if it reports nothing
    /// that HomeRig can read.
    pub async fn engine_stats(&self) -> Result<Option<EngineStats>> {
        if !self.is_local {
            return Ok(None);
        }
        let url = format!("{}/metrics", self.root());
        let request = self.client.get(&url).header("Accept", "application/json").timeout(CONNECT_TIMEOUT);
        match self.send(request, &url).await {
            Ok(response) => {
                let body = response.text().await.map_err(|e| Error::BadReply(e.without_url().to_string()))?;
                Ok(engine::parse(&body))
            }
            Err(error @ Error::Server { status: 401 | 403, .. }) => Err(error),
            Err(Error::Server { .. }) => Ok(None),
            Err(other) => Err(other),
        }
    }

    /// The model list of servers that switch between installed models over
    /// `/api/models`. `None` when the server has no such list.
    async fn installed_models(&self) -> Result<Option<Vec<ModelInfo>>> {
        if !self.is_local {
            return Ok(None);
        }
        let list = match self.get(&format!("{}/api/models", self.root())).await {
            Ok(list) => list,
            Err(Error::Server { status: 401 | 403, message }) => {
                return Err(Error::Server { status: 401, message });
            }
            Err(Error::Server { .. } | Error::BadReply(_)) => return Ok(None),
            Err(other) => return Err(other),
        };
        let Some(entries) = list["models"].as_array() else { return Ok(None) };
        let models = entries.iter().filter_map(|entry| {
            let id = entry["id"].as_str()?.to_string();
            let named = entry["display_name"].as_str().or_else(|| entry["name"].as_str());
            Some(ModelInfo { label: named.unwrap_or(&id).to_string(), id, loaded: entry["current"].as_bool(), context_tokens: None })
        });
        Ok(Some(models.collect()))
    }

    fn root(&self) -> &str {
        self.base_url.strip_suffix("/v1").unwrap_or(&self.base_url)
    }

    async fn get(&self, url: &str) -> Result<Value> {
        let response = self.send(self.client.get(url).timeout(QUERY_TIMEOUT), url).await?;
        response.json().await.map_err(|e| Error::BadReply(e.without_url().to_string()))
    }

    async fn send(&self, request: reqwest::RequestBuilder, url: &str) -> Result<reqwest::Response> {
        let request = match &self.api_key {
            Some(key) => request.bearer_auth(key),
            None => request,
        };
        let response = request.send().await.map_err(|e| unreachable(url, &e))?;
        let status = response.status();
        if status.is_success() {
            return Ok(response);
        }
        let body = response.text().await.unwrap_or_default();
        let message = serde_json::from_str::<Value>(&body)
            .ok()
            .and_then(|v| v.get("error").map(error_text))
            .unwrap_or_else(|| body.chars().take(300).collect());
        Err(Error::Server { status: status.as_u16(), message })
    }

    async fn stream(
        &self,
        request: ChatRequest<'_>,
        on_update: &mut OnUpdate<'_>,
    ) -> Result<Reply> {
        let url = format!("{}/chat/completions", self.base_url);
        let response = self.send(self.client.post(&url).json(&request_body(&request)), &url).await?;
        let mut bytes = response.bytes_stream();
        let mut lines = SseLines::default();
        let mut builder = ReplyBuilder::default();
        while let Some(chunk) = bytes.next().await {
            let chunk = chunk.map_err(|e| unreachable(&url, &e))?;
            for payload in lines.push(&chunk) {
                builder.push(&payload)?;
            }
            on_update(builder.current());
        }
        let names: Vec<&str> = request.tools.iter().map(|t| t.name.as_str()).collect();
        builder.finish(&names)
    }
}

#[async_trait]
impl Provider for HttpProvider {
    async fn chat(
        &self,
        request: ChatRequest<'_>,
        on_update: &mut OnUpdate<'_>,
        cancel: &CancellationToken,
    ) -> Result<Reply> {
        tokio::select! {
            biased;
            _ = cancel.cancelled() => Err(Error::Cancelled),
            reply = self.stream(request, on_update) => reply,
        }
    }
}

pub(crate) fn unreachable(url: &str, error: &reqwest::Error) -> Error {
    let reason = if error.is_connect() {
        "nothing is answering there. Is the server running?".to_string()
    } else if error.is_timeout() {
        "it took too long to answer".to_string()
    } else {
        error.to_string()
    };
    Error::Unreachable { url: url.to_string(), reason }
}

fn request_body(request: &ChatRequest<'_>) -> Value {
    let mut body = json!({
        "model": request.model,
        "messages": request.messages.iter().map(wire_message).collect::<Vec<_>>(),
        "stream": true,
        "stream_options": { "include_usage": true },
    });
    if !request.tools.is_empty() {
        let tools = request.tools.iter().map(|tool| json!({ "type": "function", "function": tool }));
        body["tools"] = tools.collect();
    }
    let options = request.options;
    for (key, value) in [("temperature", options.temperature.map(|v| json!(v))), ("top_p", options.top_p.map(|v| json!(v))),
        ("max_tokens", options.max_tokens.map(|v| json!(v))), ("reasoning_effort", options.effort.as_ref().map(|v| json!(v)))] {
        if let Some(value) = value {
            body[key] = value;
        }
    }
    body
}

/// A picture as an address that holds its content.
pub fn data_url(path: &Path) -> Option<String> {
    image_data(path).map(|(kind, data)| format!("data:{kind};base64,{data}"))
}

/// The kind and the content of a picture, ready to be sent. `None` if the
/// file is gone or is not a picture that models read.
pub(crate) fn image_data(path: &Path) -> Option<(&'static str, String)> {
    let kind = match path.extension()?.to_str()?.to_lowercase().as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "gif" => "image/gif",
        _ => return None,
    };
    Some((kind, BASE64_STANDARD.encode(std::fs::read(path).ok()?)))
}

fn wire_message(message: &Message) -> Value {
    let mut wire = json!({ "role": message.role, "content": message.content });
    let images: Vec<Value> = message.images.iter().filter_map(|path| data_url(path)).map(|url| {
        json!({ "type": "image_url", "image_url": { "url": url } })
    }).collect();
    if !images.is_empty() {
        let text = json!({ "type": "text", "text": message.content });
        wire["content"] = std::iter::once(text).chain(images).collect();
    }
    if message.role == Role::Assistant && !message.tool_calls.is_empty() {
        let calls = message.tool_calls.iter().map(|call| {
            // Servers parse this again to fill the chat template, so text
            // that is not valid JSON must not be sent back as it is.
            let valid = serde_json::from_str::<Value>(&call.arguments).is_ok_and(|v| v.is_object());
            let arguments = if valid { call.arguments.as_str() } else { "{}" };
            json!({ "id": call.id, "type": "function", "function": { "name": call.name, "arguments": arguments } })
        });
        wire["tool_calls"] = calls.collect();
    }
    if let Some(id) = &message.tool_call_id {
        wire["tool_call_id"] = json!(id);
    }
    wire
}

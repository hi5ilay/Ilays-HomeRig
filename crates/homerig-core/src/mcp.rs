//! A small client for MCP servers that run as a local program.

use std::process::Stdio;
use std::time::Duration;

use async_trait::async_trait;
use serde_json::{json, Value};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::Mutex;

use crate::error::{Error, Result};
use crate::settings::McpServer;
use crate::types::ToolSpec;

const START_TIMEOUT: Duration = Duration::from_secs(60);
const CALL_TIMEOUT: Duration = Duration::from_secs(300);
const PROTOCOL_VERSION: &str = "2025-06-18";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExternalOutput {
    pub text: String,
    pub is_error: bool,
}

/// Tools that come from outside HomeRig.
#[async_trait]
pub trait ExternalTools: Send + Sync {
    fn specs(&self) -> &[ToolSpec];
    async fn call(&self, name: &str, arguments: &Value) -> Result<ExternalOutput>;
    /// Called when the tools are no longer needed.
    async fn close(&self) {}
}

type Reader = Box<dyn AsyncBufRead + Send + Unpin>;
type Writer = Box<dyn AsyncWrite + Send + Unpin>;

struct Channel {
    reader: Reader,
    writer: Writer,
    next_id: u64,
    /// Kept between reads, so a call that was given up on loses nothing.
    line: Vec<u8>,
}

pub struct McpClient {
    name: String,
    prefix: String,
    tools: Vec<ToolSpec>,
    channel: Mutex<Channel>,
    _process: Option<Child>,
}

impl McpClient {
    pub async fn start(server: &McpServer) -> Result<Self> {
        let mut process = spawn(server).map_err(|e| Error::io(format!("Could not start the MCP server {}", server.name), e))?;
        let (Some(output), Some(input)) = (process.stdout.take(), process.stdin.take()) else {
            return Err(Error::tool(format!("The MCP server {} has no input or output", server.name)));
        };
        let reader: Reader = Box::new(BufReader::new(output));
        let client = tokio::time::timeout(START_TIMEOUT, Self::connect(&server.name, reader, Box::new(input))).await;
        let client = client.map_err(|_| Error::tool(format!("The MCP server {} did not start in time", server.name)))??;
        Ok(Self { _process: Some(process), ..client })
    }

    async fn connect(name: &str, reader: Reader, writer: Writer) -> Result<Self> {
        let mut channel = Channel { reader, writer, next_id: 1, line: Vec::new() };
        let hello = json!({
            "protocolVersion": PROTOCOL_VERSION,
            "capabilities": {},
            "clientInfo": { "name": "homerig", "version": env!("CARGO_PKG_VERSION") },
        });
        channel.request("initialize", hello).await?;
        channel.send(&json!({ "jsonrpc": "2.0", "method": "notifications/initialized" })).await?;
        let prefix = format!("mcp__{}__", safe_name(name));
        let mut tools = Vec::new();
        let mut cursor = Value::Null;
        loop {
            let params = if cursor.is_null() { json!({}) } else { json!({ "cursor": cursor }) };
            let page = channel.request("tools/list", params).await?;
            tools.extend(page["tools"].as_array().into_iter().flatten().filter_map(|tool| describe(&prefix, tool)));
            cursor = page["nextCursor"].clone();
            if cursor.is_null() {
                break;
            }
        }
        Ok(Self { name: name.into(), prefix, tools, channel: Mutex::new(channel), _process: None })
    }
}

#[async_trait]
impl ExternalTools for McpClient {
    fn specs(&self) -> &[ToolSpec] {
        &self.tools
    }

    async fn call(&self, name: &str, arguments: &Value) -> Result<ExternalOutput> {
        let tool = name.strip_prefix(&self.prefix).ok_or_else(|| Error::tool(format!("There is no tool called {name}")))?;
        let mut channel = self.channel.lock().await;
        let request = channel.request("tools/call", json!({ "name": tool, "arguments": arguments }));
        let result = tokio::time::timeout(CALL_TIMEOUT, request).await;
        let result = result.map_err(|_| Error::tool(format!("The MCP server {} took too long", self.name)))??;
        let parts = result["content"].as_array().into_iter().flatten();
        let text = parts.map(|part| match part["text"].as_str() {
            Some(text) => text.to_string(),
            None => format!("[{} content is not supported]", part["type"].as_str().unwrap_or("unknown")),
        });
        Ok(ExternalOutput { text: text.collect::<Vec<_>>().join("\n"), is_error: result["isError"] == true })
    }
}

impl Channel {
    async fn send(&mut self, message: &Value) -> Result<()> {
        let fail = |e| Error::io("Could not write to the MCP server", e);
        self.writer.write_all(format!("{message}\n").as_bytes()).await.map_err(fail)?;
        self.writer.flush().await.map_err(fail)
    }

    async fn receive(&mut self) -> Result<Value> {
        loop {
            let read = self.reader.read_until(b'\n', &mut self.line).await;
            read.map_err(|e| Error::io("Could not read from the MCP server", e))?;
            let line = std::mem::take(&mut self.line);
            if line.is_empty() {
                return Err(Error::tool("The MCP server closed"));
            }
            // Some servers print log lines here; those are not messages.
            if let Ok(message) = serde_json::from_slice::<Value>(&line) {
                return Ok(message);
            }
        }
    }

    async fn request(&mut self, method: &str, params: Value) -> Result<Value> {
        let id = self.next_id;
        self.next_id += 1;
        self.send(&json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params })).await?;
        loop {
            let message = self.receive().await?;
            if message.get("method").is_some() {
                self.answer(&message).await?;
            } else if message["id"] == id {
                return match message.get("error") {
                    Some(error) => Err(Error::tool(error["message"].as_str().unwrap_or("The MCP server failed"))),
                    None => Ok(message["result"].clone()),
                };
            }
        }
    }

    /// Answers a request from the server. Only `ping` is supported.
    async fn answer(&mut self, message: &Value) -> Result<()> {
        let Some(id) = message.get("id") else { return Ok(()) };
        let answer = if message["method"] == "ping" {
            json!({ "jsonrpc": "2.0", "id": id, "result": {} })
        } else {
            json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32601, "message": "Not supported" } })
        };
        self.send(&answer).await
    }
}

fn spawn(server: &McpServer) -> std::io::Result<Child> {
    let start = |program: &str| {
        let mut command = Command::new(program);
        command.args(&server.args).envs(&server.env).kill_on_drop(true);
        command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
        #[cfg(windows)]
        command.creation_flags(0x0800_0000);
        command.spawn()
    };
    match start(&server.command) {
        // On Windows, tools such as npx are scripts that need their ending.
        Err(e) if cfg!(windows) && e.kind() == std::io::ErrorKind::NotFound => start(&format!("{}.cmd", server.command)),
        other => other,
    }
}

fn safe_name(name: &str) -> String {
    name.chars().map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '_' }).collect()
}

fn describe(prefix: &str, tool: &Value) -> Option<ToolSpec> {
    let parameters = Some(&tool["inputSchema"]).filter(|s| s.is_object()).cloned();
    Some(ToolSpec {
        name: format!("{prefix}{}", tool["name"].as_str()?),
        description: tool["description"].as_str().unwrap_or_default().chars().take(600).collect(),
        parameters: parameters.unwrap_or_else(|| json!({ "type": "object", "properties": {} })),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn fake_server(stream: tokio::io::DuplexStream) {
        let (read, mut write) = tokio::io::split(stream);
        let mut lines = BufReader::new(read).lines();
        write.write_all(b"starting up\n").await.unwrap();
        while let Ok(Some(line)) = lines.next_line().await {
            let message: Value = serde_json::from_str(&line).unwrap();
            let result = match message["method"].as_str() {
                Some("initialize") => json!({ "protocolVersion": PROTOCOL_VERSION }),
                Some("tools/list") => json!({ "tools": [{ "name": "echo", "description": "Echo" }] }),
                Some("tools/call") => {
                    write.write_all(b"{\"jsonrpc\":\"2.0\",\"id\":99,\"method\":\"ping\"}\n").await.unwrap();
                    json!({ "content": [{ "type": "text", "text": message["params"]["arguments"]["say"] }] })
                }
                _ => continue,
            };
            let answer = json!({ "jsonrpc": "2.0", "id": message["id"], "result": result });
            write.write_all(format!("{answer}\n").as_bytes()).await.unwrap();
        }
    }

    #[tokio::test]
    async fn lists_and_calls_tools() {
        let (ours, theirs) = tokio::io::duplex(4096);
        tokio::spawn(fake_server(theirs));
        let (read, write) = tokio::io::split(ours);
        let client = McpClient::connect("My Docs", Box::new(BufReader::new(read)), Box::new(write)).await.unwrap();
        assert_eq!(client.specs()[0].name, "mcp__my_docs__echo");
        for word in ["hi", "again"] {
            let output = client.call("mcp__my_docs__echo", &json!({ "say": word })).await.unwrap();
            assert_eq!(output, ExternalOutput { text: word.into(), is_error: false });
        }
    }
}

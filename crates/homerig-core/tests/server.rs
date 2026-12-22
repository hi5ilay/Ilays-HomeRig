//! Talks to a small local server that behaves like a model server.

use std::sync::{Arc, Mutex};

use homerig_core::provider::{ChatRequest, HttpProvider, Provider};
use homerig_core::types::{Message, ToolSpec};
use homerig_core::Error;
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_util::sync::CancellationToken;

const KEY: &str = "test-key";
type Requests = Arc<Mutex<Vec<String>>>;

async fn read_request(stream: &mut TcpStream) -> String {
    let mut bytes = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        let read = stream.read(&mut chunk).await.unwrap();
        bytes.extend_from_slice(&chunk[..read]);
        let text = String::from_utf8_lossy(&bytes).into_owned();
        if let Some((head, body)) = text.split_once("\r\n\r\n") {
            let length = head.lines().find_map(|l| l.to_lowercase().strip_prefix("content-length:").map(|n| n.trim().parse::<usize>().unwrap()));
            if body.len() >= length.unwrap_or(0) {
                return text;
            }
        }
        if read == 0 {
            return text;
        }
    }
}

fn answer(request: &str) -> (u16, String) {
    if !request.to_lowercase().contains(&format!("authorization: bearer {KEY}")) {
        return (401, json!({ "error": { "message": "missing or wrong API key" } }).to_string());
    }
    let path = request.split_whitespace().nth(1).unwrap();
    match path {
        "/api/models" => (200, json!({ "models": [{ "id": "one", "display_name": "Model One", "current": true }, { "id": "two", "current": false }] }).to_string()),
        "/api/models/load" => (200, "{}".into()),
        "/metrics" => (200, json!({ "live": { "state": "idle" }, "engine": { "model": "one" } }).to_string()),
        "/health" => (200, json!({ "max_context": 32768 }).to_string()),
        "/v1/chat/completions" => {
            let first = json!({ "choices": [{ "delta": { "reasoning_content": "hm" } }] });
            let second = json!({ "choices": [{ "delta": { "tool_calls": [{ "index": 0, "id": "a", "function": { "name": "look", "arguments": "{}" } }] }, "finish_reason": "tool_calls" }] });
            (200, format!("data: {first}\n\ndata: {second}\n\ndata: [DONE]\n\n"))
        }
        _ => (404, "{}".into()),
    }
}

async fn start() -> (String, Requests) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    let requests = Requests::default();
    let log = requests.clone();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let request = read_request(&mut stream).await;
            let (status, body) = answer(&request);
            log.lock().unwrap().push(request);
            let head = format!("HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
            stream.write_all(format!("{head}{body}").as_bytes()).await.unwrap();
        }
    });
    (address, requests)
}

#[tokio::test]
async fn lists_and_switches_models() {
    let (address, requests) = start().await;
    let server = HttpProvider::new(&address, Some(KEY.into())).unwrap();
    let models = server.models().await.unwrap();
    assert_eq!((models[0].label.as_str(), models[0].loaded), ("Model One", Some(true)));
    assert_eq!(server.context_tokens("one").await, Some(32768));
    server.ensure_loaded("one").await.unwrap();
    assert!(!requests.lock().unwrap().iter().any(|r| r.contains("/api/models/load")));
    server.ensure_loaded("two").await.unwrap();
    assert!(requests.lock().unwrap().last().unwrap().ends_with(r#"{"model":"two"}"#));
}

#[tokio::test]
async fn reads_engine_stats_and_reports_a_missing_key() {
    let (address, _) = start().await;
    let stats = HttpProvider::new(&address, Some(KEY.into())).unwrap().engine_stats().await.unwrap().unwrap();
    assert_eq!((stats.state.as_str(), stats.model.as_deref()), ("idle", Some("one")));
    let error = HttpProvider::new(&address, None).unwrap().engine_stats().await.unwrap_err();
    assert!(matches!(error, Error::Server { status: 401, .. }));
}

#[tokio::test]
async fn streams_a_reply_with_a_tool_call() {
    let (address, _) = start().await;
    let server = HttpProvider::new(&format!("{address}/v1/"), Some(KEY.into())).unwrap();
    let tools = [ToolSpec { name: "look".into(), description: String::new(), parameters: json!({ "type": "object" }) }];
    let messages = [Message::user("hi")];
    let request = ChatRequest { model: "one", messages: &messages, tools: &tools, options: &Default::default() };
    let mut updates = 0;
    let reply = server.chat(request, &mut |_| updates += 1, &CancellationToken::new()).await.unwrap();
    assert_eq!((reply.reasoning.as_str(), reply.tool_calls[0].name.as_str()), ("hm", "look"));
    assert!(updates > 0);
}

#[tokio::test]
async fn explains_a_missing_key_and_a_missing_server() {
    let (address, _) = start().await;
    let error = HttpProvider::new(&address, None).unwrap().models().await.unwrap_err();
    assert!(matches!(&error, Error::Server { status: 401, message } if message.contains("API key")));
    let nobody = HttpProvider::new("http://127.0.0.1:9", None).unwrap().models().await.unwrap_err();
    assert!(nobody.to_string().contains("Is the server running?"));
    assert!(HttpProvider::new("not an address", None).is_err());
}

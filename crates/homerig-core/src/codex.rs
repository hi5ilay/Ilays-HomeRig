//! Runs chats through the user's own Codex app, over the interface OpenAI
//! offers for this. Signing in stays inside Codex: HomeRig never sees the
//! account's password or tokens.

use std::collections::HashMap;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use serde::Serialize;
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::{mpsc, oneshot};

use crate::error::{Error, Result};
use crate::provider::ModelInfo;

const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);
const GONE: &str = "Codex stopped. Send the message again to restart it.";

/// Something Codex says about one of its chats.
#[derive(Debug)]
pub enum Incoming {
    Note { method: String, params: Value },
    /// Codex waits until this is answered.
    Ask { id: Value, method: String, params: Value },
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Limit {
    pub used_percent: f64,
    pub window_minutes: Option<u64>,
    pub resets_at_ms: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Account {
    pub signed_in: bool,
    pub plan: Option<String>,
    pub limits: Vec<Limit>,
}

type Answers = Arc<Mutex<HashMap<u64, oneshot::Sender<Result<Value>>>>>;
type Threads = Arc<Mutex<HashMap<String, mpsc::UnboundedSender<Incoming>>>>;

pub struct Codex {
    input: Arc<tokio::sync::Mutex<ChildStdin>>,
    answers: Answers,
    threads: Threads,
    next_id: AtomicU64,
    process: Mutex<Child>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Finds a program the way a terminal would, including `.cmd` files.
pub fn find_program(name: &str) -> Option<PathBuf> {
    let endings: &[&str] = if cfg!(windows) { &[".exe", ".cmd"] } else { &[""] };
    let folders: Vec<PathBuf> = std::env::split_paths(&std::env::var_os("PATH")?).collect();
    folders.iter().flat_map(|folder| endings.iter().map(move |end| folder.join(format!("{name}{end}")))).find(|path| path.is_file())
}

impl Codex {
    pub async fn start() -> Result<Self> {
        let program = find_program("codex").ok_or_else(|| Error::tool("Codex is not installed. Install it with: npm install -g @openai/codex"))?;
        let mut command = Command::new(program);
        command.arg("app-server").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).kill_on_drop(true);
        #[cfg(windows)]
        command.creation_flags(0x0800_0000);
        Self::connect(command).await
    }

    async fn connect(mut command: Command) -> Result<Self> {
        let mut process = command.spawn().map_err(|e| Error::io("Could not start Codex", e))?;
        let (Some(input), Some(output)) = (process.stdin.take(), process.stdout.take()) else { return Err(Error::tool(GONE)) };
        let (answers, threads) = (Answers::default(), Threads::default());
        let input = Arc::new(tokio::sync::Mutex::new(input));
        tokio::spawn(listen(output, input.clone(), answers.clone(), threads.clone()));
        let codex = Self { input, answers, threads, next_id: AtomicU64::new(1), process: Mutex::new(process) };
        let hello = json!({ "clientInfo": { "name": "homerig", "title": "Ilay's HomeRig", "version": env!("CARGO_PKG_VERSION") } });
        codex.request("initialize", hello).await?;
        write(&codex.input, &json!({ "method": "initialized" })).await?;
        Ok(codex)
    }

    pub fn is_running(&self) -> bool {
        matches!(lock(&self.process).try_wait(), Ok(None))
    }

    pub async fn request(&self, method: &str, params: Value) -> Result<Value> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (send, answer) = oneshot::channel();
        lock(&self.answers).insert(id, send);
        write(&self.input, &json!({ "id": id, "method": method, "params": params })).await?;
        let answer = tokio::time::timeout(REQUEST_TIMEOUT, answer).await;
        lock(&self.answers).remove(&id);
        answer.map_err(|_| Error::tool("Codex took too long to answer."))?.map_err(|_| Error::tool(GONE))?
    }

    pub async fn answer(&self, id: &Value, result: Value) -> Result<()> {
        write(&self.input, &json!({ "id": id, "result": result })).await
    }

    /// Everything Codex says about `thread` from now on.
    pub fn follow(&self, thread: &str) -> mpsc::UnboundedReceiver<Incoming> {
        let (send, receive) = mpsc::unbounded_channel();
        lock(&self.threads).insert(thread.to_string(), send);
        receive
    }

    pub fn unfollow(&self, thread: &str) {
        lock(&self.threads).remove(thread);
    }

    pub async fn models(&self) -> Result<Vec<ModelInfo>> {
        let list = self.request("model/list", json!({ "limit": 100 })).await?;
        let shown = list["data"].as_array().into_iter().flatten().filter(|m| m["hidden"] != true);
        Ok(shown.filter_map(|m| {
            let id = m["model"].as_str()?.to_string();
            Some(ModelInfo { label: m["displayName"].as_str().unwrap_or(&id).to_string(), id, loaded: None, context_tokens: None })
        }).collect())
    }

    pub async fn account(&self) -> Result<Account> {
        let account = self.request("account/read", json!({ "refreshToken": false })).await?;
        let account = &account["account"];
        if account.is_null() {
            return Ok(Account::default());
        }
        // Accounts that use an API key have no limits to show.
        let limits = self.request("account/rateLimits/read", Value::Null).await.unwrap_or_default();
        let windows = ["primary", "secondary"].map(|key| limits["rateLimits"][key].clone());
        Ok(Account {
            signed_in: true,
            plan: account["planType"].as_str().map(String::from),
            limits: windows.iter().filter_map(limit).collect(),
        })
    }

    /// The address where the user signs in, on OpenAI's own page.
    pub async fn sign_in(&self) -> Result<String> {
        let started = self.request("account/login/start", json!({ "type": "chatgpt" })).await?;
        started["authUrl"].as_str().map(String::from).ok_or_else(|| Error::tool("Codex gave no sign-in page."))
    }
}

fn limit(window: &Value) -> Option<Limit> {
    Some(Limit {
        used_percent: window["usedPercent"].as_f64()?,
        window_minutes: window["windowDurationMins"].as_u64(),
        resets_at_ms: window["resetsAt"].as_u64().map(|seconds| seconds * 1000),
    })
}

async fn write(input: &tokio::sync::Mutex<ChildStdin>, message: &Value) -> Result<()> {
    let line = format!("{message}\n");
    let mut input = input.lock().await;
    input.write_all(line.as_bytes()).await.map_err(|e| Error::io(GONE, e))?;
    input.flush().await.map_err(|e| Error::io(GONE, e))
}

async fn listen(output: ChildStdout, input: Arc<tokio::sync::Mutex<ChildStdin>>, answers: Answers, threads: Threads) {
    let mut lines = BufReader::new(output).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        let Ok(message) = serde_json::from_str::<Value>(&line) else { continue };
        let Some(method) = message["method"].as_str().map(String::from) else {
            let waiting = message["id"].as_u64().and_then(|id| lock(&answers).remove(&id));
            if let Some(waiting) = waiting {
                let result = match message.get("error") {
                    Some(error) => Err(Error::tool(format!("Codex: {}", crate::reply::error_text(error)))),
                    None => Ok(message["result"].clone()),
                };
                // The one who asked may have given up in the meantime.
                let _ = waiting.send(result);
            }
            continue;
        };
        let params = message["params"].clone();
        let thread = params["threadId"].as_str().and_then(|id| lock(&threads).get(id).cloned());
        let id = message.get("id").cloned();
        let incoming = match id.clone() {
            Some(id) => Incoming::Ask { id, method, params },
            None => Incoming::Note { method, params },
        };
        let delivered = thread.is_some_and(|t| t.send(incoming).is_ok());
        if let (false, Some(id)) = (delivered, id) {
            // Nobody can answer this, and Codex would wait for ever.
            let refusal = json!({ "id": id, "error": { "code": -32601, "message": "Not supported by HomeRig" } });
            if write(&input, &refusal).await.is_err() {
                break;
            }
        }
    }
    lock(&answers).clear();
    lock(&threads).clear();
}

/// What a file was before Codex changed it, worked out from the result and
/// the patch. `None` if the patch does not fit.
pub fn before_patch(after: &str, patch: &str) -> Option<String> {
    let lines: Vec<&str> = after.split_inclusive('\n').collect();
    let (mut before, mut at) = (String::new(), 0);
    let mut hunk = patch.lines().skip_while(|l| !l.starts_with("@@")).peekable();
    while let Some(head) = hunk.next() {
        let start: usize = head.split('+').nth(1)?.split([',', ' ']).next()?.parse().ok()?;
        let start = start.saturating_sub(1).max(at);
        before.extend(lines.get(at..start)?.iter().copied());
        at = start;
        while let Some(line) = hunk.next_if(|l| !l.starts_with("@@")) {
            let (kind, text) = line.split_at_checked(1).unwrap_or((" ", ""));
            match kind {
                "-" => before += &format!("{text}\n"),
                "+" | " " => {
                    let real = lines.get(at)?;
                    if real.trim_end_matches(['\r', '\n']) != text.trim_end_matches('\r') {
                        return None;
                    }
                    if kind == " " {
                        before += real;
                    }
                    at += 1;
                }
                _ => {}
            }
        }
    }
    before.extend(lines.get(at..)?.iter().copied());
    Some(before)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn works_out_what_a_file_was_before() {
        let after = "a\nB\nc\nd\nnew\ne\n";
        let patch = "@@ -1,3 +1,3 @@\n a\n-b\n+B\n c\n@@ -4,2 +4,3 @@\n d\n+new\n e\n";
        assert_eq!(before_patch(after, patch).as_deref(), Some("a\nb\nc\nd\ne\n"));
        assert_eq!(before_patch("other\n", patch), None);
    }

    /// Talks to the real app. Reads the account's state and nothing else.
    #[tokio::test]
    #[ignore = "needs Codex to be installed"]
    async fn talks_to_the_installed_app() {
        let codex = Codex::start().await.unwrap();
        println!("signed in: {}, models: {}", codex.account().await.unwrap().signed_in, codex.models().await.unwrap().len());
        assert!(codex.is_running());
    }
}

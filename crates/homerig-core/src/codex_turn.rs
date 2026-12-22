//! One turn of a chat that Codex works on, told as HomeRig's own events.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use crate::agent::{ApprovalRequest, Decision, Event, Observer};
use crate::codex::{before_patch, Codex, Incoming};
use crate::context;
use crate::error::{Error, Result};
use crate::permission::Mode;
use crate::session::{now_ms, RecordedChange, Session, SessionStore};
use crate::tools::files::FileChange;
use crate::tools::{shorten, PlanItem, PlanStatus};
use crate::types::{Message, ModelOptions, ToolCall, Usage};
use crate::usage::{self, UsageEntry};
use crate::workspace::{without_verbatim, Workspace};

const CARRIED_CHARS: usize = 40_000;

pub struct CodexTurn<'a> {
    pub codex: &'a Codex,
    pub observer: Arc<dyn Observer>,
    pub store: &'a SessionStore,
    pub home: &'a Path,
    pub model: &'a str,
    pub mode: Mode,
    pub options: &'a ModelOptions,
}

#[derive(Default)]
struct Progress {
    text: String,
    reasoning: String,
    /// The latest state of each piece of work, for the questions about it.
    items: HashMap<String, Value>,
    problem: Option<String>,
}

impl CodexTurn<'_> {
    pub async fn run(&self, session: &mut Session, text: &str, images: Vec<std::path::PathBuf>, cancel: &CancellationToken) -> Result<()> {
        let earlier = (!session.messages.is_empty() && session.codex_thread.is_none())
            .then(|| context::transcript(session, session.messages.len(), CARRIED_CHARS));
        session.begin_turn(text, images);
        self.save(session);
        let result = self.work(session, earlier, cancel).await;
        if let Some(thread) = &session.codex_thread {
            self.codex.unfollow(thread);
        }
        self.save(session);
        result
    }

    async fn work(&self, session: &mut Session, earlier: Option<String>, cancel: &CancellationToken) -> Result<()> {
        let workspace = Workspace::open(&session.workspace)?;
        let folder = without_verbatim(workspace.root());
        let thread = self.open_thread(session, &folder).await?;
        let mut incoming = self.codex.follow(&thread);
        let message = session.messages.last().ok_or_else(|| Error::tool("There is no message to send."))?;
        let parts = [earlier.map(|t| format!("[Earlier in this chat, with another model]\n{t}")), message.note.clone(), Some(message.content.clone())];
        let text = parts.into_iter().flatten().collect::<Vec<_>>().join("\n\n");
        let images = message.images.iter().map(|path| json!({ "type": "localImage", "path": path }));
        let input: Vec<Value> = std::iter::once(json!({ "type": "text", "text": text, "text_elements": [] })).chain(images).collect();
        let mut params = json!({
            "threadId": thread, "input": input, "model": self.model, "summary": "auto",
            "approvalPolicy": self.approval_policy(), "sandboxPolicy": self.sandbox(&folder),
        });
        if let Some(effort) = &self.options.effort {
            params["effort"] = json!(effort);
        }
        let started = self.codex.request("turn/start", params).await?;
        let turn = started["turn"]["id"].clone();
        let mut progress = Progress::default();
        loop {
            let next = tokio::select! {
                biased;
                _ = cancel.cancelled() => {
                    self.codex.request("turn/interrupt", json!({ "threadId": thread, "turnId": turn })).await?;
                    self.keep_partial(session, &mut progress);
                    return Err(Error::Cancelled);
                }
                next = incoming.recv() => next.ok_or_else(|| Error::tool("Codex stopped in the middle of its work."))?,
            };
            match next {
                Incoming::Ask { id, method, params } => {
                    let answer = tokio::select! {
                        biased;
                        _ = cancel.cancelled() => continue,
                        answer = self.answer(&method, &params, &progress, &workspace) => answer,
                    };
                    self.codex.answer(&id, answer).await?;
                }
                Incoming::Note { method, params } => {
                    if method == "turn/completed" {
                        self.keep_partial(session, &mut progress);
                        let error = params["turn"]["error"]["message"].as_str().map(String::from).or(progress.problem);
                        return if params["turn"]["status"] == "failed" { Err(Error::tool(error.unwrap_or_else(|| "Codex could not finish.".into()))) } else { Ok(()) };
                    }
                    self.note(session, &mut progress, &workspace, &method, &params);
                }
            }
        }
    }

    async fn open_thread(&self, session: &mut Session, folder: &Path) -> Result<String> {
        let sandbox = match self.mode {
            Mode::Plan => "read-only",
            Mode::Ask | Mode::AutoEdit => "workspace-write",
            Mode::Full => "danger-full-access",
        };
        let mut params = json!({ "cwd": folder, "model": self.model, "approvalPolicy": self.approval_policy(), "sandbox": sandbox });
        if let Some(thread) = &session.codex_thread {
            params["threadId"] = json!(thread);
            self.codex.request("thread/resume", params).await?;
            return Ok(thread.clone());
        }
        let started = self.codex.request("thread/start", params).await?;
        let thread = started["thread"]["id"].as_str().ok_or_else(|| Error::tool("Codex did not open a chat."))?.to_string();
        session.codex_thread = Some(thread.clone());
        Ok(thread)
    }

    fn approval_policy(&self) -> &'static str {
        if matches!(self.mode, Mode::Plan | Mode::Full) { "never" } else { "untrusted" }
    }

    fn sandbox(&self, folder: &Path) -> Value {
        match self.mode {
            Mode::Plan => json!({ "type": "readOnly", "networkAccess": false }),
            Mode::Full => json!({ "type": "dangerFullAccess" }),
            Mode::Ask | Mode::AutoEdit => json!({
                "type": "workspaceWrite", "writableRoots": [folder], "networkAccess": true,
                "excludeTmpdirEnvVar": false, "excludeSlashTmp": false,
            }),
        }
    }

    async fn answer(&self, method: &str, params: &Value, progress: &Progress, workspace: &Workspace) -> Value {
        let item = params["itemId"].as_str().unwrap_or_default();
        let known = progress.items.get(item);
        let reason = params["reason"].as_str().map(String::from);
        let request = |kind, subject: String, detail| ApprovalRequest {
            call_id: format!("{item}{}", params["approvalId"].as_str().unwrap_or_default()),
            kind, subject, detail, warning: None, options: Vec::new(),
        };
        let request = match method {
            "item/commandExecution/requestApproval" => {
                let command = params["command"].as_str().or_else(|| known?["command"].as_str());
                let host = params["networkApprovalContext"]["host"].as_str().map(|host| format!("Connect to {host}"));
                request("command", host.or(command.map(String::from)).or(reason.clone()).unwrap_or_else(|| "Codex wants to go on".into()), reason)
            }
            "item/fileChange/requestApproval" if self.mode == Mode::AutoEdit => return json!({ "decision": "accept" }),
            "item/fileChange/requestApproval" => {
                let changes: Vec<&Value> = known.and_then(|i| i["changes"].as_array()).into_iter().flatten().collect();
                let names: Vec<String> = changes.iter().map(|c| shown(workspace, c)).collect();
                let diff: Vec<&str> = changes.iter().filter_map(|c| c["diff"].as_str()).collect();
                request("edit", names.join(", "), Some(diff.join("\n")))
            }
            "item/tool/requestUserInput" => return self.questions(item, params).await,
            _ => return json!({ "decision": "decline" }),
        };
        let decision = match self.observer.approve(request).await {
            Decision::Once | Decision::Answer(_) => "accept",
            Decision::ForThisChat => "acceptForSession",
            Decision::No => "decline",
        };
        json!({ "decision": decision })
    }

    async fn questions(&self, item: &str, params: &Value) -> Value {
        let mut answers = serde_json::Map::new();
        for question in params["questions"].as_array().into_iter().flatten() {
            let id = question["id"].as_str().unwrap_or_default();
            let options = question["options"].as_array().into_iter().flatten().filter_map(|o| Some(o["label"].as_str()?.to_string()));
            let request = ApprovalRequest {
                call_id: format!("{item}{id}"),
                kind: "question",
                subject: question["question"].as_str().unwrap_or_default().into(),
                detail: None, warning: None, options: options.collect(),
            };
            if let Decision::Answer(answer) = self.observer.approve(request).await {
                answers.insert(id.into(), json!({ "answers": [answer] }));
            }
        }
        json!({ "answers": answers })
    }

    fn note(&self, session: &mut Session, progress: &mut Progress, workspace: &Workspace, method: &str, params: &Value) {
        let delta = params["delta"].as_str().unwrap_or_default();
        match method {
            "item/agentMessage/delta" => {
                progress.text += delta;
                self.show(progress);
            }
            "item/reasoning/summaryTextDelta" => {
                progress.reasoning += delta;
                self.show(progress);
            }
            "item/reasoning/summaryPartAdded" if !progress.reasoning.is_empty() => progress.reasoning += "\n\n",
            "item/started" => self.started(progress, workspace, &params["item"]),
            "item/completed" => self.completed(session, progress, workspace, &params["item"]),
            "turn/plan/updated" => {
                session.plan = plan(&params["plan"]);
                self.observer.event(Event::Plan { steps: session.plan.clone() });
            }
            "thread/tokenUsage/updated" => self.count(session, &params["tokenUsage"]),
            "error" if params["willRetry"] != true => progress.problem = params["error"]["message"].as_str().map(String::from),
            _ => {}
        }
    }

    fn show(&self, progress: &Progress) {
        self.observer.event(Event::Reply { content: progress.text.clone(), reasoning: progress.reasoning.clone() });
    }

    fn started(&self, progress: &mut Progress, workspace: &Workspace, item: &Value) {
        progress.items.insert(item["id"].as_str().unwrap_or_default().into(), item.clone());
        for (call, summary) in calls(workspace, item) {
            self.observer.event(Event::ToolStart { id: call.id, name: call.name, summary });
        }
    }

    fn completed(&self, session: &mut Session, progress: &mut Progress, workspace: &Workspace, item: &Value) {
        match item["type"].as_str().unwrap_or_default() {
            "agentMessage" => {
                progress.text = item["text"].as_str().unwrap_or_default().into();
                self.keep_partial(session, progress);
            }
            "reasoning" => self.keep_partial(session, progress),
            _ => {
                for (index, (call, summary)) in calls(workspace, item).into_iter().enumerate() {
                    if !progress.items.contains_key(item["id"].as_str().unwrap_or_default()) {
                        self.observer.event(Event::ToolStart { id: call.id.clone(), name: call.name.clone(), summary });
                    }
                    self.finish_call(session, workspace, item, index, call);
                }
            }
        }
        self.save(session);
    }

    fn finish_call(&self, session: &mut Session, workspace: &Workspace, item: &Value, index: usize, call: ToolCall) {
        let is_error = matches!(item["status"].as_str(), Some("failed" | "declined"));
        let result = item["error"]["message"].as_str().map(String::from).or_else(|| item["result"].is_object().then(|| texts(&item["result"]["content"])));
        let output = match item["aggregatedOutput"].as_str() {
            Some(output) => output.to_string(),
            None => result.unwrap_or_else(|| if is_error { "This was not done.".into() } else { "Done".into() }),
        };
        let output = shorten(&output);
        let patch = item["changes"][index]["diff"].as_str();
        let change = (!is_error && item["type"] == "fileChange").then(|| file_change(workspace, &item["changes"][index])).flatten();
        self.observer.event(Event::ToolEnd {
            id: call.id.clone(),
            output: output.clone(),
            is_error,
            path: patch.map(|_| shown(workspace, &item["changes"][index])),
            diff: change.as_ref().map(FileChange::diff).or_else(|| patch.map(String::from)),
        });
        if let Some(change) = change {
            session.changes.push(RecordedChange { turn: session.turn, call_id: call.id.clone(), change });
        }
        let id = call.id.clone();
        session.messages.push(Message { tool_calls: vec![call], ..Message::assistant("") });
        session.messages.push(Message::tool_result(&id, output, is_error));
    }

    /// Saves the text and thoughts that have arrived and starts afresh.
    fn keep_partial(&self, session: &mut Session, progress: &mut Progress) {
        let (content, reasoning) = (std::mem::take(&mut progress.text), std::mem::take(&mut progress.reasoning));
        if content.trim().is_empty() && reasoning.trim().is_empty() {
            return;
        }
        self.observer.event(Event::ReplyDone { content: content.clone(), reasoning: reasoning.clone() });
        session.messages.push(Message { reasoning, ..Message::assistant(content) });
    }

    fn count(&self, session: &mut Session, usage: &Value) {
        let last = |key: &str| usage["last"][key].as_u64().unwrap_or(0);
        session.usage = Usage { prompt_tokens: last("inputTokens"), completion_tokens: last("outputTokens"), cached_tokens: Some(last("cachedInputTokens")) };
        let entry = UsageEntry {
            at_ms: now_ms(), model: self.model.into(), prompt_tokens: last("inputTokens"), cached_tokens: last("cachedInputTokens"),
            output_tokens: last("outputTokens"), tokens_per_second: None,
        };
        if let Err(error) = usage::record(self.home, &entry) {
            self.observer.event(Event::Notice { text: error.to_string() });
        }
        if let Some(limit) = usage["modelContextWindow"].as_u64() {
            self.observer.event(Event::Context { used: last("totalTokens"), limit, tokens_per_second: None, cached_tokens: Some(last("cachedInputTokens")) });
        }
    }

    fn save(&self, session: &mut Session) {
        session.updated_ms = now_ms();
        if let Err(error) = self.store.save(session) {
            self.observer.event(Event::Notice { text: format!("This chat could not be saved. {error}") });
        }
    }
}

fn plan(steps: &Value) -> Vec<PlanItem> {
    steps.as_array().into_iter().flatten().filter_map(|step| {
        let status = match step["status"].as_str()? {
            "completed" => PlanStatus::Done,
            "inProgress" => PlanStatus::InProgress,
            _ => PlanStatus::Pending,
        };
        Some(PlanItem { step: step["step"].as_str()?.into(), status })
    }).collect()
}

fn texts(content: &Value) -> String {
    content.as_array().into_iter().flatten().filter_map(|part| part["text"].as_str()).collect::<Vec<_>>().join("\n")
}

/// Codex's work as calls of HomeRig's tools, with a short line for each.
fn calls(workspace: &Workspace, item: &Value) -> Vec<(ToolCall, String)> {
    let id = item["id"].as_str().unwrap_or_default();
    let call = |id: String, name: String, arguments: Value, summary: String| (ToolCall { id, name, arguments: arguments.to_string() }, summary);
    match item["type"].as_str().unwrap_or_default() {
        "commandExecution" => {
            let command = item["command"].as_str().unwrap_or_default();
            vec![call(id.into(), "run_command".into(), json!({ "command": command }), command.into())]
        }
        "fileChange" => item["changes"].as_array().into_iter().flatten().enumerate().map(|(index, change)| {
            let path = shown(workspace, change);
            let name = if change["kind"]["type"] == "add" { "write_file" } else { "edit_file" };
            call(format!("{id}:{index}"), name.into(), json!({ "path": path }), path)
        }).collect(),
        "mcpToolCall" => {
            let name = format!("mcp__{}__{}", item["server"].as_str().unwrap_or_default(), item["tool"].as_str().unwrap_or_default());
            vec![call(id.into(), name, item["arguments"].clone(), String::new())]
        }
        "webSearch" => {
            let query = item["query"].as_str().unwrap_or_default();
            vec![call(id.into(), "web_search".into(), json!({ "query": query }), query.into())]
        }
        _ => Vec::new(),
    }
}

fn shown(workspace: &Workspace, change: &Value) -> String {
    let path = change["path"].as_str().unwrap_or_default();
    workspace.clone().unrestricted().resolve(path).map_or_else(|_| path.into(), |full| workspace.display(&full))
}

/// The change with the whole text before and after, so it can be undone.
fn file_change(workspace: &Workspace, change: &Value) -> Option<FileChange> {
    let path = shown(workspace, change);
    let patch = change["diff"].as_str()?;
    let now = std::fs::read_to_string(workspace.clone().unrestricted().resolve(&path).ok()?).ok();
    let (before, after) = match change["kind"]["type"].as_str()? {
        "add" => (None, Some(now?)),
        "delete" => (Some(patch.to_string()), None),
        // A renamed file is two changes in one, which undo does not know.
        _ if change["kind"]["move_path"].is_string() => return None,
        _ => { let now = now?; (Some(before_patch(&now, patch)?), Some(now)) }
    };
    Some(FileChange { path, before, after })
}

//! The loop: ask the model, run the tools it calls, repeat until it answers.

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use futures_util::future::join_all;
use serde::Serialize;
use tokio_util::sync::CancellationToken;

use crate::context::{self, estimate_tokens};
use crate::error::{Error, Result};
use crate::instructions::{find_skills, system_prompt};
use crate::mcp::ExternalTools;
use crate::permission::{self, Mode, Verdict};
use crate::provider::{ChatRequest, Provider};
use crate::reply::Reply;
use crate::session::{now_ms, RecordedChange, Session, SessionStore};
use crate::settings::{Hook, HookEvent};
use crate::tools::{self, files, shell, Action, PlanItem, ToolContext};
use crate::types::{Message, ModelOptions, ToolCall, ToolSpec, Usage};
use crate::usage::{self, UsageEntry};
use crate::workspace::Workspace;

const FULL_CARD_WAITS: [Duration; 3] = [Duration::from_secs(3), Duration::from_secs(8), Duration::from_secs(15)];
const MAX_STEPS: usize = 80;
const MAX_NESTED_STEPS: usize = 20;
/// How many helpers work at the same time.
const MAX_HELPERS: usize = 4;
const HOOK_TIMEOUT: Duration = Duration::from_secs(120);
/// The same call this many times in a row means the model is stuck.
const REPEAT_WARNING: usize = 3;
const REPEAT_STOP: usize = 5;

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum Event {
    /// The answer so far, sent each time more of it arrives.
    Reply { content: String, reasoning: String },
    /// The answer is complete.
    ReplyDone { content: String, reasoning: String },
    ToolStart { id: String, name: String, summary: String },
    ToolEnd { id: String, output: String, is_error: bool, path: Option<String>, diff: Option<String> },
    Plan { steps: Vec<PlanItem> },
    Context { used: u64, limit: u64, tokens_per_second: Option<f64>, cached_tokens: Option<u64> },
    Notice { text: String },
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ApprovalRequest {
    pub call_id: String,
    pub kind: &'static str,
    /// The command, path or tool name.
    pub subject: String,
    /// The diff or arguments, when there are any.
    pub detail: Option<String>,
    pub warning: Option<String>,
    /// Answers to choose from, when the model asks a question.
    pub options: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    Once,
    ForThisChat,
    No,
    /// What the user said to a question.
    Answer(String),
}

#[async_trait]
pub trait Observer: Send + Sync {
    fn event(&self, event: Event);
    async fn approve(&self, request: ApprovalRequest) -> Decision;
}

pub struct Agent {
    pub provider: Arc<dyn Provider>,
    pub observer: Arc<dyn Observer>,
    pub external: Vec<Arc<dyn ExternalTools>>,
    pub store: SessionStore,
    pub home: Option<PathBuf>,
}

#[derive(Debug, Clone, Default)]
pub struct TurnOptions {
    pub model: String,
    pub mode: Mode,
    pub context_tokens: u64,
    pub options: ModelOptions,
    pub hooks: Vec<Hook>,
    /// Keeps commands inside the project. Full access goes without it.
    pub sandbox: bool,
}

struct Turn<'a> {
    options: &'a TurnOptions,
    cancel: &'a CancellationToken,
    tools: Vec<ToolSpec>,
    context: ToolContext,
    system: String,
    nested: bool,
    /// What helpers that worked side by side have found, by call.
    helpers: HashMap<String, Result<Outcome>>,
}

struct Outcome {
    output: String,
    is_error: bool,
    change: Option<files::FileChange>,
}

impl Outcome {
    fn ok(output: impl Into<String>) -> Self {
        Self { output: output.into(), is_error: false, change: None }
    }

    fn error(output: impl Into<String>) -> Self {
        Self { output: output.into(), is_error: true, change: None }
    }
}

impl Agent {
    /// Runs one turn. The session is left in a state that can be continued,
    /// also when this returns an error.
    pub async fn run_turn(&self, session: &mut Session, text: &str, images: Vec<PathBuf>, options: &TurnOptions, cancel: &CancellationToken) -> Result<()> {
        session.begin_turn(text, images);
        self.finish_turn(session, options, cancel).await
    }

    /// Goes on with a turn that stopped or failed, without a new message.
    pub async fn resume(&self, session: &mut Session, options: &TurnOptions, cancel: &CancellationToken) -> Result<()> {
        session.resume_turn();
        self.finish_turn(session, options, cancel).await
    }

    async fn finish_turn(&self, session: &mut Session, options: &TurnOptions, cancel: &CancellationToken) -> Result<()> {
        self.save(session);
        let result = self.run_steps(session, options, cancel, false).await;
        let reason = if matches!(result, Err(Error::Cancelled)) { "Stopped by the user." } else { "This did not run because of an error." };
        session.close_open_calls(reason);
        self.save(session);
        if result.is_ok() {
            let folder = Workspace::open(&session.workspace)?;
            if let Some(problem) = self.run_hooks(options, HookEvent::AfterTurn, folder.root(), &[], cancel).await? {
                self.observer.event(Event::Notice { text: format!("Your hook failed: {problem}") });
            }
        }
        result
    }

    async fn run_steps(&self, session: &mut Session, options: &TurnOptions, cancel: &CancellationToken, nested: bool) -> Result<()> {
        let mut turn = self.prepare_turn(session, options, cancel, nested)?;
        let steps = if nested { MAX_NESTED_STEPS } else { MAX_STEPS };
        for _ in 0..steps {
            self.make_room(session, &turn).await?;
            let reply = self.ask_shorter(session, &turn).await?;
            if reply.tool_calls.is_empty() {
                if reply.finish_reason.as_deref() == Some("length") {
                    self.notice(&turn, "The model reached its length limit, so the answer may be cut off.");
                }
                return Ok(());
            }
            self.run_helpers(session, &mut turn, &reply.tool_calls).await;
            for call in &reply.tool_calls {
                if cancel.is_cancelled() {
                    return Err(Error::Cancelled);
                }
                self.handle_call(session, &mut turn, call).await?;
            }
        }
        self.notice(&turn, "Paused after many steps.");
        Ok(())
    }

    fn prepare_turn<'a>(&self, session: &Session, options: &'a TurnOptions, cancel: &'a CancellationToken, nested: bool) -> Result<Turn<'a>> {
        let workspace = Workspace::open(&session.workspace)?;
        let workspace = if options.mode == Mode::Full && !nested { workspace.unrestricted() } else { workspace };
        let skills = find_skills(&workspace, self.home.as_deref());
        let external: Vec<ToolSpec> = self.external.iter().filter(|_| !nested).flat_map(|e| e.specs().to_vec()).collect();
        let mode = if nested { Mode::Plan } else { options.mode };
        let system = if nested {
            system_prompt(&workspace, Mode::Ask, &[]) + "\n\nYou are a helper. Only look; you cannot change anything. Answer with your findings, including file paths and line numbers."
        } else {
            system_prompt(&workspace, mode, &skills)
        };
        let context = ToolContext {
            external: external.iter().map(|t| t.name.clone()).collect(),
            read_files: session.read_files.clone(),
            workspace,
            skills,
        };
        let tools = tools::specs(!context.skills.is_empty(), nested).into_iter().chain(external).collect();
        Ok(Turn { options, cancel, tools, context, system, nested, helpers: HashMap::new() })
    }

    /// If the server says that the chat does not fit, sends less of it: first
    /// without the older part, then with only the latest step.
    async fn ask_shorter(&self, session: &mut Session, turn: &Turn<'_>) -> Result<Reply> {
        for keep in [context::KEEP_RECENT, 1] {
            match self.ask_patiently(session, turn).await {
                Err(Error::ChatTooLong(_)) => {}
                result => return result,
            }
            context::trim(session);
            if let Some(upto) = context::next_summary(session, keep) {
                self.summarize_older(session, turn, upto).await?;
            }
        }
        self.ask_patiently(session, turn).await
    }

    /// There may be room again a moment later.
    async fn ask_patiently(&self, session: &mut Session, turn: &Turn<'_>) -> Result<Reply> {
        for (attempt, wait) in FULL_CARD_WAITS.into_iter().enumerate() {
            match self.ask(session, turn).await {
                Err(Error::GraphicsFull { .. }) if !session.cut_off => {}
                result => return result,
            }
            if attempt == 0 {
                self.notice(turn, "The model ran out of graphics memory. Trying again for a moment.");
            }
            tokio::select! {
                () = turn.cancel.cancelled() => return Err(Error::Cancelled),
                () = tokio::time::sleep(wait) => {}
            }
        }
        self.ask(session, turn).await
    }

    async fn ask(&self, session: &mut Session, turn: &Turn<'_>) -> Result<Reply> {
        let messages = context::view(session, &turn.system);
        let request = ChatRequest { model: &turn.options.model, messages: &messages, tools: &turn.tools, options: &turn.options.options };
        let mut partial = Reply::default();
        let mut first_token: Option<Instant> = None;
        let mut on_update = |reply: &Reply| {
            if first_token.is_none() && !(reply.content.is_empty() && reply.reasoning.is_empty()) {
                first_token = Some(Instant::now());
            }
            partial.clone_from(reply);
            self.emit(turn, || Event::Reply { content: reply.content.clone(), reasoning: reply.reasoning.clone() });
        };
        let result = self.provider.chat(request, &mut on_update, turn.cancel).await;
        let writing = first_token.map(|at| at.elapsed());
        let reply = match result {
            Ok(reply) => with_unique_ids(session, reply),
            Err(error) => {
                if !partial.content.is_empty() {
                    self.emit(turn, || Event::ReplyDone { content: partial.content.clone(), reasoning: partial.reasoning.clone() });
                    session.messages.push(Message { reasoning: partial.reasoning, ..Message::assistant(partial.content) });
                    session.cut_off = !turn.nested;
                }
                return Err(error);
            }
        };
        self.emit(turn, || Event::ReplyDone { content: reply.content.clone(), reasoning: reply.reasoning.clone() });
        session.messages.push(Message {
            reasoning: reply.reasoning.clone(),
            tool_calls: reply.tool_calls.clone(),
            raw: reply.raw.clone(),
            ..Message::assistant(reply.content.clone())
        });
        let measured = reply.usage.zip(writing).and_then(|(usage, time)| speed(usage.completion_tokens, time));
        if let Some(usage) = reply.usage {
            session.usage = usage;
            session.counted_tokens = usage.prompt_tokens + usage.completion_tokens;
            session.counted_upto = session.messages.len();
            self.record(turn, usage, measured);
        }
        let used = reply.usage.map_or_else(|| estimate_tokens(&messages, &turn.tools), |u| u.prompt_tokens + u.completion_tokens);
        self.emit(turn, || Event::Context {
            used,
            limit: turn.options.context_tokens,
            tokens_per_second: measured,
            cached_tokens: reply.usage.and_then(|u| u.cached_tokens),
        });
        self.save_turn(session, turn);
        Ok(reply)
    }

    async fn handle_call(&self, session: &mut Session, turn: &mut Turn<'_>, call: &ToolCall) -> Result<()> {
        if !turn.helpers.contains_key(&call.id) {
            self.announce(turn, call);
        }
        let repeats = repeated(session, call);
        let outcome = if repeats >= REPEAT_WARNING {
            Ok(Outcome::error("You made this exact call several times in a row. Its result will not change. Try something else, or tell the user what is blocking you."))
        } else {
            self.run_call(session, turn, call).await
        };
        let outcome = match outcome {
            Err(Error::Cancelled) => return Err(Error::Cancelled),
            Err(error) => Outcome::error(error.to_string()),
            Ok(outcome) => outcome,
        };
        let output = tools::shorten(&outcome.output);
        self.emit(turn, || Event::ToolEnd {
            id: call.id.clone(),
            output: output.clone(),
            is_error: outcome.is_error,
            path: outcome.change.as_ref().map(|c| c.path.clone()),
            diff: outcome.change.as_ref().map(files::FileChange::diff),
        });
        session.messages.push(Message::tool_result(&call.id, output, outcome.is_error));
        if let Some(change) = outcome.change {
            session.changes.push(RecordedChange { turn: session.turn, call_id: call.id.clone(), change });
        }
        self.save_turn(session, turn);
        if repeats >= REPEAT_STOP {
            return Err(Error::tool("Stopped, because the model kept repeating the same step. Try wording the task differently."));
        }
        Ok(())
    }

    fn announce(&self, turn: &Turn<'_>, call: &ToolCall) {
        self.emit(turn, || Event::ToolStart { id: call.id.clone(), name: call.name.clone(), summary: tools::summary(call) });
    }

    /// Several helpers that were called at once also work at once.
    async fn run_helpers(&self, session: &Session, turn: &mut Turn<'_>, calls: &[ToolCall]) {
        let tasks: Vec<(&ToolCall, String)> = calls.iter().filter(|c| c.name == "explore" && !turn.nested).filter_map(|call| {
            let Ok(Action::Explore(task)) = tools::prepare(&turn.context, call) else { return None };
            Some((call, task))
        }).collect();
        if tasks.len() < 2 {
            return;
        }
        tasks.iter().for_each(|(call, _)| self.announce(turn, call));
        for group in tasks.chunks(MAX_HELPERS) {
            let found = join_all(group.iter().map(|(_, task)| self.explore(session, turn, task))).await;
            turn.helpers.extend(group.iter().map(|(call, _)| call.id.clone()).zip(found));
        }
    }

    /// Returns what the first hook that failed has to say.
    async fn run_hooks(&self, options: &TurnOptions, event: HookEvent, folder: &Path, env: &[(&str, &str)], cancel: &CancellationToken) -> Result<Option<String>> {
        for hook in options.hooks.iter().filter(|h| h.event == event) {
            let around = shell::Surroundings { env, sandboxed: false };
            let result = shell::run_in(&hook.command, folder, around, HOOK_TIMEOUT, cancel).await?;
            if !result.succeeded {
                return Ok(Some(result.text));
            }
        }
        Ok(None)
    }

    async fn run_call(&self, session: &mut Session, turn: &mut Turn<'_>, call: &ToolCall) -> Result<Outcome> {
        if let Some(found) = turn.helpers.remove(&call.id) {
            return found;
        }
        if !turn.tools.iter().any(|t| t.name == call.name) {
            return Ok(Outcome::error(format!("There is no tool called {}", call.name)));
        }
        let (context, owned) = (turn.context.clone(), call.clone());
        let action = tokio::task::spawn_blocking(move || tools::prepare(&context, &owned)).await;
        let action = action.map_err(|e| Error::tool(format!("The tool crashed: {e}")))??;
        let mode = if turn.nested { Mode::Plan } else { turn.options.mode };
        match permission::judge(mode, &action, &session.grants) {
            Verdict::Allow => {}
            Verdict::Refuse(reason) => return Ok(Outcome::error(reason)),
            Verdict::Ask(_) if turn.nested => return Ok(Outcome::error("A helper cannot do this.")),
            Verdict::Ask(warning) => match self.ask_user(turn, call, &action, warning).await? {
                Decision::Once | Decision::Answer(_) => {}
                Decision::ForThisChat => session.grants = permission::grant(&session.grants, &action),
                Decision::No => return Ok(Outcome::error("The user said no to this. Do not try it another way; ask what they want instead.")),
            },
        }
        let outcome = self.perform(session, turn, call, action).await?;
        if call.name == "read_file" || outcome.change.is_some() {
            remember_file(session, turn, call);
        }
        Ok(outcome)
    }

    async fn ask_user(&self, turn: &Turn<'_>, call: &ToolCall, action: &Action, warning: Option<String>) -> Result<Decision> {
        let (kind, subject, detail) = match action {
            Action::Change(change) => ("edit", change.path.clone(), Some(change.diff())),
            Action::Command { command, .. } => ("command", command.clone(), None),
            Action::SecretRead { path, .. } => ("secret", path.clone(), None),
            Action::External { name, arguments } => ("external", name.clone(), serde_json::to_string_pretty(arguments).ok()),
            Action::Done(_) | Action::Plan(_) | Action::Explore(_) | Action::Question { .. } => return Ok(Decision::Once),
        };
        self.wait_for_user(turn, ApprovalRequest { call_id: call.id.clone(), kind, subject, detail, warning, options: Vec::new() }).await
    }

    async fn wait_for_user(&self, turn: &Turn<'_>, request: ApprovalRequest) -> Result<Decision> {
        tokio::select! {
            biased;
            _ = turn.cancel.cancelled() => Err(Error::Cancelled),
            decision = self.observer.approve(request) => Ok(decision),
        }
    }

    async fn perform(&self, session: &mut Session, turn: &Turn<'_>, call: &ToolCall, action: Action) -> Result<Outcome> {
        let workspace = &turn.context.workspace;
        match action {
            Action::Done(output) => Ok(Outcome::ok(output)),
            Action::SecretRead { path, start, count } => files::read_file(workspace, &path, start, count).map(Outcome::ok),
            Action::Change(change) => {
                change.apply(workspace)?;
                let done = if change.before.is_some() { "Changed" } else { "Created" };
                let problem = self.run_hooks(turn.options, HookEvent::AfterEdit, workspace.root(), &[("HOMERIG_FILE", &change.path)], turn.cancel).await?;
                let note = problem.map(|p| format!("\nThe user's check after edits reports:\n{p}")).unwrap_or_default();
                Ok(Outcome { change: Some(change.clone()), ..Outcome::ok(format!("{done} {}{note}", change.path)) })
            }
            Action::Command { command, timeout_secs } => {
                if let Some(problem) = self.run_hooks(turn.options, HookEvent::BeforeCommand, workspace.root(), &[("HOMERIG_COMMAND", &command)], turn.cancel).await? {
                    return Ok(Outcome::error(format!("The user's check before commands stopped this:\n{problem}")));
                }
                let around = shell::Surroundings { env: &[], sandboxed: turn.options.sandbox && turn.options.mode != Mode::Full };
                let result = shell::run_in(&command, workspace.root(), around, Duration::from_secs(timeout_secs), turn.cancel).await?;
                Ok(Outcome { is_error: !result.succeeded, ..Outcome::ok(result.text) })
            }
            Action::Plan(steps) => {
                session.plan = steps.clone();
                self.emit(turn, || Event::Plan { steps });
                Ok(Outcome::ok("The plan is shown to the user."))
            }
            Action::Question { question, options } => {
                let request = ApprovalRequest { call_id: call.id.clone(), kind: "question", subject: question, detail: None, warning: None, options };
                Ok(Outcome::ok(match self.wait_for_user(turn, request).await? {
                    Decision::Answer(answer) => format!("The user answered: {answer}"),
                    _ => "The user skipped the question. Decide for yourself, and say what you chose.".into(),
                }))
            }
            Action::Explore(task) => self.explore(session, turn, &task).await,
            Action::External { name, arguments } => {
                let owner = self.external.iter().find(|e| e.specs().iter().any(|s| s.name == name));
                let owner = owner.ok_or_else(|| Error::tool(format!("There is no tool called {name}")))?;
                let result = tokio::select! {
                    biased;
                    _ = turn.cancel.cancelled() => return Err(Error::Cancelled),
                    result = owner.call(&name, &arguments) => result?,
                };
                Ok(Outcome { is_error: result.is_error, ..Outcome::ok(result.text) })
            }
        }
    }

    /// A helper with an empty chat of its own, so that a broad search does
    /// not fill up the main one.
    async fn explore(&self, session: &Session, turn: &Turn<'_>, task: &str) -> Result<Outcome> {
        let mut helper = Session::new(&session.workspace);
        helper.begin_turn(task, Vec::new());
        Box::pin(self.run_steps(&mut helper, turn.options, turn.cancel, true)).await?;
        let answer = helper.messages.iter().rev().map(|m| &m.content).find(|c| !c.trim().is_empty());
        Ok(Outcome::ok(answer.cloned().unwrap_or_else(|| "The helper found nothing.".into())))
    }

    /// Shortens what the model is sent once it fills most of the context:
    /// first old tool output, then a summary of the older messages.
    async fn make_room(&self, session: &mut Session, turn: &Turn<'_>) -> Result<()> {
        let limit = turn.options.context_tokens;
        let size = |session: &Session| context::size(session, &turn.system, &turn.tools);
        if size(session) <= limit * 7 / 10 {
            return Ok(());
        }
        context::trim(session);
        if size(session) <= limit * 6 / 10 {
            return Ok(());
        }
        let Some(upto) = context::next_summary(session, context::KEEP_RECENT) else { return Ok(()) };
        self.summarize_older(session, turn, upto).await
    }

    async fn summarize_older(&self, session: &mut Session, turn: &Turn<'_>, upto: usize) -> Result<()> {
        self.notice(turn, "The chat is getting long, so the older part is being summarized for the model.");
        self.summarize(session, upto, turn.options, turn.cancel).await.map(|_| ())
    }

    /// Summarizes the older messages now, because the user asked for it.
    pub async fn compact(&self, session: &mut Session, options: &TurnOptions, cancel: &CancellationToken) -> Result<()> {
        let upto = context::next_summary(session, context::KEEP_RECENT).ok_or_else(|| Error::tool("This chat is still too short to summarize."))?;
        let before = estimate_tokens(&context::view(session, ""), &[]);
        if !self.summarize(session, upto, options, cancel).await? {
            return Err(Error::tool("The model answered with an empty summary, so nothing was changed."));
        }
        self.save(session);
        let after = estimate_tokens(&context::view(session, ""), &[]);
        self.observer.event(Event::Notice { text: format!("Summarized the older messages: about {before} tokens became {after}. You still see the whole chat.") });
        Ok(())
    }

    /// Returns whether there is a new summary.
    async fn summarize(&self, session: &mut Session, upto: usize, options: &TurnOptions, cancel: &CancellationToken) -> Result<bool> {
        let transcript = context::transcript(session, upto, options.context_tokens as usize * 3 / 2);
        let messages = [
            Message::system("You summarize a coding session so that the work can go on without the full text."),
            Message::user(format!("{transcript}\n\n---\nSummarize the above in at most 400 words. Keep: what the user asked for, in their words; decisions; files changed and how; what was tested; what is left to do.")),
        ];
        let request = ChatRequest { model: &options.model, messages: &messages, tools: &[], options: &options.options };
        let reply = self.provider.chat(request, &mut |_| {}, cancel).await?;
        if reply.content.trim().is_empty() {
            return Ok(false);
        }
        session.summary = Some(reply.content);
        session.summarized_upto = upto;
        session.counted_upto = 0;
        Ok(true)
    }

    fn emit(&self, turn: &Turn<'_>, event: impl FnOnce() -> Event) {
        if !turn.nested {
            self.observer.event(event());
        }
    }

    fn record(&self, turn: &Turn<'_>, usage: Usage, tokens_per_second: Option<f64>) {
        let Some(home) = &self.home else { return };
        let entry = UsageEntry {
            at_ms: now_ms(), model: turn.options.model.clone(), prompt_tokens: usage.prompt_tokens,
            cached_tokens: usage.cached_tokens.unwrap_or(0), output_tokens: usage.completion_tokens, tokens_per_second,
        };
        if let Err(error) = usage::record(home, &entry) {
            self.notice(turn, &error.to_string());
        }
    }

    fn notice(&self, turn: &Turn<'_>, text: &str) {
        self.emit(turn, || Event::Notice { text: text.into() });
    }

    fn save_turn(&self, session: &mut Session, turn: &Turn<'_>) {
        if !turn.nested {
            self.save(session);
        }
    }

    fn save(&self, session: &mut Session) {
        session.updated_ms = now_ms();
        if let Err(error) = self.store.save(session) {
            self.observer.event(Event::Notice { text: format!("This chat could not be saved. {error}") });
        }
    }
}

fn remember_file(session: &mut Session, turn: &mut Turn<'_>, call: &ToolCall) {
    let arguments: serde_json::Value = serde_json::from_str(&call.arguments).unwrap_or_default();
    let path = arguments["path"].as_str().and_then(|p| turn.context.workspace.resolve(p).ok());
    if let Some(path) = path {
        let shown = turn.context.workspace.display(&path);
        turn.context.read_files.insert(shown.clone());
        session.read_files.insert(shown);
    }
}

/// Too few tokens, or no measurable time, say nothing about the speed.
fn speed(tokens: u64, time: Duration) -> Option<f64> {
    (tokens >= 8 && time.as_millis() >= 50).then(|| tokens as f64 / time.as_secs_f64())
}

/// Some servers number their calls from zero in every reply. Results are
/// matched to calls by id, so an id that was used before gets a new one.
fn with_unique_ids(session: &Session, mut reply: Reply) -> Reply {
    let mut used: BTreeSet<String> = session.messages.iter().flat_map(|m| &m.tool_calls).map(|c| c.id.clone()).collect();
    for call in &mut reply.tool_calls {
        if !used.insert(call.id.clone()) {
            call.id = format!("call_{}", uuid::Uuid::new_v4().simple());
        }
    }
    reply
}

/// How many times in a row, up to now, the model made this same call.
fn repeated(session: &Session, call: &ToolCall) -> usize {
    let start = session.messages.iter().rposition(|m| m.role == crate::types::Role::User).unwrap_or(0);
    let calls = session.messages[start..].iter().flat_map(|m| &m.tool_calls);
    let earlier: Vec<&ToolCall> = calls.take_while(|c| c.id != call.id).collect();
    1 + earlier.iter().rev().take_while(|c| c.name == call.name && c.arguments == call.arguments).count()
}

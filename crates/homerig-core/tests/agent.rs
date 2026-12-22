//! Runs whole turns with a scripted model in place of a real one.

use std::collections::VecDeque;
use std::path::Path;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use homerig_core::agent::{Agent, ApprovalRequest, Decision, Event, Observer, TurnOptions};
use homerig_core::permission::Mode;
use homerig_core::provider::{ChatRequest, OnUpdate, Provider};
use homerig_core::reply::Reply;
use homerig_core::session::{Session, SessionStore};
use homerig_core::settings::{Hook, HookEvent};
use homerig_core::types::{Message, Role, ToolCall, Usage};
use homerig_core::workspace::Workspace;
use homerig_core::{Error, Result};
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

enum Step {
    Say(&'static str),
    Call(&'static str, Value),
    /// Two calls in one answer.
    Both([(&'static str, Value); 2]),
    /// Answers only once as many requests as the barrier wants are waiting.
    Together(Arc<tokio::sync::Barrier>, &'static str),
    /// A call, with the size of the chat as the server counts it.
    Counted(u64, &'static str, Value),
    /// The chat does not fit.
    TooLong,
    /// The graphics card has no room.
    Full,
    /// Sends part of an answer, then fails.
    Break(&'static str),
    /// Sends part of an answer, then waits until it is stopped.
    Hang(&'static str),
}

struct Scripted {
    steps: Mutex<VecDeque<Step>>,
    seen: Mutex<Vec<Vec<Message>>>,
}

#[async_trait]
impl Provider for Scripted {
    async fn chat(&self, request: ChatRequest<'_>, on_update: &mut OnUpdate<'_>, cancel: &CancellationToken) -> Result<Reply> {
        self.seen.lock().unwrap().push(request.messages.to_vec());
        let step = self.steps.lock().unwrap().pop_front().expect("the script ran out");
        match step {
            Step::Say(text) => Ok(Reply { content: text.into(), ..Reply::default() }),
            Step::Call(name, arguments) => {
                let call = ToolCall { id: "call_0".into(), name: name.into(), arguments: arguments.to_string() };
                Ok(Reply { tool_calls: vec![call], ..Reply::default() })
            }
            Step::Both(calls) => {
                let calls = calls.into_iter().enumerate().map(|(i, (name, arguments))| ToolCall { id: format!("both_{i}"), name: name.into(), arguments: arguments.to_string() });
                Ok(Reply { tool_calls: calls.collect(), ..Reply::default() })
            }
            Step::Together(barrier, text) => {
                tokio::time::timeout(std::time::Duration::from_secs(5), barrier.wait()).await.expect("they do not work side by side");
                Ok(Reply { content: text.into(), ..Reply::default() })
            }
            Step::Counted(tokens, name, arguments) => {
                let call = ToolCall { id: "call_0".into(), name: name.into(), arguments: arguments.to_string() };
                let usage = Usage { prompt_tokens: tokens, ..Usage::default() };
                Ok(Reply { tool_calls: vec![call], usage: Some(usage), ..Reply::default() })
            }
            Step::TooLong => Err(Error::ChatTooLong("too long".into())),
            Step::Full => Err(Error::GraphicsFull { needed: Some(110) }),
            Step::Break(text) => {
                on_update(&Reply { content: text.into(), ..Reply::default() });
                Err(Error::BadReply("gone".into()))
            }
            Step::Hang(text) => {
                on_update(&Reply { content: text.into(), ..Reply::default() });
                cancel.cancelled().await;
                Err(Error::Cancelled)
            }
        }
    }
}

struct Watcher {
    decision: Decision,
    asked: Mutex<Vec<ApprovalRequest>>,
    events: Mutex<Vec<Event>>,
}

#[async_trait]
impl Observer for Watcher {
    fn event(&self, event: Event) {
        self.events.lock().unwrap().push(event);
    }

    async fn approve(&self, request: ApprovalRequest) -> Decision {
        self.asked.lock().unwrap().push(request);
        self.decision.clone()
    }
}

struct Rig {
    dir: tempfile::TempDir,
    _home: tempfile::TempDir,
    agent: Agent,
    model: Arc<Scripted>,
    watcher: Arc<Watcher>,
    session: Session,
}

impl Rig {
    fn new(decision: Decision, steps: Vec<Step>) -> Self {
        let (dir, home) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let model = Arc::new(Scripted { steps: Mutex::new(steps.into()), seen: Mutex::default() });
        let watcher = Arc::new(Watcher { decision, asked: Mutex::default(), events: Mutex::default() });
        let agent = Agent {
            provider: model.clone(),
            observer: watcher.clone(),
            external: Vec::new(),
            store: SessionStore::new(home.path()),
            home: None,
        };
        let session = Session::new(dir.path());
        Self { dir, _home: home, agent, model, watcher, session }
    }

    async fn run(&mut self, text: &str, mode: Mode, context_tokens: u64, cancel: &CancellationToken) -> Result<()> {
        let options = TurnOptions { model: "test".into(), mode, context_tokens, ..Default::default() };
        self.agent.run_turn(&mut self.session, text, Vec::new(), &options, cancel).await
    }

    async fn go(&mut self, mode: Mode) -> Result<()> {
        self.run("do it", mode, 32_768, &CancellationToken::new()).await
    }

    fn file(&self, name: &str) -> Option<String> {
        std::fs::read_to_string(self.dir.path().join(name)).ok()
    }

    fn tool_results(&self) -> Vec<&Message> {
        self.session.messages.iter().filter(|m| m.role == Role::Tool).collect()
    }
}

fn write(path: &str, content: &str) -> Step {
    Step::Call("write_file", json!({ "path": path, "content": content }))
}

fn assert_every_call_is_answered(session: &Session) {
    let calls: Vec<&str> = session.messages.iter().flat_map(|m| &m.tool_calls).map(|c| c.id.as_str()).collect();
    let answers: Vec<&str> = session.messages.iter().filter_map(|m| m.tool_call_id.as_deref()).collect();
    assert_eq!(calls, answers);
}

#[tokio::test]
async fn edits_after_approval_and_can_undo() {
    let mut rig = Rig::new(Decision::Once, vec![write("a.txt", "hi"), Step::Say("Done.")]);
    rig.go(Mode::Ask).await.unwrap();
    assert_eq!(rig.file("a.txt").as_deref(), Some("hi"));
    let asked = rig.watcher.asked.lock().unwrap()[0].clone();
    assert_eq!((asked.kind, asked.subject.as_str()), ("edit", "a.txt"));
    assert!(asked.detail.unwrap().contains("+hi"));
    assert_eq!(rig.agent.store.load(&rig.session.id).unwrap(), rig.session);

    let workspace = Workspace::open(rig.dir.path()).unwrap();
    rig.session.undo_last_changes(&workspace).unwrap();
    assert_eq!(rig.file("a.txt"), None);
}

#[tokio::test]
async fn a_refused_edit_changes_nothing_and_the_model_is_told() {
    let mut rig = Rig::new(Decision::No, vec![write("a.txt", "hi"), Step::Say("Okay.")]);
    rig.go(Mode::Ask).await.unwrap();
    assert_eq!(rig.file("a.txt"), None);
    assert!(rig.tool_results()[0].is_error && rig.tool_results()[0].content.contains("said no"));
}

#[tokio::test]
async fn plan_mode_never_changes_files_or_asks() {
    let run = Step::Call("run_command", json!({ "command": "echo hi > b.txt" }));
    let mut rig = Rig::new(Decision::Once, vec![write("a.txt", "hi"), run, Step::Say("A plan.")]);
    rig.go(Mode::Plan).await.unwrap();
    assert_eq!((rig.file("a.txt"), rig.file("b.txt")), (None, None));
    assert!(rig.watcher.asked.lock().unwrap().is_empty());
}

#[tokio::test]
async fn allowing_edits_for_the_chat_asks_once() {
    let mut rig = Rig::new(Decision::ForThisChat, vec![write("a.txt", "1"), write("b.txt", "2"), Step::Say("Done.")]);
    rig.go(Mode::Ask).await.unwrap();
    assert_eq!(rig.watcher.asked.lock().unwrap().len(), 1);
    assert_eq!(rig.file("b.txt").as_deref(), Some("2"));
    assert_every_call_is_answered(&rig.session);
}

#[tokio::test]
async fn runs_a_command_and_returns_its_output() {
    let run = Step::Call("run_command", json!({ "command": "echo from-the-shell" }));
    let mut rig = Rig::new(Decision::No, vec![run, Step::Say("Done.")]);
    rig.go(Mode::Full).await.unwrap();
    assert_eq!(rig.tool_results()[0].content, "from-the-shell");
}

#[tokio::test]
async fn stopping_keeps_the_partial_answer_and_a_usable_chat() {
    let mut rig = Rig::new(Decision::Once, vec![Step::Hang("Half an ans"), Step::Say("Hello again.")]);
    let cancel = CancellationToken::new();
    let stopper = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        stopper.cancel();
    });
    assert!(matches!(rig.run("hi", Mode::Ask, 32_768, &cancel).await, Err(Error::Cancelled)));
    assert_eq!(rig.session.messages.last().unwrap().content, "Half an ans");
    rig.go(Mode::Ask).await.unwrap();
    assert_eq!(rig.session.messages.last().unwrap().content, "Hello again.");
}

/// The failed request and the ones after it have to be the same, or the
/// server would read everything again.
#[tokio::test(start_paused = true)]
async fn a_full_graphics_card_is_tried_again_and_then_resumed() {
    let mut rig = Rig::new(Decision::Once, vec![write("a.txt", "hi"), Step::Full, Step::Full, Step::Full, Step::Full, Step::Full, Step::Say("Done.")]);
    assert!(matches!(rig.go(Mode::Ask).await, Err(Error::GraphicsFull { .. })));
    assert!(rig.session.can_resume());
    let options = TurnOptions { model: "test".into(), mode: Mode::Ask, context_tokens: 32_768, ..Default::default() };
    rig.agent.resume(&mut rig.session, &options, &CancellationToken::new()).await.unwrap();
    assert!(!rig.session.can_resume());
    let seen = rig.model.seen.lock().unwrap();
    assert_eq!(seen.len(), 7);
    assert!(seen[1..].iter().all(|messages| *messages == seen[1]));
    assert_eq!(rig.session.messages.iter().filter(|m| m.role == Role::User).count(), 1);
    assert_every_call_is_answered(&rig.session);
}

#[tokio::test]
async fn resuming_writes_a_broken_answer_anew() {
    let mut rig = Rig::new(Decision::Once, vec![Step::Break("Half an ans"), Step::Say("Whole answer.")]);
    assert!(rig.go(Mode::Ask).await.is_err());
    let mut saved = rig.agent.store.load(&rig.session.id).unwrap();
    assert!(saved.can_resume());
    let options = TurnOptions { model: "test".into(), mode: Mode::Ask, context_tokens: 32_768, ..Default::default() };
    rig.agent.resume(&mut saved, &options, &CancellationToken::new()).await.unwrap();
    let texts: Vec<&str> = saved.messages.iter().map(|m| m.content.as_str()).collect();
    assert_eq!(texts, ["do it", "Whole answer."]);
    let seen = rig.model.seen.lock().unwrap();
    assert_eq!(seen[0], seen[1]);
}

#[tokio::test]
async fn a_model_that_repeats_itself_is_stopped() {
    let same = || Step::Call("list_dir", json!({ "path": "." }));
    let mut rig = Rig::new(Decision::Once, (0..9).map(|_| same()).collect());
    assert!(rig.go(Mode::Ask).await.unwrap_err().to_string().contains("repeating"));
    assert_eq!(rig.tool_results().len(), 5);
    assert_every_call_is_answered(&rig.session);
}

#[tokio::test]
async fn a_helper_reports_back_without_filling_the_chat() {
    let mut rig = Rig::new(Decision::Once, vec![
        Step::Call("explore", json!({ "task": "find the entry point" })),
        write("sneaky.txt", "x"),
        Step::Say("It is main.rs."),
        Step::Say("The entry point is main.rs."),
    ]);
    rig.go(Mode::Full).await.unwrap();
    assert_eq!(rig.tool_results().len(), 1);
    assert_eq!(rig.tool_results()[0].content, "It is main.rs.");
    assert_eq!(rig.file("sneaky.txt"), None);
}

#[tokio::test]
async fn a_long_chat_is_summarized_for_the_model_but_kept_in_full() {
    let mut rig = Rig::new(Decision::Once, vec![Step::Say("SUMMARY"), Step::Say("Continuing.")]);
    for index in 0..12 {
        rig.session.messages.push(Message::user(format!("question {index} {}", "word ".repeat(200))));
        rig.session.messages.push(Message::assistant("answer ".repeat(100)));
    }
    rig.run("next", Mode::Ask, 4_000, &CancellationToken::new()).await.unwrap();
    let last = rig.model.seen.lock().unwrap().last().unwrap().clone();
    assert!(last[1].content.contains("SUMMARY") && last.len() < 12);
    assert_eq!(rig.session.messages.len(), 26);
}

fn with_history(rig: &mut Rig) {
    for index in 0..6 {
        rig.session.messages.push(Message::user(format!("question {index}")));
        rig.session.messages.push(Message::assistant("answer"));
    }
}

/// PolyStrata puts earlier thinking back into the chat, so the text alone
/// says little about its size.
#[tokio::test]
async fn a_chat_is_shortened_once_the_server_counts_too_much() {
    let mut rig = Rig::new(Decision::Once, vec![Step::Counted(30_000, "list_dir", json!({ "path": "." })), Step::Say("SUMMARY"), Step::Say("Done.")]);
    with_history(&mut rig);
    rig.go(Mode::Ask).await.unwrap();
    let last = rig.model.seen.lock().unwrap().last().unwrap().clone();
    assert!(last[1].content.contains("SUMMARY"));
    assert_eq!(rig.session.messages.len(), 16, "the chat itself stays complete");
}

#[tokio::test]
async fn a_chat_that_does_not_fit_is_shortened_and_sent_again() {
    let mut rig = Rig::new(Decision::Once, vec![Step::TooLong, Step::Say("FIRST"), Step::TooLong, Step::Say("SECOND"), Step::Say("Done.")]);
    with_history(&mut rig);
    rig.go(Mode::Ask).await.unwrap();
    let last = rig.model.seen.lock().unwrap().last().unwrap().clone();
    assert_eq!(last.len(), 2, "only the instructions and the newest message with the summary");
    assert!(last[1].content.contains("SECOND") && last[1].content.contains("do it"));
    assert_eq!(rig.session.messages.last().unwrap().content, "Done.");
}

#[tokio::test]
async fn a_chat_that_never_fits_says_so() {
    let mut rig = Rig::new(Decision::Once, vec![Step::TooLong, Step::TooLong, Step::TooLong]);
    assert!(rig.go(Mode::Ask).await.unwrap_err().to_string().contains("Start a new chat"));
}

#[tokio::test]
async fn a_missing_folder_is_an_error_not_a_crash() {
    let mut rig = Rig::new(Decision::Once, vec![]);
    rig.session.workspace = Path::new("Z:/does/not/exist").into();
    assert!(rig.go(Mode::Ask).await.is_err());
}

#[tokio::test]
async fn compacting_on_request_keeps_the_chat_but_sends_less() {
    let mut steps: Vec<Step> = (0..6).map(|_| Step::Say("A long answer about the login page and what it does.")).collect();
    steps.push(Step::Say("We worked on the login page."));
    let mut rig = Rig::new(Decision::Once, steps);
    let options = TurnOptions { model: "test".into(), mode: Mode::Ask, context_tokens: 32_768, ..Default::default() };
    let cancel = CancellationToken::new();
    assert!(rig.agent.compact(&mut rig.session, &options, &cancel).await.unwrap_err().to_string().contains("too short"));
    for _ in 0..6 {
        rig.go(Mode::Ask).await.unwrap();
    }
    rig.agent.compact(&mut rig.session, &options, &cancel).await.unwrap();
    assert_eq!(rig.session.messages.len(), 12, "the chat itself stays complete");
    assert_eq!(rig.session.summary.as_deref(), Some("We worked on the login page."));
    assert!(rig.session.summarized_upto > 0);
    assert_eq!(rig.agent.store.load(&rig.session.id).unwrap(), rig.session);
}

#[tokio::test]
async fn full_access_never_asks_and_reaches_outside_the_folder() {
    let outside = tempfile::tempdir().unwrap();
    let path = outside.path().join("note.txt");
    let steps = vec![write(path.to_str().unwrap(), "hi"), write(".env", "KEY=1"), Step::Say("Done.")];
    let mut rig = Rig::new(Decision::No, steps);
    rig.run("go", Mode::Full, 100_000, &CancellationToken::new()).await.unwrap();
    assert!(rig.watcher.asked.lock().unwrap().is_empty());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "hi");
    assert!(rig.dir.path().join(".env").exists());
    let workspace = Workspace::open(rig.dir.path()).unwrap();
    rig.session.undo_last_changes(&workspace).unwrap();
    assert!(!path.exists(), "undo covers files outside too");
}

#[tokio::test]
async fn the_model_can_ask_the_user() {
    let ask = Step::Call("ask_user", json!({ "question": "Which color?", "options": ["Red", "Blue"] }));
    let mut rig = Rig::new(Decision::Answer("Blue".into()), vec![ask, Step::Say("Blue it is.")]);
    rig.run("paint it", Mode::Full, 100_000, &CancellationToken::new()).await.unwrap();
    assert_eq!(rig.watcher.asked.lock().unwrap()[0].options, ["Red", "Blue"]);
    assert!(rig.session.messages.iter().any(|m| m.content == "The user answered: Blue"));
}

#[tokio::test]
async fn helpers_work_side_by_side() {
    let barrier = Arc::new(tokio::sync::Barrier::new(2));
    let both = Step::Both([("explore", json!({ "task": "a" })), ("explore", json!({ "task": "b" }))]);
    let mut rig = Rig::new(Decision::No, vec![both, Step::Together(barrier.clone(), "found"), Step::Together(barrier, "found"), Step::Say("Done.")]);
    rig.go(Mode::Ask).await.unwrap();
    assert_eq!(rig.tool_results().iter().map(|m| m.content.as_str()).collect::<Vec<_>>(), ["found", "found"]);
    let starts = rig.watcher.events.lock().unwrap().iter().filter(|e| matches!(e, Event::ToolStart { .. })).count();
    assert_eq!(starts, 2, "each is announced once");
}

#[tokio::test]
async fn hooks_can_stop_a_command_and_report_on_an_edit() {
    let command = |text: &str| Step::Call("run_command", json!({ "command": text }));
    let steps = vec![command("echo ran > ran.txt"), write("a.txt", "x"), Step::Say("Done.")];
    let mut rig = Rig::new(Decision::Once, steps);
    let name = |variable: &str| if cfg!(windows) { format!("$env:{variable}") } else { format!("${variable}") };
    let hook = |event, variable: &str| Hook { event, command: format!("echo \"checked {}\"; exit 1", name(variable)) };
    let hooks = vec![hook(HookEvent::BeforeCommand, "HOMERIG_COMMAND"), hook(HookEvent::AfterEdit, "HOMERIG_FILE")];
    let options = TurnOptions { model: "test".into(), context_tokens: 32_768, hooks, ..Default::default() };
    rig.agent.run_turn(&mut rig.session, "go", Vec::new(), &options, &CancellationToken::new()).await.unwrap();
    assert_eq!((rig.file("ran.txt"), rig.file("a.txt")), (None, Some("x".into())));
    let results = rig.tool_results();
    assert!(results[0].is_error && results[0].content.contains("checked echo ran"), "{}", results[0].content);
    assert!(!results[1].is_error && results[1].content.contains("checked a.txt"), "{}", results[1].content);
}

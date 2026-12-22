//! A chat with its messages and file changes, and how it is saved.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};
use crate::permission::Grants;
use crate::tools::files::{write_atomically, FileChange};
use crate::tools::PlanItem;
use crate::types::{Message, Role, Usage};
use crate::workspace::Workspace;
use crate::worktree::Worktree;

const TITLE_CHARS: usize = 60;
const NEW_TITLE: &str = "New chat";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordedChange {
    pub turn: u32,
    pub call_id: String,
    pub change: FileChange,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Session {
    pub id: String,
    pub title: String,
    pub workspace: PathBuf,
    pub created_ms: u64,
    pub updated_ms: u64,
    #[serde(default)]
    pub turn: u32,
    #[serde(default)]
    pub messages: Vec<Message>,
    #[serde(default)]
    pub changes: Vec<RecordedChange>,
    #[serde(default)]
    pub plan: Vec<PlanItem>,
    #[serde(default)]
    pub grants: Grants,
    #[serde(default)]
    pub read_files: BTreeSet<String>,
    #[serde(default)]
    pub usage: Usage,
    /// Stands in for the messages before `summarized_upto`.
    #[serde(default)]
    pub summary: Option<String>,
    #[serde(default)]
    pub summarized_upto: usize,
    /// Tool output before this message is sent to the model shortened.
    #[serde(default)]
    pub trimmed_upto: usize,
    /// How much the server last counted, for the messages before `counted_upto`.
    #[serde(default)]
    pub counted_tokens: u64,
    #[serde(default)]
    pub counted_upto: usize,
    /// Something the model should know at the start of the next turn.
    #[serde(default)]
    pub note: Option<String>,
    /// The matching chat inside Codex, once Codex has worked on this one.
    #[serde(default)]
    pub codex_thread: Option<String>,
    /// Set when `workspace` is a copy made for this chat: the project it
    /// belongs to, and the branch in the copy.
    #[serde(default)]
    pub project: Option<PathBuf>,
    #[serde(default)]
    pub branch: Option<String>,
    /// The last answer ended in the middle.
    #[serde(default)]
    pub cut_off: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionInfo {
    pub id: String,
    pub title: String,
    pub workspace: PathBuf,
    #[serde(default)]
    pub project: Option<PathBuf>,
    #[serde(default)]
    pub branch: Option<String>,
    pub updated_ms: u64,
}

impl Session {
    pub fn new(workspace: &Path) -> Self {
        let now = now_ms();
        Self {
            id: uuid::Uuid::new_v4().to_string(),
            title: NEW_TITLE.into(),
            workspace: workspace.to_path_buf(),
            created_ms: now,
            updated_ms: now,
            turn: 0,
            messages: Vec::new(),
            changes: Vec::new(),
            plan: Vec::new(),
            grants: Grants::default(),
            read_files: BTreeSet::new(),
            usage: Usage::default(),
            summary: None,
            summarized_upto: 0,
            trimmed_upto: 0,
            counted_tokens: 0,
            counted_upto: 0,
            note: None,
            codex_thread: None,
            project: None,
            branch: None,
            cut_off: false,
        }
    }

    /// A chat that works in a copy of `project`.
    pub fn in_worktree(project: &Path, copy: Worktree) -> Self {
        Self { project: Some(project.to_path_buf()), branch: Some(copy.branch), ..Self::new(&copy.folder) }
    }

    pub fn info(&self) -> SessionInfo {
        SessionInfo {
            id: self.id.clone(),
            title: self.title.clone(),
            workspace: self.workspace.clone(),
            project: self.project.clone(),
            branch: self.branch.clone(),
            updated_ms: self.updated_ms,
        }
    }

    pub fn begin_turn(&mut self, text: &str, images: Vec<PathBuf>) {
        if self.messages.is_empty() && self.title == NEW_TITLE {
            let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
            let short: String = line.chars().take(TITLE_CHARS).collect();
            self.title = if short.len() < line.len() { format!("{short}…") } else { short };
        }
        self.turn += 1;
        self.cut_off = false;
        self.plan.clear();
        let note = self.note.take();
        self.messages.push(Message { note, images, ..Message::user(text) });
    }

    /// Whether the last turn ended before the model was done. Codex keeps
    /// its own chats, so those go on with a message.
    pub fn can_resume(&self) -> bool {
        let is_open = self.messages.last().is_some_and(|m| m.role != Role::Assistant || !m.tool_calls.is_empty());
        self.codex_thread.is_none() && (is_open || self.cut_off)
    }

    /// Makes the chat ready to go on with the last turn. What comes before
    /// stays exactly as it was, so the server does not read it again.
    pub fn resume_turn(&mut self) {
        if std::mem::take(&mut self.cut_off) {
            self.messages.pop();
        }
        self.close_open_calls("This did not run because HomeRig was closed.");
    }

    /// Adds something the model should know at the start of the next turn.
    pub fn add_note(&mut self, text: &str) {
        self.note = Some(self.note.take().map_or_else(|| text.to_string(), |note| format!("{note}\n\n{text}")));
    }

    /// Gives the chat a new name. An empty one is refused.
    pub fn rename(&mut self, title: &str) -> Result<()> {
        let title: String = title.trim().chars().take(TITLE_CHARS).collect();
        if title.is_empty() {
            return Err(Error::tool("Write the new name after the command, like /rename Login bug"));
        }
        self.title = title;
        Ok(())
    }

    /// Answers tool calls that never got a result, because the turn was
    /// stopped or failed. Model servers reject a chat with open calls.
    pub fn close_open_calls(&mut self, reason: &str) {
        let Some(last) = self.messages.iter().rposition(|m| m.role == Role::Assistant) else { return };
        let answered: BTreeSet<&str> = self.messages[last..].iter().filter_map(|m| m.tool_call_id.as_deref()).collect();
        let open = self.messages[last].tool_calls.iter().filter(|call| !answered.contains(call.id.as_str()));
        let results: Vec<Message> = open.map(|call| Message::tool_result(&call.id, reason, true)).collect();
        self.messages.extend(results);
    }

    /// Puts back the files changed in the latest turn that changed any.
    /// Changes nothing if one of them was edited since. Returns the paths.
    pub fn undo_last_changes(&mut self, workspace: &Workspace) -> Result<Vec<String>> {
        // With full access, files outside the folder may have been changed.
        let workspace = &workspace.clone().unrestricted();
        let turn = self.changes.last().map(|c| c.turn).ok_or_else(|| Error::tool("There is nothing to undo"))?;
        let mut undo: Vec<FileChange> = Vec::new();
        for recorded in self.changes.iter().filter(|c| c.turn == turn) {
            match undo.iter_mut().find(|u| u.path == recorded.change.path) {
                Some(existing) => existing.before = recorded.change.after.clone(),
                None => undo.push(recorded.change.reversed()),
            }
        }
        undo.retain(|change| change.before != change.after);
        for change in &undo {
            let now = std::fs::read_to_string(workspace.resolve(&change.path)?).ok();
            if now != change.before {
                return Err(Error::tool(format!("{} was edited after the agent changed it, so nothing was undone.", change.path)));
            }
        }
        for change in &undo {
            change.apply(workspace)?;
        }
        self.changes.retain(|c| c.turn != turn);
        let paths: Vec<String> = undo.into_iter().map(|c| c.path).collect();
        self.note = Some(format!("The user undid your last changes to: {}", paths.join(", ")));
        Ok(paths)
    }
}

#[derive(Debug, Clone)]
pub struct SessionStore {
    folder: PathBuf,
}

impl SessionStore {
    pub fn new(home: &Path) -> Self {
        Self { folder: home.join("sessions") }
    }

    pub fn save(&self, session: &Session) -> Result<()> {
        let text = serde_json::to_string(session).map_err(|e| Error::json("Could not save the chat", e))?;
        write_atomically(&self.path(&session.id)?, &text)
    }

    pub fn load(&self, id: &str) -> Result<Session> {
        let text = std::fs::read_to_string(self.path(id)?).map_err(|e| Error::io("Could not open the chat", e))?;
        serde_json::from_str(&text).map_err(|e| Error::json("The saved chat is damaged", e))
    }

    pub fn delete(&self, id: &str) -> Result<()> {
        std::fs::remove_file(self.path(id)?).map_err(|e| Error::io("Could not delete the chat", e))
    }

    /// All saved chats, newest first. Files that cannot be read are skipped.
    pub fn list(&self) -> Vec<SessionInfo> {
        let entries = std::fs::read_dir(&self.folder).into_iter().flatten().filter_map(std::result::Result::ok);
        let texts = entries.filter(|e| e.path().extension().is_some_and(|x| x == "json")).filter_map(|e| std::fs::read_to_string(e.path()).ok());
        let mut infos: Vec<SessionInfo> = texts.filter_map(|text| serde_json::from_str(&text).ok()).collect();
        infos.sort_by_key(|info| std::cmp::Reverse(info.updated_ms));
        infos
    }

    fn path(&self, id: &str) -> Result<PathBuf> {
        let id = uuid::Uuid::parse_str(id).map_err(|_| Error::tool("That is not a chat id"))?;
        Ok(self.folder.join(format!("{id}.json")))
    }
}

pub fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::ToolCall;

    fn record(session: &mut Session, workspace: &Workspace, before: Option<&str>, after: &str) {
        let change = FileChange { path: "a.txt".into(), before: before.map(String::from), after: Some(after.into()) };
        change.apply(workspace).unwrap();
        session.changes.push(RecordedChange { turn: session.turn, call_id: "1".into(), change });
    }

    #[test]
    fn saves_lists_and_deletes() {
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::new(dir.path());
        let mut session = Session::new(dir.path());
        session.begin_turn("Fix   the\nbug", Vec::new());
        store.save(&session).unwrap();
        assert_eq!(store.load(&session.id).unwrap(), session);
        assert_eq!(store.list()[0].title, "Fix the bug");
        store.delete(&session.id).unwrap();
        assert!(store.list().is_empty());
        assert!(store.load("../settings").is_err());
    }

    #[test]
    fn undo_restores_the_state_before_the_turn() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::open(dir.path()).unwrap();
        let mut session = Session::new(dir.path());
        session.begin_turn("one", Vec::new());
        record(&mut session, &workspace, None, "1");
        session.begin_turn("two", Vec::new());
        record(&mut session, &workspace, Some("1"), "2");
        record(&mut session, &workspace, Some("2"), "3");
        assert_eq!(session.undo_last_changes(&workspace).unwrap(), ["a.txt"]);
        assert_eq!(std::fs::read_to_string(dir.path().join("a.txt")).unwrap(), "1");
        session.undo_last_changes(&workspace).unwrap();
        assert!(!dir.path().join("a.txt").exists());
        session.begin_turn("three", Vec::new());
        let sent = crate::context::view(&session, "sys");
        assert!(sent.last().unwrap().content.contains("undid your last changes to: a.txt"));
        assert_eq!(session.messages.last().unwrap().content, "three");
        assert!(session.undo_last_changes(&workspace).is_err());
    }

    #[test]
    fn undo_never_overwrites_the_users_edits() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::open(dir.path()).unwrap();
        let mut session = Session::new(dir.path());
        session.begin_turn("one", Vec::new());
        record(&mut session, &workspace, None, "1");
        std::fs::write(dir.path().join("a.txt"), "mine").unwrap();
        assert!(session.undo_last_changes(&workspace).is_err());
        assert_eq!(std::fs::read_to_string(dir.path().join("a.txt")).unwrap(), "mine");
        assert_eq!(session.changes.len(), 1);
    }

    #[test]
    fn closes_only_unanswered_calls() {
        let mut session = Session::new(Path::new("."));
        let call = |id: &str| ToolCall { id: id.into(), name: "x".into(), arguments: "{}".into() };
        session.messages.push(Message { tool_calls: vec![call("a"), call("b")], ..Message::assistant("") });
        session.messages.push(Message::tool_result("a", "ok", false));
        session.close_open_calls("Stopped");
        session.close_open_calls("Stopped");
        assert_eq!(session.messages.len(), 3);
        assert_eq!(session.messages[2].tool_call_id.as_deref(), Some("b"));
    }
}

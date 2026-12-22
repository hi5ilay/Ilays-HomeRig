//! The tools offered to the model.

pub mod files;
pub mod search;
pub mod shell;

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::error::{Error, Result};
use crate::instructions::Skill;
use crate::permission::is_secret;
use crate::types::{ToolCall, ToolSpec};
use crate::workspace::Workspace;
use files::FileChange;

const MAX_OUTPUT_CHARS: usize = 12_000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanItem {
    pub step: String,
    pub status: PlanStatus,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlanStatus {
    Pending,
    InProgress,
    Done,
}

/// What a tool call comes down to. Reading is done right away; everything
/// that has an effect is returned for the permission check.
#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    Done(String),
    SecretRead { path: String, start: Option<usize>, count: Option<usize> },
    Change(FileChange),
    Command { command: String, timeout_secs: u64 },
    Plan(Vec<PlanItem>),
    Explore(String),
    Question { question: String, options: Vec<String> },
    External { name: String, arguments: Value },
}

#[derive(Clone)]
pub struct ToolContext {
    pub workspace: Workspace,
    pub skills: Vec<Skill>,
    /// Files the model has seen, so it cannot replace one blindly.
    pub read_files: BTreeSet<String>,
    pub external: BTreeSet<String>,
}

pub fn specs(has_skills: bool, nested: bool) -> Vec<ToolSpec> {
    let text = |about: &str| json!({ "type": "string", "description": about });
    let number = |about: &str| json!({ "type": "integer", "description": about });
    let reading = [
        spec("read_file", "Read a text file. Lines are numbered.", &["path"], json!({ "path": text("Path inside the project"), "start_line": number("First line, from 1"), "line_count": number("How many lines, 400 if left out") })),
        spec("list_dir", "List a folder.", &["path"], json!({ "path": text("Folder path, . for the project") })),
        spec("find_files", "Find files by name pattern.", &["pattern"], json!({ "pattern": text("Such as *.rs or src/**/*.ts") })),
        spec("search_text", "Search file contents with a regular expression.", &["pattern"], json!({ "pattern": text("What to search for"), "path": text("Folder or file to search in"), "files": text("Only files matching this, such as *.py") })),
    ];
    let acting = [
        spec("edit_file", "Replace exact text in a file. Read the file first.", &["path", "old_text", "new_text"], json!({ "path": text("File path"), "old_text": text("Text to replace, copied exactly, without line numbers"), "new_text": text("The new text"), "replace_all": { "type": "boolean", "description": "Replace every occurrence" } })),
        spec("write_file", "Create a file, or replace a whole file.", &["path", "content"], json!({ "path": text("File path"), "content": text("The complete content") })),
        spec("run_command", &format!("Run a command in the project folder with {}.", shell::shell_name()), &["command"], json!({ "command": text("The command"), "timeout_seconds": number("Up to 600, 120 if left out") })),
        spec("update_plan", "Show the user your steps for a task with several parts. Send the whole list each time.", &["steps"], json!({ "steps": { "type": "array", "items": { "type": "object", "properties": { "step": text("Short description"), "status": { "type": "string", "enum": ["pending", "in_progress", "done"] } }, "required": ["step", "status"] } } })),
        spec("ask_user", "Ask the user a question and wait for the answer. Use it when a decision is theirs or something important is unclear, not for things you can find out yourself.", &["question"], json!({ "question": text("One clear question"), "options": { "type": "array", "items": { "type": "string" }, "description": "Up to 6 short answers to choose from. The user can also write their own." } })),
        spec("explore", "Let a helper with its own memory look through the project and report back. Good for broad questions. It cannot change anything.", &["task"], json!({ "task": text("What to find out, with all the details it needs") })),
    ];
    let skill = has_skills.then(|| spec("use_skill", "Load the instructions of a skill.", &["name"], json!({ "name": text("Skill name") })));
    let acting = acting.into_iter().filter(|_| !nested);
    reading.into_iter().chain(acting).chain(skill).collect()
}

fn spec(name: &str, description: &str, required: &[&str], properties: Value) -> ToolSpec {
    ToolSpec {
        name: name.into(),
        description: description.into(),
        parameters: json!({ "type": "object", "properties": properties, "required": required }),
    }
}

/// Works out what a call would do. Nothing is changed yet.
pub fn prepare(context: &ToolContext, call: &ToolCall) -> Result<Action> {
    let args = Arguments::parse(&call.arguments)?;
    let workspace = &context.workspace;
    match call.name.as_str() {
        "read_file" => {
            let (path, start, count) = (args.text("path")?, args.number("start_line")?, args.number("line_count")?);
            if is_secret(&workspace.display(&workspace.resolve(path)?)) {
                return Ok(Action::SecretRead { path: path.into(), start, count });
            }
            files::read_file(workspace, path, start, count).map(Action::Done)
        }
        "list_dir" => files::list_dir(workspace, args.optional("path").unwrap_or(".")).map(Action::Done),
        "find_files" => search::find_files(workspace, args.text("pattern")?).map(Action::Done),
        "search_text" => search::search_text(workspace, args.text("pattern")?, args.optional("path"), args.optional("files")).map(Action::Done),
        "edit_file" => {
            files::plan_edit(workspace, args.text("path")?, args.text("old_text")?, args.text("new_text")?, args.flag("replace_all")).map(Action::Change)
        }
        "write_file" => {
            let path = args.text("path")?;
            let seen = context.read_files.contains(&workspace.display(&workspace.resolve(path)?));
            files::plan_write(workspace, path, args.text("content")?, seen).map(Action::Change)
        }
        "run_command" => {
            let command = args.text("command")?.trim();
            if command.is_empty() {
                return Err(Error::tool("command is empty"));
            }
            let limit = args.number("timeout_seconds")?.map_or(shell::DEFAULT_TIMEOUT_SECS, |n| n as u64);
            Ok(Action::Command { command: command.into(), timeout_secs: limit.clamp(1, shell::MAX_TIMEOUT_SECS) })
        }
        "update_plan" => args.plan().map(Action::Plan),
        "ask_user" => Ok(Action::Question { question: args.text("question")?.into(), options: args.list("options") }),
        "explore" => Ok(Action::Explore(args.text("task")?.into())),
        "use_skill" => {
            let name = args.text("name")?;
            let skill = context.skills.iter().find(|s| s.name.eq_ignore_ascii_case(name));
            skill.ok_or_else(|| Error::tool(format!("There is no skill called {name}")))?.load().map(Action::Done)
        }
        name if context.external.contains(name) => Ok(Action::External { name: name.into(), arguments: args.0 }),
        name => Err(Error::tool(format!("There is no tool called {name}"))),
    }
}

/// A short line for the user about a call, such as the path it touches.
pub fn summary(call: &ToolCall) -> String {
    let args: Value = serde_json::from_str(&call.arguments).unwrap_or_default();
    let shown = ["command", "path", "pattern", "task", "question", "url", "query", "name"].iter().find_map(|key| args[*key].as_str());
    shown.unwrap_or_default().chars().take(400).collect()
}

/// Shortens long output, keeping the start and the end.
pub fn shorten(output: &str) -> String {
    let total = output.chars().count();
    if total <= MAX_OUTPUT_CHARS {
        return output.to_string();
    }
    let (head, tail) = (MAX_OUTPUT_CHARS * 3 / 5, MAX_OUTPUT_CHARS * 2 / 5);
    let start: String = output.chars().take(head).collect();
    let end: String = output.chars().skip(total - tail).collect();
    format!("{start}\n\n[... {} characters left out ...]\n\n{end}", total - head - tail)
}

/// Arguments as the model wrote them. Numbers and booleans may come as text.
struct Arguments(Value);

impl Arguments {
    fn parse(raw: &str) -> Result<Self> {
        let raw = if raw.trim().is_empty() { "{}" } else { raw };
        let value: Value = serde_json::from_str(raw)
            .map_err(|e| Error::tool(format!("The arguments are not valid JSON ({e}). Send the call again.")))?;
        value.is_object().then_some(Self(value)).ok_or_else(|| Error::tool("The arguments must be a JSON object"))
    }

    fn optional(&self, key: &str) -> Option<&str> {
        self.0[key].as_str().filter(|text| !text.trim().is_empty())
    }

    fn text(&self, key: &str) -> Result<&str> {
        self.0[key].as_str().ok_or_else(|| Error::tool(format!("\"{key}\" is missing or is not text")))
    }

    fn number(&self, key: &str) -> Result<Option<usize>> {
        match &self.0[key] {
            Value::Null => Ok(None),
            Value::String(text) if text.trim().is_empty() => Ok(None),
            Value::String(text) => text.trim().parse().map(Some).map_err(|_| Error::tool(format!("\"{key}\" is not a number"))),
            value => {
                let number = value.as_u64().ok_or_else(|| Error::tool(format!("\"{key}\" is not a whole number")))?;
                Ok(Some(number as usize))
            }
        }
    }

    fn flag(&self, key: &str) -> bool {
        self.0[key].as_bool().unwrap_or_else(|| self.0[key].as_str() == Some("true"))
    }

    /// Up to six texts. A model that sends something else gets none.
    fn list(&self, key: &str) -> Vec<String> {
        let texts = self.0[key].as_array().into_iter().flatten().filter_map(|v| v.as_str());
        texts.map(str::trim).filter(|t| !t.is_empty()).take(6).map(String::from).collect()
    }

    fn plan(&self) -> Result<Vec<PlanItem>> {
        let steps = match &self.0["steps"] {
            Value::String(text) => serde_json::from_str(text).unwrap_or_default(),
            value => value.clone(),
        };
        serde_json::from_value(steps)
            .map_err(|_| Error::tool("\"steps\" must be a list of {\"step\", \"status\"}, with status pending, in_progress or done"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prepare_in(dir: &tempfile::TempDir, name: &str, arguments: &str) -> Result<Action> {
        let context = ToolContext {
            workspace: Workspace::open(dir.path()).unwrap(),
            skills: Vec::new(),
            read_files: BTreeSet::new(),
            external: BTreeSet::from(["mcp__docs__find".to_string()]),
        };
        prepare(&context, &ToolCall { id: "1".into(), name: name.into(), arguments: arguments.into() })
    }

    #[test]
    fn reads_directly_but_only_describes_effects() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.txt"), "x\ny").unwrap();
        assert_eq!(prepare_in(&dir, "read_file", r#"{"path":"a.txt","start_line":"2"}"#).unwrap(), Action::Done("2\ty\n".into()));
        assert!(matches!(prepare_in(&dir, "write_file", r#"{"path":"b.txt","content":"hi"}"#), Ok(Action::Change(_))));
        assert!(!dir.path().join("b.txt").exists());
    }

    #[test]
    fn secret_files_are_not_read_directly() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(".env"), "KEY=1").unwrap();
        assert!(matches!(prepare_in(&dir, "read_file", r#"{"path":"./.env"}"#), Ok(Action::SecretRead { .. })));
    }

    #[test]
    fn explains_bad_calls() {
        let dir = tempfile::tempdir().unwrap();
        for (name, arguments, expected) in [
            ("read_file", "{\"path\":", "not valid JSON"),
            ("read_file", "{}", "\"path\" is missing"),
            ("fly", "{}", "no tool called fly"),
            ("update_plan", r#"{"steps":"x"}"#, "must be a list"),
        ] {
            let error = prepare_in(&dir, name, arguments).unwrap_err().to_string();
            assert!(error.contains(expected), "{error}");
        }
    }

    #[test]
    fn knows_external_tools_and_plans() {
        let dir = tempfile::tempdir().unwrap();
        assert!(matches!(prepare_in(&dir, "mcp__docs__find", "{}"), Ok(Action::External { .. })));
        let plan = prepare_in(&dir, "update_plan", r#"{"steps":[{"step":"a","status":"in_progress"}]}"#).unwrap();
        assert_eq!(plan, Action::Plan(vec![PlanItem { step: "a".into(), status: PlanStatus::InProgress }]));
    }

    #[test]
    fn shortens_from_the_middle() {
        let long = format!("start{}end", "é".repeat(20_000));
        let short = shorten(&long);
        assert!(short.starts_with("start") && short.ends_with("end") && short.contains("left out"));
    }
}

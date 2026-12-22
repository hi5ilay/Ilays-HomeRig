//! Commands such as `/review` that stand for longer instructions: the ones
//! that come with HomeRig, the user's own, and skills.

use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::error::{Error, Result};
use crate::instructions::{find_skills, header_field, rule_file, split_header};
use crate::workspace::Workspace;

const COMMAND_FOLDERS: [&str; 2] = [".homerig/commands", ".claude/commands"];
const MAX_COMMAND_CHARS: usize = 20_000;
const BUILT_IN: [(&str, &str, &str); 3] = [
    ("review", "Look for bugs in the current changes", "Review the uncommitted changes in this project. Find them with git status and git diff, and read the code around them. Report real problems only, the most serious first, each with its file and line, what goes wrong and how to fix it. Do not change any files."),
    ("init", "Write an AGENTS.md that explains this project", "Study this project and write an AGENTS.md in its top folder for coding agents: what the project is, how it is laid out, the exact commands to build, run and test it, and the conventions its code follows. Only write what you checked in the files. Keep it under 80 lines. If there is one already, improve it."),
    ("test", "Run the project's tests and fix what fails", "Find out how this project runs its tests, and run them. If some fail, find the cause and fix the code, not the test, unless the test itself is wrong. Run them again and report the result."),
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PromptCommand {
    pub name: String,
    pub description: String,
    /// `built-in`, `command` or `skill`.
    pub kind: &'static str,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ProjectInfo {
    pub branch: Option<String>,
    /// The file with the project's instructions for agents.
    pub rules: Option<String>,
    pub commands: Vec<PromptCommand>,
}

pub fn project_info(workspace: &Workspace, home: &Path) -> ProjectInfo {
    ProjectInfo { branch: branch(workspace.root()), rules: rule_file(workspace), commands: list(workspace, home) }
}

fn branch(root: &Path) -> Option<String> {
    let git = root.join(".git");
    // In a worktree, .git is a file that says where the real folder is.
    let folder = match std::fs::read_to_string(&git) {
        Ok(text) => root.join(text.strip_prefix("gitdir:")?.trim()),
        Err(_) => git,
    };
    let head = std::fs::read_to_string(folder.join("HEAD")).ok()?;
    let head = head.trim();
    Some(head.strip_prefix("ref: refs/heads/").map_or_else(|| head.chars().take(7).collect(), str::to_string))
}

/// Everything that can be used here. When names clash, the user's own
/// commands win over skills, and skills over what comes with HomeRig.
pub fn list(workspace: &Workspace, home: &Path) -> Vec<PromptCommand> {
    let own = command_files(workspace, home).into_iter().map(|(name, path)| {
        let text = std::fs::read_to_string(path).unwrap_or_default();
        PromptCommand { description: header_field(&text, "description").unwrap_or_default(), name, kind: "command" }
    });
    let skills = find_skills(workspace, Some(home)).into_iter().map(|s| PromptCommand { name: s.name, description: s.description, kind: "skill" });
    let built_in = BUILT_IN.iter().map(|(name, description, _)| PromptCommand { name: (*name).into(), description: (*description).into(), kind: "built-in" });
    own.chain(skills).chain(built_in).fold(Vec::new(), |mut list, command| {
        if list.iter().all(|c: &PromptCommand| c.name != command.name) {
            list.push(command);
        }
        list
    })
}

fn command_files(workspace: &Workspace, home: &Path) -> Vec<(String, PathBuf)> {
    let folders = COMMAND_FOLDERS.iter().map(|f| workspace.root().join(f)).chain([home.join("commands")]);
    let entries = folders.filter_map(|f| std::fs::read_dir(f).ok()).flatten().filter_map(std::result::Result::ok);
    let paths = entries.map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "md"));
    let mut files: Vec<(String, PathBuf)> = paths.filter_map(|p| Some((p.file_stem()?.to_str()?.to_string(), p.clone()))).collect();
    files.sort_by(|a, b| a.0.cmp(&b.0));
    files
}

/// The instructions `text` stands for, if it starts with a known command.
pub fn expand(workspace: &Workspace, home: &Path, text: &str) -> Result<Option<String>> {
    let Some(rest) = text.trim_start().strip_prefix('/') else { return Ok(None) };
    let (name, arguments) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
    let introduce = |body: &str| Some(format!("The user ran the command /{name}. It means:\n{body}"));
    if let Some((_, path)) = command_files(workspace, home).into_iter().find(|(n, _)| n == name) {
        let text = std::fs::read_to_string(path).map_err(|e| Error::io(format!("Could not read the command /{name}"), e))?;
        let body: String = split_header(&text).1.trim().chars().take(MAX_COMMAND_CHARS).collect();
        return Ok(introduce(&body.replace("$ARGUMENTS", arguments.trim())));
    }
    if let Some(skill) = find_skills(workspace, Some(home)).into_iter().find(|s| s.name == name) {
        return Ok(introduce(&skill.load()?));
    }
    Ok(BUILT_IN.iter().find(|(n, _, _)| *n == name).and_then(|(_, _, body)| introduce(body)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_and_expands_commands() {
        let (dir, home) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        for (path, text) in [
            (".claude/commands/ship.md", "---\ndescription: Ship it\n---\nRelease $ARGUMENTS now."),
            (".claude/commands/review.md", "My own review."),
            (".homerig/skills/tidy/SKILL.md", "---\nname: tidy\ndescription: Tidy up\n---\nSort the imports."),
            (".git/HEAD", "ref: refs/heads/feature/x\n"),
            ("AGENTS.md", "Use tabs."),
        ] {
            let path = dir.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        let workspace = Workspace::open(dir.path()).unwrap();
        let info = project_info(&workspace, home.path());
        assert_eq!((info.branch.as_deref(), info.rules.as_deref()), (Some("feature/x"), Some("AGENTS.md")));
        let kind = |name: &str| info.commands.iter().find(|c| c.name == name).map(|c| c.kind);
        assert_eq!((kind("ship"), kind("tidy"), kind("init"), kind("review")), (Some("command"), Some("skill"), Some("built-in"), Some("command")));
        let expanded = |text: &str| expand(&workspace, home.path(), text).unwrap();
        assert!(expanded("/ship 1.2").unwrap().ends_with("Release 1.2 now."));
        assert!(expanded("/tidy").unwrap().contains("Sort the imports."));
        assert!(expanded("/review").unwrap().contains("My own review."));
        assert_eq!((expanded("/etc/hosts is wrong"), expanded("hello")), (None, None));
    }
}

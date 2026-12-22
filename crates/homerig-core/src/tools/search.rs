//! Finding files and text. Skips what `.gitignore` skips.

use std::path::Path;

use globset::{GlobBuilder, GlobMatcher};
use ignore::WalkBuilder;
use regex::RegexBuilder;

use crate::error::{Error, Result};
use crate::workspace::Workspace;

const MAX_FILES: usize = 200;
const MAX_MATCHES: usize = 100;
const MAX_SUGGESTED_FROM: usize = 20_000;
const MAX_SEARCHED_BYTES: u64 = 1024 * 1024;
const MAX_LINE_CHARS: usize = 240;

pub fn find_files(workspace: &Workspace, pattern: &str) -> Result<String> {
    let wanted = matcher(pattern)?;
    let found: Vec<String> = files(workspace, workspace.root()).filter(|p| wanted.is_match(p)).take(MAX_FILES + 1).collect();
    Ok(listing(found, MAX_FILES, "No files match. Try a broader pattern such as **/*name*"))
}

pub fn search_text(workspace: &Workspace, pattern: &str, folder: Option<&str>, glob: Option<&str>) -> Result<String> {
    let regex = RegexBuilder::new(pattern)
        .case_insensitive(!pattern.chars().any(char::is_uppercase))
        .build()
        .or_else(|_| RegexBuilder::new(&regex::escape(pattern)).build())
        .map_err(|e| Error::tool(format!("That pattern cannot be searched for: {e}")))?;
    let start = workspace.resolve(folder.unwrap_or("."))?;
    let only = glob.map(matcher).transpose()?;
    let hits = files(workspace, &start)
        .filter(|path| only.as_ref().is_none_or(|g| g.is_match(path)))
        .filter(|path| !crate::permission::is_secret(path))
        .flat_map(|path| {
            let text = readable(&workspace.root().join(&path)).unwrap_or_default();
            let lines = text.lines().enumerate().filter(|(_, line)| regex.is_match(line));
            lines.map(|(i, line)| {
                let shown: String = line.trim().chars().take(MAX_LINE_CHARS).collect();
                format!("{path}:{}: {shown}", i + 1)
            }).collect::<Vec<_>>()
        })
        .take(MAX_MATCHES + 1)
        .collect();
    Ok(listing(hits, MAX_MATCHES, "No matches"))
}

/// Files whose path contains `query`, those whose name starts with it first.
pub fn suggest_files(workspace: &Workspace, query: &str, limit: usize) -> Vec<String> {
    let query = query.to_lowercase();
    let rank = |path: &str| {
        let path = path.to_lowercase();
        let name = path.rsplit('/').next().unwrap_or(&path);
        (!name.starts_with(&query), !name.contains(&query), path.len())
    };
    let mut found: Vec<String> = files(workspace, workspace.root())
        .take(MAX_SUGGESTED_FROM)
        .filter(|path| path.to_lowercase().contains(&query))
        .collect();
    found.sort_by_key(|path| rank(path));
    found.truncate(limit);
    found
}

fn files<'a>(workspace: &'a Workspace, start: &Path) -> impl Iterator<Item = String> + 'a {
    WalkBuilder::new(start)
        .hidden(false)
        .require_git(false)
        .filter_entry(|entry| entry.file_name() != ".git")
        .sort_by_file_path(|a, b| a.cmp(b))
        .build()
        .filter_map(std::result::Result::ok)
        .filter(|entry| entry.file_type().is_some_and(|t| t.is_file()))
        .map(|entry| workspace.display(entry.path()))
}

fn readable(path: &Path) -> Option<String> {
    let small = std::fs::metadata(path).ok()?.len() <= MAX_SEARCHED_BYTES;
    small.then(|| std::fs::read(path).ok().and_then(|bytes| String::from_utf8(bytes).ok())).flatten()
}

/// A pattern without a folder matches at any depth, as people expect.
fn matcher(pattern: &str) -> Result<GlobMatcher> {
    let pattern = pattern.trim().trim_start_matches("./");
    let full = if pattern.contains('/') { pattern.to_string() } else { format!("**/{pattern}") };
    let glob = GlobBuilder::new(&full).case_insensitive(true).literal_separator(true).build();
    Ok(glob.map_err(|e| Error::tool(format!("That file pattern is not valid: {e}")))?.compile_matcher())
}

fn listing(mut lines: Vec<String>, limit: usize, none: &str) -> String {
    if lines.is_empty() {
        return none.to_string();
    }
    let cut = lines.len() > limit;
    lines.truncate(limit);
    lines.join("\n") + if cut { "\n(there are more; narrow the search)" } else { "" }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project() -> (tempfile::TempDir, Workspace) {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("src/deep")).unwrap();
        std::fs::create_dir(dir.path().join("target")).unwrap();
        for (path, text) in [
            (".gitignore", "target\n"),
            ("src/main.rs", "fn main() {\n    Start();\n}\n"),
            ("src/deep/util.rs", "fn start() {}\n"),
            ("target/out.rs", "fn start() {}\n"),
            (".env", "START=secret\n"),
        ] {
            std::fs::write(dir.path().join(path), text).unwrap();
        }
        let workspace = Workspace::open(dir.path()).unwrap();
        (dir, workspace)
    }

    #[test]
    fn finds_files_at_any_depth_and_skips_ignored() {
        let (_dir, ws) = project();
        assert_eq!(find_files(&ws, "*.rs").unwrap(), "src/deep/util.rs\nsrc/main.rs");
        assert_eq!(find_files(&ws, "src/*.rs").unwrap(), "src/main.rs");
    }

    #[test]
    fn searches_text_without_showing_secrets() {
        let (_dir, ws) = project();
        assert_eq!(search_text(&ws, "start", None, None).unwrap(), "src/deep/util.rs:1: fn start() {}\nsrc/main.rs:2: Start();");
        assert_eq!(search_text(&ws, "Start", None, None).unwrap(), "src/main.rs:2: Start();");
        assert_eq!(search_text(&ws, "main() {", None, Some("*.rs")).unwrap(), "src/main.rs:1: fn main() {");
    }

    #[test]
    fn suggests_files_by_name_first() {
        let dir = tempfile::tempdir().unwrap();
        for path in ["src/login.rs", "login/readme.md", "docs/old-login.md"] {
            let path = dir.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "").unwrap();
        }
        let workspace = Workspace::open(dir.path()).unwrap();
        assert_eq!(suggest_files(&workspace, "Login", 5), ["src/login.rs", "docs/old-login.md", "login/readme.md"]);
        assert_eq!(suggest_files(&workspace, "", 1).len(), 1);
    }
}

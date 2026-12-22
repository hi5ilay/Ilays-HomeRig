//! Reading files and preparing edits. Edits are only described here; the
//! agent applies them after the permission check.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};
use crate::workspace::Workspace;

const MAX_FILE_BYTES: u64 = 2 * 1024 * 1024;
const DEFAULT_LINES: usize = 400;

/// A file edit that has been worked out but not written yet.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileChange {
    pub path: String,
    /// `None` when the file is new.
    pub before: Option<String>,
    /// `None` when the file is removed, which only undo does.
    pub after: Option<String>,
}

impl FileChange {
    pub fn diff(&self) -> String {
        let before = self.before.as_deref().unwrap_or_default().replace("\r\n", "\n");
        let after = self.after.as_deref().unwrap_or_default().replace("\r\n", "\n");
        similar::TextDiff::from_lines(&before, &after).unified_diff().context_radius(3).to_string()
    }

    /// Writes the change, unless the file is no longer what it was when the
    /// change was worked out.
    pub fn apply(&self, workspace: &Workspace) -> Result<()> {
        let path = workspace.resolve(&self.path)?;
        if read_optional(&path)? != self.before {
            return Err(Error::tool(format!("{} changed in the meantime. Read it again first.", self.path)));
        }
        match &self.after {
            Some(text) => write_atomically(&path, text),
            None => std::fs::remove_file(&path).map_err(|e| Error::io(format!("Could not remove {}", self.path), e)),
        }
    }

    pub fn reversed(&self) -> Self {
        Self { path: self.path.clone(), before: self.after.clone(), after: self.before.clone() }
    }
}

pub fn write_atomically(path: &Path, text: &str) -> Result<()> {
    let fail = |e| Error::io(format!("Could not write {}", path.display()), e);
    let folder = path.parent().ok_or_else(|| Error::tool("That path has no folder"))?;
    std::fs::create_dir_all(folder).map_err(fail)?;
    // Follow a link to the real file so the link itself is kept.
    let target = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    let temporary = target.with_file_name(format!(".homerig-{}.tmp", uuid::Uuid::new_v4().simple()));
    let written = std::fs::write(&temporary, text).and_then(|()| {
        if let Ok(existing) = std::fs::metadata(&target) {
            std::fs::set_permissions(&temporary, existing.permissions())?;
        }
        std::fs::rename(&temporary, &target)
    });
    written.map_err(|e| {
        // The write already failed; a leftover temporary file is harmless.
        let _ = std::fs::remove_file(&temporary);
        fail(e)
    })
}

/// Text of a file, or `None` if it does not exist.
fn read_optional(path: &Path) -> Result<Option<String>> {
    let shown = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
    match std::fs::metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(Error::io(format!("Could not open {shown}"), e)),
        Ok(meta) if meta.is_dir() => return Err(Error::tool(format!("{shown} is a folder. Use list_dir."))),
        Ok(meta) if meta.len() > MAX_FILE_BYTES => {
            return Err(Error::tool(format!("{shown} is too large to open ({} bytes)", meta.len())));
        }
        Ok(_) => {}
    }
    let bytes = std::fs::read(path).map_err(|e| Error::io(format!("Could not read {shown}"), e))?;
    let text = String::from_utf8(bytes).map_err(|_| Error::tool(format!("{shown} is not a text file")))?;
    Ok(Some(text))
}

fn read_existing(workspace: &Workspace, given: &str) -> Result<(PathBuf, String)> {
    let path = workspace.resolve(given)?;
    let text = read_optional(&path)?
        .ok_or_else(|| Error::tool(format!("{given} does not exist. Use find_files to look for it.")))?;
    Ok((path, text))
}

pub fn read_file(workspace: &Workspace, given: &str, start: Option<usize>, count: Option<usize>) -> Result<String> {
    let (_, text) = read_existing(workspace, given)?;
    let total = text.lines().count();
    if total == 0 {
        return Ok("(the file is empty)".into());
    }
    let first = start.unwrap_or(1).max(1);
    if first > total {
        return Err(Error::tool(format!("{given} only has {total} lines")));
    }
    let shown = count.unwrap_or(DEFAULT_LINES).max(1);
    let numbered = text.lines().enumerate().skip(first - 1).take(shown);
    let body: String = numbered.map(|(i, line)| format!("{}\t{line}\n", i + 1)).collect();
    let last = (first - 1 + shown).min(total);
    let more = if last < total { format!("(lines {first}-{last} of {total}; read on from line {})", last + 1) } else { String::new() };
    Ok(body + &more)
}

pub fn list_dir(workspace: &Workspace, given: &str) -> Result<String> {
    let path = workspace.resolve(given)?;
    let entries = std::fs::read_dir(&path).map_err(|e| Error::io(format!("Could not list {given}"), e))?;
    let mut names: Vec<String> = entries
        .filter_map(std::result::Result::ok)
        .map(|entry| {
            let folder = entry.file_type().is_ok_and(|t| t.is_dir());
            format!("{}{}", entry.file_name().to_string_lossy(), if folder { "/" } else { "" })
        })
        .collect();
    names.sort_by_key(|name| (!name.ends_with('/'), name.to_lowercase()));
    Ok(if names.is_empty() { "(the folder is empty)".into() } else { names.join("\n") })
}

pub fn plan_write(workspace: &Workspace, given: &str, content: &str, has_read: bool) -> Result<FileChange> {
    let path = workspace.resolve(given)?;
    let before = read_optional(&path)?;
    if before.is_some() && !has_read {
        return Err(Error::tool(format!("{given} already exists. Read it before replacing it.")));
    }
    changed(workspace.display(&path), before, content.to_string())
}

pub fn plan_edit(workspace: &Workspace, given: &str, old: &str, new: &str, all: bool) -> Result<FileChange> {
    if old.is_empty() {
        return Err(Error::tool("old_text is empty. To create a file use write_file."));
    }
    let (path, before) = read_existing(workspace, given)?;
    let windows_lines = before.contains("\r\n");
    let text = before.replace("\r\n", "\n");
    let edited = replace(&text, &old.replace("\r\n", "\n"), &new.replace("\r\n", "\n"), all)
        .map_err(|problem| Error::tool(format!("{problem} in {given}")))?;
    let after = if windows_lines { edited.replace('\n', "\r\n") } else { edited };
    changed(workspace.display(&path), Some(before), after)
}

fn changed(path: String, before: Option<String>, after: String) -> Result<FileChange> {
    if before.as_deref() == Some(after.as_str()) {
        return Err(Error::tool(format!("That would not change {path}")));
    }
    Ok(FileChange { path, before, after: Some(after) })
}

fn replace(text: &str, old: &str, new: &str, all: bool) -> std::result::Result<String, String> {
    match text.matches(old).count() {
        0 => replace_ignoring_line_ends(text, old, new),
        1 => Ok(text.replacen(old, new, 1)),
        _ if all => Ok(text.replace(old, new)),
        n => Err(format!("old_text appears {n} times. Include more lines around it to pick one, or set replace_all")),
    }
}

/// Local models often drop or add spaces at line ends. Accepts such a match
/// only when exactly one place fits.
fn replace_ignoring_line_ends(text: &str, old: &str, new: &str) -> std::result::Result<String, String> {
    let missing = || "old_text was not found. Read the file again and copy the text exactly, without line numbers".to_string();
    let lines: Vec<&str> = text.split('\n').collect();
    let wanted: Vec<&str> = old.trim_matches('\n').split('\n').map(str::trim_end).collect();
    if wanted.iter().all(|line| line.is_empty()) {
        return Err(missing());
    }
    let fits = |start: &usize| lines[*start..*start + wanted.len()].iter().zip(&wanted).all(|(a, b)| a.trim_end() == *b);
    let places: Vec<usize> = (0..(lines.len() + 1).saturating_sub(wanted.len())).filter(fits).collect();
    let [start] = places[..] else { return Err(missing()) };
    let replacement = new.trim_matches('\n');
    let middle = (!replacement.is_empty()).then_some(replacement);
    let parts = lines[..start].iter().copied().chain(middle).chain(lines[start + wanted.len()..].iter().copied());
    Ok(parts.collect::<Vec<_>>().join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with_file(name: &str, text: &str) -> (tempfile::TempDir, Workspace) {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(name), text).unwrap();
        let workspace = Workspace::open(dir.path()).unwrap();
        (dir, workspace)
    }

    #[test]
    fn reads_a_range_and_says_where_to_continue() {
        let (_dir, ws) = with_file("a.txt", "one\ntwo\nthree\n");
        assert_eq!(read_file(&ws, "a.txt", Some(2), Some(1)).unwrap(), "2\ttwo\n(lines 2-2 of 3; read on from line 3)");
        assert!(read_file(&ws, "a.txt", Some(9), None).is_err());
        assert!(read_file(&ws, "missing.txt", None, None).is_err());
    }

    #[test]
    fn edit_applies_and_undoes() {
        let (dir, ws) = with_file("a.txt", "one\ntwo\n");
        let change = plan_edit(&ws, "a.txt", "two", "2", false).unwrap();
        assert!(change.diff().contains("-two\n+2"));
        change.apply(&ws).unwrap();
        assert_eq!(std::fs::read_to_string(dir.path().join("a.txt")).unwrap(), "one\n2\n");
        change.reversed().apply(&ws).unwrap();
        assert_eq!(std::fs::read_to_string(dir.path().join("a.txt")).unwrap(), "one\ntwo\n");
    }

    #[test]
    fn edit_keeps_windows_line_endings() {
        let (_dir, ws) = with_file("a.txt", "one\r\ntwo\r\nthree\r\n");
        let change = plan_edit(&ws, "a.txt", "one\ntwo", "1\n2", false).unwrap();
        assert_eq!(change.after.unwrap(), "1\r\n2\r\nthree\r\n");
    }

    #[test]
    fn edit_refuses_unclear_matches() {
        let (_dir, ws) = with_file("a.txt", "x\nx\n");
        assert!(plan_edit(&ws, "a.txt", "x", "y", false).unwrap_err().to_string().contains("2 times"));
        assert_eq!(plan_edit(&ws, "a.txt", "x", "y", true).unwrap().after.unwrap(), "y\ny\n");
        assert!(plan_edit(&ws, "a.txt", "nope", "y", false).is_err());
    }

    #[test]
    fn edit_forgives_spaces_at_line_ends() {
        let (_dir, ws) = with_file("a.txt", "fn a() {  \n    b();\n}\n");
        let change = plan_edit(&ws, "a.txt", "fn a() {\n    b();\n", "fn a() {\n    c();\n", false).unwrap();
        assert_eq!(change.after.unwrap(), "fn a() {\n    c();\n}\n");
    }

    #[test]
    fn apply_refuses_when_the_file_moved_on() {
        let (dir, ws) = with_file("a.txt", "one");
        let change = plan_edit(&ws, "a.txt", "one", "two", false).unwrap();
        std::fs::write(dir.path().join("a.txt"), "edited by hand").unwrap();
        assert!(change.apply(&ws).is_err());
        assert_eq!(std::fs::read_to_string(dir.path().join("a.txt")).unwrap(), "edited by hand");
    }

    #[test]
    fn new_file_is_created_with_folders_and_undone() {
        let (dir, ws) = with_file("a.txt", "one");
        let change = plan_write(&ws, "src/new.txt", "hi", false).unwrap();
        change.apply(&ws).unwrap();
        assert!(dir.path().join("src/new.txt").exists());
        change.reversed().apply(&ws).unwrap();
        assert!(!dir.path().join("src/new.txt").exists());
    }

    #[test]
    fn replacing_an_unread_file_is_refused() {
        let (_dir, ws) = with_file("a.txt", "one");
        assert!(plan_write(&ws, "a.txt", "two", false).is_err());
        assert!(plan_write(&ws, "a.txt", "two", true).is_ok());
    }

    #[test]
    fn binary_files_are_not_opened_as_text() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.bin"), [0xff, 0xfe, 0x00]).unwrap();
        let ws = Workspace::open(dir.path()).unwrap();
        assert!(read_file(&ws, "a.bin", None, None).unwrap_err().to_string().contains("not a text file"));
    }
}

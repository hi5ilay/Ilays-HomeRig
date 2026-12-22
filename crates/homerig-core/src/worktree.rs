//! Gives a chat its own copy of a Git project, so that several agents can
//! change the same project without getting in each other's way.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::error::{Error, Result};
use crate::workspace::without_verbatim;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Worktree {
    pub folder: PathBuf,
    pub branch: String,
}

/// A new branch from the last commit, checked out in a folder in `home`.
pub fn create(project: &Path, home: &Path) -> Result<Worktree> {
    let name = uuid::Uuid::new_v4().simple().to_string()[..8].to_string();
    let branch = format!("homerig/{name}");
    let folder = home.join("worktrees").join(&name);
    git(project, &["worktree", "add", "-b", &branch, &folder.to_string_lossy(), "HEAD"])?;
    Ok(Worktree { folder, branch })
}

/// Removes the copy. Git refuses while it has changes that are not
/// committed. The branch always stays.
pub fn remove(project: &Path, folder: &Path) -> Result<()> {
    git(project, &["worktree", "remove", &folder.to_string_lossy()])
}

fn git(project: &Path, arguments: &[&str]) -> Result<()> {
    let mut command = Command::new("git");
    command.args(arguments).current_dir(without_verbatim(project)).stdin(Stdio::null());
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut command, 0x0800_0000);
    let output = command.output().map_err(|e| Error::io("Git could not be started", e))?;
    if output.status.success() {
        return Ok(());
    }
    let problem = String::from_utf8_lossy(&output.stderr);
    Err(Error::tool(format!("Git says: {}", problem.trim().lines().last().unwrap_or("something went wrong"))))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn makes_a_copy_and_keeps_one_with_unsaved_work() {
        let (project, home) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        assert!(create(project.path(), home.path()).is_err(), "not a Git project");
        std::fs::write(project.path().join("a.txt"), "1").unwrap();
        let identity = ["-c", "user.name=t", "-c", "user.email=t@example.com"];
        git(project.path(), &["init", "-q"]).unwrap();
        git(project.path(), &["add", "."]).unwrap();
        git(project.path(), &[&identity[..], &["commit", "-qm", "first"]].concat()).unwrap();
        let copy = create(project.path(), home.path()).unwrap();
        assert!(copy.folder.join("a.txt").exists() && copy.branch.starts_with("homerig/"));
        std::fs::write(copy.folder.join("a.txt"), "2").unwrap();
        assert!(remove(project.path(), &copy.folder).is_err());
        std::fs::write(copy.folder.join("a.txt"), "1").unwrap();
        remove(project.path(), &copy.folder).unwrap();
        assert!(!copy.folder.exists());
    }
}

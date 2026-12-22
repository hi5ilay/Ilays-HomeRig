//! Keeps file tools inside the folder the user opened.

use std::path::{Component, Path, PathBuf};

use crate::error::{Error, Result};

#[derive(Debug, Clone)]
pub struct Workspace {
    root: PathBuf,
    /// Whether paths outside the folder are allowed too.
    open: bool,
}

impl Workspace {
    pub fn open(root: impl AsRef<Path>) -> Result<Self> {
        let root = root.as_ref();
        let canonical = root
            .canonicalize()
            .map_err(|e| Error::io(format!("Could not open the folder {}", root.display()), e))?;
        if !canonical.is_dir() {
            return Err(Error::tool(format!("{} is not a folder", root.display())));
        }
        Ok(Self { root: canonical, open: false })
    }

    /// The same folder, without keeping file tools inside it.
    pub fn unrestricted(self) -> Self {
        Self { open: true, ..self }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Resolves a path given by the model. Fails if it leads outside the
    /// folder, including through `..` or a symlink.
    pub fn resolve(&self, given: &str) -> Result<PathBuf> {
        let given = given.trim();
        if self.open && normalize(&self.strip_root(given)).is_none() {
            return Ok(self.root.join(given));
        }
        let relative = normalize(&self.strip_root(given)).ok_or_else(|| outside(given))?;
        let full = self.root.join(&relative);
        let mut existing = full.as_path();
        while existing.symlink_metadata().is_err() {
            existing = existing.parent().ok_or_else(|| outside(given))?;
        }
        let real = existing
            .canonicalize()
            .map_err(|e| Error::io(format!("Could not read {given}"), e))?;
        if !self.open && !real.starts_with(&self.root) {
            return Err(outside(given));
        }
        Ok(full)
    }

    /// The path as shown to the user and the model: relative, with `/`.
    pub fn display(&self, path: &Path) -> String {
        let shown = path.strip_prefix(&self.root).unwrap_or(path);
        let text = without_verbatim(shown).to_string_lossy().replace('\\', "/");
        if text.is_empty() { ".".into() } else { text }
    }

    fn strip_root(&self, given: &str) -> PathBuf {
        let path = PathBuf::from(given);
        if !path.is_absolute() {
            return path;
        }
        let plain_root = without_verbatim(&self.root);
        let plain_path = without_verbatim(&path);
        match plain_path.strip_prefix(&plain_root) {
            Ok(rest) => rest.to_path_buf(),
            Err(_) => path,
        }
    }
}

/// The folder in the form other programs expect: Windows shells do not
/// accept the `\\?\` prefix that `canonicalize` adds.
pub fn without_verbatim(path: &Path) -> PathBuf {
    let text = path.to_string_lossy();
    if let Some(share) = text.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{share}"));
    }
    match text.strip_prefix(r"\\?\") {
        Some(plain) => PathBuf::from(plain),
        None => path.to_path_buf(),
    }
}

/// Resolves `.` and `..` by text. `None` if the path is absolute, climbs
/// above its start, or names a Windows alternate data stream.
fn normalize(path: &Path) -> Option<PathBuf> {
    path.components().try_fold(PathBuf::new(), |done, part| match part {
        Component::CurDir => Some(done),
        Component::Normal(name) if cfg!(windows) && name.to_string_lossy().contains(':') => None,
        Component::Normal(name) => Some(done.join(name)),
        Component::ParentDir => done.parent().map(Path::to_path_buf),
        Component::RootDir | Component::Prefix(_) => None,
    })
}

fn outside(given: &str) -> Error {
    Error::tool(format!("{given} is outside the open folder. Use a path inside it."))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn workspace() -> (tempfile::TempDir, Workspace) {
        let dir = tempfile::tempdir().unwrap();
        let ws = Workspace::open(dir.path()).unwrap();
        (dir, ws)
    }

    #[test]
    fn accepts_paths_inside_including_new_files() {
        let (_dir, ws) = workspace();
        assert!(ws.resolve("src/new/file.rs").unwrap().starts_with(ws.root()));
        assert_eq!(ws.resolve("a/../b.txt").unwrap(), ws.root().join("b.txt"));
        assert_eq!(ws.resolve(".").unwrap(), ws.root());
    }

    #[test]
    fn accepts_an_absolute_path_inside_the_folder() {
        let (_dir, ws) = workspace();
        let absolute = without_verbatim(ws.root()).join("main.rs");
        assert_eq!(ws.resolve(&absolute.to_string_lossy()).unwrap(), ws.root().join("main.rs"));
    }

    #[test]
    fn rejects_paths_that_leave_the_folder() {
        let (_dir, ws) = workspace();
        for bad in ["../secret", "a/../../secret", "/etc/passwd"] {
            assert!(ws.resolve(bad).is_err(), "{bad} should be refused");
        }
    }

    #[cfg(windows)]
    #[test]
    fn rejects_other_drives_and_data_streams() {
        let (_dir, ws) = workspace();
        assert!(ws.resolve(r"C:\Windows\win.ini").is_err());
        assert!(ws.resolve("notes.txt:hidden").is_err());
    }

    #[cfg(unix)]
    #[test]
    fn rejects_a_symlink_that_leads_outside() {
        let (_dir, ws) = workspace();
        let other = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(other.path(), ws.root().join("link")).unwrap();
        assert!(ws.resolve("link/file.txt").is_err());
    }

    #[test]
    fn shows_relative_paths_with_forward_slashes() {
        let (_dir, ws) = workspace();
        assert_eq!(ws.display(&ws.root().join("src").join("a.rs")), "src/a.rs");
        assert_eq!(ws.display(ws.root()), ".");
    }
}

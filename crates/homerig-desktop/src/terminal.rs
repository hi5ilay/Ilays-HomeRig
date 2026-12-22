//! Real terminals inside the window.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

use base64::prelude::{Engine as _, BASE64_STANDARD};
use homerig_core::codex::find_program;
use homerig_core::workspace::without_verbatim;
use portable_pty::{native_pty_system, ChildKiller, CommandBuilder, MasterPty, PtySize};
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, State};

use crate::state::AppState;

struct Terminal {
    master: Box<dyn MasterPty + Send>,
    writer: Box<dyn Write + Send>,
    killer: Box<dyn ChildKiller + Send + Sync>,
    process: Option<u32>,
}

impl Terminal {
    /// Ends the program and everything it started, such as a server.
    fn end(mut self) {
        if let Some(process) = self.process {
            end_with_children(process);
        }
        let _ = self.killer.kill();
        // Windows waits here until the last output has been read, which needs
        // the window. Waiting for it while the window closes would never end.
        std::thread::spawn(move || drop(self));
    }
}

/// Keeps Windows from opening a console window for a program.
pub fn without_window(command: &mut std::process::Command) -> &mut std::process::Command {
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(command, 0x0800_0000);
    command
}

/// Elsewhere only the program itself is ended, by its own handle.
pub fn end_with_children(process: u32) {
    if cfg!(windows) {
        // It may have ended already.
        let _ = without_window(std::process::Command::new("taskkill").args(["/T", "/F", "/PID", &process.to_string()])).output();
    }
}

#[derive(Default)]
pub struct Terminals(Mutex<HashMap<String, Terminal>>);

impl Terminals {
    /// Nothing that was started here stays behind when HomeRig closes.
    pub fn close_all(&self) {
        let open = std::mem::take(&mut *self.all());
        open.into_values().for_each(Terminal::end);
    }

    fn all(&self) -> MutexGuard<'_, HashMap<String, Terminal>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct Output {
    id: String,
    /// The bytes as base64, since a chunk can end inside a character.
    data: Option<String>,
    ended: bool,
}

pub struct Launch {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub folder: PathBuf,
    pub env: Vec<(String, String)>,
}

fn text(error: impl std::fmt::Display) -> String {
    error.to_string()
}

fn size(cols: u16, rows: u16) -> PtySize {
    PtySize { cols: cols.max(2), rows: rows.max(2), pixel_width: 0, pixel_height: 0 }
}

pub fn launch(app: &AppHandle, launch: Launch, cols: u16, rows: u16) -> Result<String, String> {
    let pair = native_pty_system().openpty(size(cols, rows)).map_err(text)?;
    let mut command = CommandBuilder::new(&launch.program);
    command.args(&launch.args);
    command.cwd(without_verbatim(&launch.folder));
    for (name, value) in &launch.env {
        command.env(name, value);
    }
    let mut child = pair.slave.spawn_command(command).map_err(|e| format!("Could not start {}: {e}", launch.program.display()))?;
    drop(pair.slave);
    let mut reader = pair.master.try_clone_reader().map_err(text)?;
    let writer = pair.master.take_writer().map_err(text)?;
    let id = uuid::Uuid::new_v4().to_string();
    app.state::<AppState>().terminals.all().insert(id.clone(), Terminal { master: pair.master, writer, killer: child.clone_killer(), process: child.process_id() });
    let send = {
        let (app, id) = (app.clone(), id.clone());
        move |data: Option<String>, ended: bool| {
            if let Err(error) = app.emit("terminal", Output { id: id.clone(), data, ended }) {
                eprintln!("could not show terminal output: {error}");
            }
        }
    };
    let output = send.clone();
    std::thread::spawn(move || {
        let mut chunk = [0u8; 16 * 1024];
        while let Ok(read @ 1..) = reader.read(&mut chunk) {
            output(Some(BASE64_STANDARD.encode(&chunk[..read])), false);
        }
    });
    std::thread::spawn(move || {
        // However it ended, it is over.
        let _ = child.wait();
        send(None, true);
    });
    Ok(id)
}

fn system_shell() -> (PathBuf, Vec<String>) {
    if cfg!(windows) {
        let shell = find_program("pwsh").or_else(|| find_program("powershell")).unwrap_or_else(|| "powershell.exe".into());
        return (shell, vec!["-NoLogo".into()]);
    }
    (std::env::var_os("SHELL").map_or_else(|| "/bin/sh".into(), PathBuf::from), Vec::new())
}

/// `.cmd` and `.bat` files cannot be started by themselves.
pub fn runnable(program: PathBuf) -> (PathBuf, Vec<String>) {
    let is_script = program.extension().is_some_and(|e| e.eq_ignore_ascii_case("cmd") || e.eq_ignore_ascii_case("bat"));
    if is_script { ("cmd.exe".into(), vec!["/c".into(), program.to_string_lossy().into_owned()]) } else { (program, Vec::new()) }
}

/// Opens the shell, or the user's own Claude Code or Codex app.
#[tauri::command]
pub fn open_terminal(app: AppHandle, state: State<'_, AppState>, id: Option<String>, program: String, cols: u16, rows: u16) -> Result<String, String> {
    let (program, args) = match program.as_str() {
        "shell" => system_shell(),
        "claude" => runnable(find_program("claude").ok_or("Claude Code is not installed. Get it at https://claude.com/claude-code")?),
        "codex" => runnable(find_program("codex").ok_or("Codex is not installed. Install it with: npm install -g @openai/codex")?),
        other => return Err(format!("HomeRig cannot open {other}")),
    };
    let folder = match id {
        Some(id) => Some(state.store.load(&id).map_err(text)?.workspace),
        None => state.settings().last_folder,
    };
    let folder = folder.filter(|f| Path::is_dir(f)).or_else(|| app.path().home_dir().ok()).ok_or("There is no folder to open the shell in.")?;
    launch(&app, Launch { program, args, folder, env: Vec::new() }, cols, rows)
}

#[tauri::command]
pub fn write_terminal(state: State<'_, AppState>, id: String, data: String) -> Result<(), String> {
    let mut all = state.terminals.all();
    let terminal = all.get_mut(&id).ok_or("This shell has ended.")?;
    terminal.writer.write_all(data.as_bytes()).and_then(|()| terminal.writer.flush()).map_err(text)
}

#[tauri::command]
pub fn resize_terminal(state: State<'_, AppState>, id: String, cols: u16, rows: u16) -> Result<(), String> {
    match state.terminals.all().get(&id) {
        Some(terminal) => terminal.master.resize(size(cols, rows)).map_err(text),
        None => Ok(()),
    }
}

#[tauri::command]
pub async fn close_terminal(state: State<'_, AppState>, id: String) -> Result<(), String> {
    let closed = state.terminals.all().remove(&id);
    if let Some(terminal) = closed {
        tauri::async_runtime::spawn_blocking(|| terminal.end()).await.map_err(text)?;
    }
    Ok(())
}

//! Runs PolyStrata in the background from its own start scripts and connects
//! to it.

use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use homerig_core::keys;
use homerig_core::settings::{Connection, ConnectionKind, Settings};
use serde::Serialize;
use tauri::{AppHandle, Manager, State};
use tauri_plugin_dialog::DialogExt;
use tauri_plugin_opener::OpenerExt;

use crate::state::AppState;
use crate::terminal::{end_with_children, runnable, without_window};
use crate::commands;

const CONNECTION_ID: &str = "polystrata";

const ENGINE: &str = "strata-poly";
const LOG: &str = "polystrata.log";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
enum Phase {
    Starting,
    Ready,
    /// It ended without being asked to.
    Ended,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    script: String,
    phase: Phase,
    /// The last thing it said, if it ended.
    problem: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Installed {
    folder: PathBuf,
    /// The start scripts PolyStrata made, one for each installed model.
    scripts: Vec<String>,
    /// What HomeRig itself has started.
    status: Option<Status>,
    /// The script that runs when HomeRig opens.
    start: Option<String>,
}

struct Server {
    script: String,
    port: u16,
    child: Child,
}

/// The PolyStrata that HomeRig runs without a window.
#[derive(Default)]
pub struct Background(Mutex<Option<Server>>);

impl Background {
    fn server(&self) -> MutexGuard<'_, Option<Server>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn stop(&self) {
        let Some(mut server) = self.server().take() else { return };
        end_with_children(server.child.id());
        // It may have ended already.
        let _ = server.child.kill();
        let _ = server.child.wait();
    }

    fn status(&self, home: &Path) -> Option<Status> {
        let mut current = self.server();
        let server = current.as_mut()?;
        let has_ended = !matches!(server.child.try_wait(), Ok(None));
        let phase = if has_ended { Phase::Ended } else if answers(server.port) { Phase::Ready } else { Phase::Starting };
        let problem = has_ended.then(|| last_line(&std::fs::read(home.join(LOG)).unwrap_or_default())).flatten();
        Some(Status { script: server.script.clone(), phase, problem })
    }
}

fn answers(port: u16) -> bool {
    TcpStream::connect_timeout(&SocketAddr::from(([127, 0, 0, 1], port)), Duration::from_millis(300)).is_ok()
}

fn last_line(log: &[u8]) -> Option<String> {
    let log = String::from_utf8_lossy(log);
    // What a start script says before it waits for a key is no reason.
    let line = log.lines().map(str::trim).rfind(|line| !line.is_empty() && !line.starts_with("Press any key"))?;
    Some(line.chars().take(300).collect())
}

fn text(error: impl std::fmt::Display) -> String {
    error.to_string()
}

fn scripts(folder: &Path) -> Vec<String> {
    let names = std::fs::read_dir(folder.join("terminal")).into_iter().flatten().filter_map(|entry| entry.ok()?.file_name().into_string().ok());
    let mut names: Vec<String> = names.filter(|n| n.starts_with("run-") && (n.ends_with(".bat") || n.ends_with(".sh"))).collect();
    names.sort();
    names
}

/// The port a start script gives to the server.
fn port(script: &str) -> Option<u16> {
    let after = script.split("--port").nth(1)?;
    let digits: String = after.chars().skip_while(|c| !c.is_ascii_digit()).take_while(char::is_ascii_digit).collect();
    digits.parse().ok()
}

#[tauri::command(async)]
pub fn polystrata(state: State<'_, AppState>) -> Option<Installed> {
    let settings = state.settings();
    let folder = settings.polystrata_folder?;
    Some(Installed { scripts: scripts(&folder), folder, status: state.polystrata.status(&state.home), start: settings.polystrata_start })
}

/// Also when it was started outside HomeRig.
#[tauri::command(async)]
pub fn polystrata_runs() -> bool {
    homerig_core::hardware::is_running(ENGINE)
}

#[tauri::command]
pub async fn pick_polystrata(app: AppHandle, state: State<'_, AppState>) -> Result<Option<Settings>, String> {
    let (send, picked) = tokio::sync::oneshot::channel();
    app.dialog().file().set_title("Choose the PolyStrata folder").pick_folder(move |folder| {
        // Nobody is waiting any more only if the window was closed.
        let _ = send.send(folder);
    });
    let Some(folder) = picked.await.ok().flatten() else { return Ok(None) };
    let folder = folder.into_path().map_err(text)?;
    if scripts(&folder).is_empty() {
        return Err("There are no installed models in that folder. Choose the folder that has START-HERE.bat in it, after its setup has finished.".into());
    }
    let known = scripts(&folder);
    state.update_settings(|s| Settings { polystrata_folder: Some(folder), polystrata_start: s.polystrata_start.filter(|s| known.contains(s)), ..s }).map(Some).map_err(text)
}

/// The server gets a key that HomeRig made, so nothing has to be copied.
fn start(state: &AppState, script: &str) -> Result<Settings, String> {
    let folder = state.settings().polystrata_folder.ok_or("Choose the PolyStrata folder first.")?;
    if !scripts(&folder).iter().any(|known| known == script) {
        return Err(format!("There is no start script called {script}."));
    }
    let folder = folder.join("terminal");
    let path = folder.join(script);
    let port = port(&std::fs::read_to_string(&path).map_err(text)?).ok_or("That start script does not say which port it uses.")?;
    let mut current = state.polystrata.server();
    if current.as_mut().is_some_and(|server| matches!(server.child.try_wait(), Ok(None))) {
        return Err("HomeRig is already running PolyStrata. Stop it first.".into());
    }
    if answers(port) {
        return Err(format!("A server is already running on port {port}. Stop it first, or connect to it."));
    }
    let key = match keys::read(CONNECTION_ID).map_err(text)? {
        Some(key) => key,
        None => {
            let key = format!("homerig-{}", uuid::Uuid::new_v4().simple());
            keys::write(CONNECTION_ID, &key).map_err(text)?;
            key
        }
    };
    let log = std::fs::File::create(state.home.join(LOG)).map_err(text)?;
    let (program, args) = runnable(path);
    let mut command = Command::new(program);
    command.args(args).current_dir(folder).env("STRATA_API_KEY", key).env("PYTHONUNBUFFERED", "1");
    // Without input, a script that waits for a key ends instead.
    command.stdin(Stdio::null()).stdout(log.try_clone().map_err(text)?).stderr(log);
    let child = without_window(&mut command).spawn().map_err(|e| format!("Could not start {script}: {e}"))?;
    *current = Some(Server { script: script.to_string(), port, child });
    drop(current);
    let connection = Connection {
        id: CONNECTION_ID.into(), kind: ConnectionKind::Local, name: "PolyStrata".into(),
        base_url: format!("http://127.0.0.1:{port}/v1"), context_tokens: None,
    };
    state.update_settings(|s| commands::with_connection(s, connection)).map_err(text)
}

/// Runs what the user chose to start with HomeRig, unless it runs already.
pub fn start_with_homerig(app: AppHandle) {
    let Some(script) = app.state::<AppState>().settings().polystrata_start else { return };
    std::thread::spawn(move || {
        if homerig_core::hardware::is_running(ENGINE) {
            return;
        }
        if let Err(problem) = start(&app.state::<AppState>(), &script) {
            app.dialog().message(problem).title("PolyStrata did not start").show(|_| {});
        }
    });
}

#[tauri::command(async)]
pub fn start_polystrata(state: State<'_, AppState>, script: String) -> Result<Settings, String> {
    start(&state, &script)
}

#[tauri::command(async)]
pub fn stop_polystrata(state: State<'_, AppState>) {
    state.polystrata.stop();
}

#[tauri::command]
pub fn set_polystrata_start(state: State<'_, AppState>, script: Option<String>) -> Result<Settings, String> {
    state.update_settings(|s| Settings { polystrata_start: script, ..s }).map_err(text)
}

#[tauri::command]
pub fn open_polystrata_log(app: AppHandle, state: State<'_, AppState>) -> Result<(), String> {
    app.opener().open_path(state.home.join(LOG).to_string_lossy(), None::<&str>).map_err(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_port_in_a_start_script() {
        assert_eq!(port(r#""python.exe" "server.py" "--port" "8080""#), Some(8080));
        assert_eq!(port("server.py --engine strata"), None);
    }

    #[test]
    fn says_why_it_ended() {
        assert_eq!(last_line(b"loading\r\nout of memory\r\nPress any key to continue . . . \r\n").as_deref(), Some("out of memory"));
        assert_eq!(last_line(b"\r\n"), None);
    }
}

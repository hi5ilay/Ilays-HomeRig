//! Starts PolyStrata from its own start scripts and connects to it.

use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::time::Duration;

use homerig_core::keys;
use homerig_core::settings::{Connection, ConnectionKind, Settings};
use serde::Serialize;
use tauri::{AppHandle, State};
use tauri_plugin_dialog::DialogExt;

use crate::state::AppState;
use crate::terminal::{launch, runnable, Launch};
use crate::commands;

const CONNECTION_ID: &str = "polystrata";

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Installed {
    folder: PathBuf,
    /// The start scripts PolyStrata made, one for each installed model.
    scripts: Vec<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Started {
    terminal: String,
    settings: Settings,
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

#[tauri::command]
pub fn polystrata(state: State<'_, AppState>) -> Option<Installed> {
    let folder = state.settings().polystrata_folder?;
    Some(Installed { scripts: scripts(&folder), folder })
}

/// Also when it was started outside HomeRig.
#[tauri::command]
pub fn polystrata_runs() -> bool {
    homerig_core::hardware::is_running("strata-poly")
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
    state.update_settings(|s| Settings { polystrata_folder: Some(folder), ..s }).map(Some).map_err(text)
}

/// The server gets a key that HomeRig made, so nothing has to be copied.
#[tauri::command]
pub fn start_polystrata(app: AppHandle, state: State<'_, AppState>, script: String, cols: u16, rows: u16) -> Result<Started, String> {
    let folder = state.settings().polystrata_folder.ok_or("Choose the PolyStrata folder first.")?;
    if !scripts(&folder).contains(&script) {
        return Err(format!("There is no start script called {script}."));
    }
    let path = folder.join("terminal").join(&script);
    let port = port(&std::fs::read_to_string(&path).map_err(text)?).ok_or("That start script does not say which port it uses.")?;
    if TcpStream::connect_timeout(&SocketAddr::from(([127, 0, 0, 1], port)), Duration::from_millis(300)).is_ok() {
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
    let (program, args) = runnable(path);
    let env = vec![("STRATA_API_KEY".to_string(), key)];
    let terminal = launch(&app, Launch { program, args, folder: folder.join("terminal"), env }, cols, rows)?;
    let connection = Connection {
        id: CONNECTION_ID.into(), kind: ConnectionKind::Local, name: "PolyStrata".into(),
        base_url: format!("http://127.0.0.1:{port}/v1"), context_tokens: None,
    };
    let settings = state.update_settings(|s| commands::with_connection(s, connection)).map_err(text)?;
    Ok(Started { terminal, settings })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_port_in_a_start_script() {
        assert_eq!(port(r#""python.exe" "server.py" "--port" "8080""#), Some(8080));
        assert_eq!(port("server.py --engine strata"), None);
    }
}

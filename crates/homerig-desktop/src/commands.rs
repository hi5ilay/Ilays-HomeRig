//! What the window can ask for.

use std::time::Duration;

use futures_util::future::join_all;
use homerig_core::agent::Decision;
use homerig_core::connect;
use homerig_core::keys;
use homerig_core::permission::Mode;
use homerig_core::prompts;
use homerig_core::provider::{HttpProvider, ModelInfo};
use homerig_core::session::{Session, SessionInfo};
use homerig_core::settings::{Connection, ConnectionKind, McpServer, ModelChoice, Settings};
use homerig_core::workspace::{without_verbatim, Workspace};
use homerig_core::worktree;
use homerig_core::Error;
use serde::Serialize;
use tauri::{AppHandle, State};
use tauri_plugin_opener::OpenerExt;

use crate::accounts::{codex, image_files};
use crate::projects::with_projects;
use crate::runner::Work;
use crate::state::AppState;
use crate::view::{session_view, SessionView};
use crate::{render, runner};

type Answer<T> = Result<T, String>;

/// Where local model servers usually listen.
const KNOWN_SERVERS: [(u16, &str); 6] =
    [(8080, "Local server"), (8088, "Local server"), (11434, "Ollama"), (1234, "LM Studio"), (8000, "Local server"), (5001, "KoboldCpp")];
const DETECT_TIMEOUT: Duration = Duration::from_secs(3);

fn text(error: impl std::fmt::Display) -> String {
    error.to_string()
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Boot {
    settings: Settings,
    sessions: Vec<SessionInfo>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FoundServer {
    name: String,
    base_url: String,
    needs_key: bool,
}

#[tauri::command]
pub fn boot(state: State<'_, AppState>) -> Answer<Boot> {
    let sessions = state.store.list();
    let settings = match state.settings() {
        settings if settings.projects.is_some() => settings,
        _ => state.update_settings(|s| with_projects(s, &sessions)).map_err(text)?,
    };
    Ok(Boot { settings, sessions })
}

#[tauri::command]
pub fn sessions(state: State<'_, AppState>) -> Vec<SessionInfo> {
    state.store.list()
}

#[tauri::command]
pub async fn detect_servers() -> Vec<FoundServer> {
    let checks = KNOWN_SERVERS.map(|(port, name)| async move {
        let base_url = format!("http://127.0.0.1:{port}/v1");
        let server = HttpProvider::new(&base_url, None).ok()?;
        let name = if server.is_polystrata().await { "PolyStrata" } else { name };
        let needs_key = match tokio::time::timeout(DETECT_TIMEOUT, server.models()).await.ok()? {
            Ok(_) => false,
            Err(Error::Server { status: 401, .. }) => true,
            Err(_) => return None,
        };
        Some(FoundServer { name: name.into(), base_url, needs_key })
    });
    join_all(checks).await.into_iter().flatten().collect()
}

/// Adds a connection, or replaces the one with the same id.
pub fn with_connection(settings: Settings, connection: Connection) -> Settings {
    let known = settings.connections.iter().any(|c| c.id == connection.id);
    let connections = settings.connections.into_iter().map(|c| if c.id == connection.id { connection.clone() } else { c });
    let connections: Vec<Connection> = connections.collect();
    let added = (!known).then_some(connection);
    Settings { connections: connections.into_iter().chain(added).collect(), ..settings }
}

/// `key` is `None` when it should stay as it is.
#[tauri::command]
pub fn save_connection(state: State<'_, AppState>, connection: Connection, key: Option<String>) -> Answer<Settings> {
    if connection.kind != ConnectionKind::Codex {
        HttpProvider::new(&connection.base_url, None).map_err(text)?;
    }
    let id = if connection.id.is_empty() { uuid::Uuid::new_v4().to_string() } else { connection.id.clone() };
    let connection = Connection { id: id.clone(), name: connection.name.trim().into(), base_url: connection.base_url.trim().into(), ..connection };
    if let Some(key) = key {
        keys::write(&id, key.trim()).map_err(text)?;
    }
    state.update_settings(|s| with_connection(s, connection)).map_err(text)
}

#[tauri::command]
pub fn delete_connection(state: State<'_, AppState>, id: String) -> Answer<Settings> {
    keys::write(&id, "").map_err(text)?;
    let change = |settings: Settings| Settings {
        connections: settings.connections.into_iter().filter(|c| c.id != id).collect(),
        model: settings.model.filter(|m| m.connection_id != id),
        ..settings
    };
    state.update_settings(change).map_err(text)
}

#[tauri::command]
pub async fn list_models(state: State<'_, AppState>, connection_id: String) -> Answer<Vec<ModelInfo>> {
    let settings = state.settings();
    let connection = settings.connection(&connection_id).ok_or("That server is no longer set up.")?;
    if connection.kind == ConnectionKind::Codex {
        return codex(&state).await.map_err(text)?.models().await.map_err(text);
    }
    connect::models(connection).await.map_err(text)
}

#[tauri::command]
pub fn choose_model(state: State<'_, AppState>, choice: ModelChoice) -> Answer<Settings> {
    state.update_settings(|s| Settings { model: Some(choice), ..s }).map_err(text)
}

#[tauri::command]
pub fn set_mode(state: State<'_, AppState>, mode: Mode) -> Answer<Settings> {
    state.update_settings(|s| Settings { mode, ..s }).map_err(text)
}

#[tauri::command]
pub async fn save_mcp_servers(state: State<'_, AppState>, servers: Vec<McpServer>) -> Answer<Settings> {
    let settings = state.update_settings(|s| Settings { mcp_servers: servers, ..s }).map_err(text)?;
    state.close_external().await;
    Ok(settings)
}

#[tauri::command]
pub fn open_session(state: State<'_, AppState>, id: String) -> Answer<SessionView> {
    let session = state.store.load(&id).map_err(text)?;
    let running = state.running();
    let run = running.get(&id);
    let approval = run.and_then(|r| r.pending.as_ref()).map(|p| p.request.clone());
    Ok(session_view(&session, run.is_some(), approval))
}

/// Returns a note when the chat's own copy of the project was kept.
#[tauri::command]
pub fn delete_session(state: State<'_, AppState>, id: String) -> Answer<Option<String>> {
    if state.is_running(&id) {
        return Err("Stop this chat before deleting it.".into());
    }
    let session = state.store.load(&id);
    state.store.delete(&id).map_err(text)?;
    let Some((project, folder)) = session.ok().and_then(|s| Some((s.project?, s.workspace))) else { return Ok(None) };
    let was_kept = worktree::remove(&project, &folder).is_err();
    Ok(was_kept.then(|| format!("Its copy has changes that are not committed, so it was kept in {}", folder.display())))
}

/// Sends a message, in a new chat when `id` is `None`.
#[tauri::command]
pub fn send(app: AppHandle, state: State<'_, AppState>, id: Option<String>, message: String, images: Vec<String>, separate: bool) -> Answer<SessionInfo> {
    let message = message.trim().to_string();
    let images = image_files(&state, &images)?;
    if message.is_empty() && images.is_empty() {
        return Err("Write a message first.".into());
    }
    let mut session = match id {
        Some(id) if state.is_running(&id) => return Err("This chat is still working.".into()),
        Some(id) => state.store.load(&id).map_err(text)?,
        None => {
            let folder = state.settings().last_folder.ok_or("Pick a project folder first.")?;
            let workspace = Workspace::open(&folder).map_err(text)?;
            let folder = without_verbatim(workspace.root());
            if separate { Session::in_worktree(&folder, worktree::create(&folder, &state.home).map_err(text)?) } else { Session::new(&folder) }
        }
    };
    let workspace = Workspace::open(&session.workspace).map_err(text)?;
    if let Some(instructions) = prompts::expand(&workspace, &state.home, &message).map_err(text)? {
        session.add_note(&instructions);
    }
    let info = session.info();
    runner::start(&app, session, Work::Message(message, images))?;
    Ok(info)
}

/// Goes on with a turn that stopped or failed. Returns the chat as it is now.
#[tauri::command]
pub fn resume(app: AppHandle, state: State<'_, AppState>, id: String) -> Answer<SessionView> {
    if state.is_running(&id) {
        return Err("This chat is still working.".into());
    }
    let mut session = state.store.load(&id).map_err(text)?;
    if !session.can_resume() {
        return Err("There is nothing to resume. Send a message to go on.".into());
    }
    session.resume_turn();
    let view = session_view(&session, true, None);
    runner::start(&app, session, Work::Resume)?;
    Ok(view)
}

/// Summarizes the older part of a chat to free up context.
#[tauri::command]
pub fn compact(app: AppHandle, state: State<'_, AppState>, id: String) -> Answer<()> {
    if state.is_running(&id) {
        return Err("This chat is still working.".into());
    }
    runner::start(&app, state.store.load(&id).map_err(text)?, Work::Compact)
}

#[tauri::command]
pub fn rename_session(state: State<'_, AppState>, id: String, title: String) -> Answer<SessionInfo> {
    // Held until the end, so that the chat cannot start in between.
    let running = state.running();
    if running.contains_key(&id) {
        return Err("Wait until this chat is done, then rename it.".into());
    }
    let mut session = state.store.load(&id).map_err(text)?;
    session.rename(&title).map_err(text)?;
    state.store.save(&session).map_err(text)?;
    Ok(session.info())
}

#[tauri::command]
pub fn stop(state: State<'_, AppState>, id: String) {
    if let Some(run) = state.running().get_mut(&id) {
        run.cancel.cancel();
        run.pending = None;
    }
}

#[tauri::command]
pub fn decide(state: State<'_, AppState>, id: String, call_id: String, decision: String, answer: Option<String>) -> Answer<()> {
    let decision = match decision.as_str() {
        "once" => Decision::Once,
        "chat" => Decision::ForThisChat,
        "no" => Decision::No,
        "answer" => Decision::Answer(answer.filter(|a| !a.trim().is_empty()).ok_or("Write an answer first.")?),
        other => return Err(format!("Unknown answer {other}")),
    };
    let mut running = state.running();
    let run = running.get_mut(&id).ok_or("This chat is not waiting for an answer.")?;
    // The answer must be for the question that was on screen.
    let pending = run.pending.take_if(|p| p.request.call_id == call_id).ok_or("That question was already answered.")?;
    pending.answer.send(decision).map_err(|_| "This chat was stopped.".to_string())
}

#[tauri::command]
pub fn undo(state: State<'_, AppState>, id: String) -> Answer<SessionView> {
    // Held until the end, so that the chat cannot start in between.
    let running = state.running();
    if running.contains_key(&id) {
        return Err("Stop this chat before undoing its changes.".into());
    }
    let mut session = state.store.load(&id).map_err(text)?;
    let workspace = Workspace::open(&session.workspace).map_err(text)?;
    session.undo_last_changes(&workspace).map_err(text)?;
    state.store.save(&session).map_err(text)?;
    Ok(session_view(&session, false, None))
}

#[tauri::command]
pub fn open_link(app: AppHandle, url: String) -> Answer<()> {
    if !render::is_web_link(&url) {
        return Err("Only web links can be opened.".into());
    }
    app.opener().open_url(url, None::<&str>).map_err(text)
}

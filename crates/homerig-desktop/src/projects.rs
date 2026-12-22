//! Project folders, and what the message box can suggest for them.

use std::path::PathBuf;

use homerig_core::prompts::{project_info, ProjectInfo};
use homerig_core::session::SessionInfo;
use homerig_core::settings::Settings;
use homerig_core::tools::search::suggest_files;
use homerig_core::workspace::{without_verbatim, Workspace};
use tauri::{AppHandle, State};
use tauri_plugin_dialog::DialogExt;
use tauri_plugin_opener::OpenerExt;

use crate::state::AppState;

type Answer<T> = Result<T, String>;
const MAX_SUGGESTIONS: usize = 12;

fn text(error: impl std::fmt::Display) -> String {
    error.to_string()
}

/// Lists the folders of earlier chats the first time there is no list.
pub fn with_projects(settings: Settings, sessions: &[SessionInfo]) -> Settings {
    if settings.projects.is_some() {
        return settings;
    }
    let current = settings.last_folder.clone();
    let folders = sessions.iter().map(|s| s.workspace.clone()).chain(current.clone());
    let listed = folders.fold(Settings { projects: Some(Vec::new()), ..settings }, Settings::with_project);
    Settings { last_folder: current, ..listed }
}

#[tauri::command]
pub async fn pick_folder(app: AppHandle, state: State<'_, AppState>) -> Answer<Option<Settings>> {
    let (send, picked) = tokio::sync::oneshot::channel();
    app.dialog().file().pick_folder(move |folder| {
        // Nobody is waiting any more only if the window was closed.
        let _ = send.send(folder);
    });
    let Some(folder) = picked.await.ok().flatten() else { return Ok(None) };
    use_project(state, folder.into_path().map_err(text)?).map(Some)
}

#[tauri::command]
pub fn use_project(state: State<'_, AppState>, folder: PathBuf) -> Answer<Settings> {
    let workspace = Workspace::open(&folder).map_err(text)?;
    let folder = without_verbatim(workspace.root());
    state.update_settings(|s| s.with_project(folder)).map_err(text)
}

#[tauri::command]
pub fn remove_project(state: State<'_, AppState>, folder: PathBuf) -> Answer<Settings> {
    state.update_settings(|s| s.without_project(&folder)).map_err(text)
}

/// Shows a listed project in the file manager.
#[tauri::command]
pub fn show_project(app: AppHandle, state: State<'_, AppState>, folder: PathBuf) -> Answer<()> {
    if !state.settings().projects.unwrap_or_default().contains(&folder) {
        return Err("That folder is not one of your projects.".into());
    }
    app.opener().open_path(folder.to_string_lossy(), None::<&str>).map_err(text)
}

/// About the folder of a chat, or the current project when there is none.
fn workspace(state: &AppState, id: Option<&str>) -> Answer<Option<Workspace>> {
    let folder = match id {
        Some(id) => Some(state.store.load(id).map_err(text)?.workspace),
        None => state.settings().last_folder,
    };
    folder.map(|f| Workspace::open(&f)).transpose().map_err(text)
}

#[tauri::command]
pub fn project(state: State<'_, AppState>, id: Option<String>) -> Answer<Option<ProjectInfo>> {
    Ok(workspace(&state, id.as_deref())?.map(|w| project_info(&w, &state.home)))
}

#[tauri::command]
pub async fn suggest(state: State<'_, AppState>, id: Option<String>, query: String) -> Answer<Vec<String>> {
    let Some(workspace) = workspace(&state, id.as_deref())? else { return Ok(Vec::new()) };
    let search = tauri::async_runtime::spawn_blocking(move || suggest_files(&workspace, &query, MAX_SUGGESTIONS));
    search.await.map_err(text)
}

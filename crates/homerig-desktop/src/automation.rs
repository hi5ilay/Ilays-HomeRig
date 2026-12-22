//! Web access, hooks, the sandbox, schedules and voice typing.

use std::time::Duration;

use homerig_core::codex::find_program;
use homerig_core::keys;
use homerig_core::schedule::Schedule;
use homerig_core::session::{now_ms, Session};
use homerig_core::settings::{Hook, Settings, WebSettings};
use homerig_core::web::SEARCH_KEY;
use homerig_core::workspace::{without_verbatim, Workspace};
use tauri::{AppHandle, Emitter, Manager, State};

use crate::runner::{self, Work};
use crate::state::AppState;

type Answer<T> = Result<T, String>;
const CHECK_SCHEDULES: Duration = Duration::from_secs(15);

fn text(error: impl std::fmt::Display) -> String {
    error.to_string()
}

/// `key` is `None` when it should stay as it is.
#[tauri::command]
pub async fn save_web(state: State<'_, AppState>, web: WebSettings, key: Option<String>) -> Answer<Settings> {
    if let Some(key) = key {
        keys::write(SEARCH_KEY, key.trim()).map_err(text)?;
    }
    let settings = state.update_settings(|s| Settings { web, ..s }).map_err(text)?;
    state.close_external().await;
    Ok(settings)
}

#[tauri::command]
pub fn save_hooks(state: State<'_, AppState>, hooks: Vec<Hook>) -> Answer<Settings> {
    if hooks.iter().any(|h| h.command.trim().is_empty()) {
        return Err("A hook needs a command.".into());
    }
    state.update_settings(|s| Settings { hooks, ..s }).map_err(text)
}

#[tauri::command]
pub fn set_sandbox(state: State<'_, AppState>, on: bool) -> Answer<Settings> {
    if on && find_program("codex").is_none() {
        return Err("The sandbox comes with Codex. Install it with: npm install -g @openai/codex".into());
    }
    state.update_settings(|s| Settings { sandbox: on, ..s }).map_err(text)
}

#[tauri::command]
pub fn save_schedules(state: State<'_, AppState>, schedules: Vec<Schedule>) -> Answer<Settings> {
    schedules.iter().try_for_each(Schedule::check).map_err(text)?;
    let numbered = |s: Schedule| if s.id.is_empty() { Schedule { id: uuid::Uuid::new_v4().to_string(), last_ms: now_ms(), ..s } } else { s };
    let schedules = schedules.into_iter().map(numbered).collect();
    state.update_settings(|s| Settings { schedules, ..s }).map_err(text)
}

#[tauri::command]
pub fn run_schedule(app: AppHandle, state: State<'_, AppState>, id: String) -> Answer<()> {
    let schedule = state.settings().schedules.into_iter().find(|s| s.id == id).ok_or("That schedule is gone.")?;
    start_schedule(&app, &schedule)
}

/// Starts what is due, for as long as HomeRig is open.
pub async fn watch_schedules(app: AppHandle) {
    loop {
        tokio::time::sleep(CHECK_SCHEDULES).await;
        let now = chrono::Local::now();
        for schedule in app.state::<AppState>().settings().schedules.iter().filter(|s| s.is_due(now)) {
            if let Err(problem) = start_schedule(&app, schedule) {
                tell(&app, "problem", format!("{} did not start. {problem}", schedule.name));
            }
        }
    }
}

fn start_schedule(app: &AppHandle, schedule: &Schedule) -> Answer<()> {
    // Noted first, so that a schedule that fails is not tried all the time.
    let ran = |s: Schedule| if s.id == schedule.id { Schedule { last_ms: now_ms(), ..s } } else { s };
    let state = app.state::<AppState>();
    state.update_settings(|s| Settings { schedules: s.schedules.into_iter().map(ran).collect(), ..s }).map_err(text)?;
    let workspace = Workspace::open(&schedule.folder).map_err(text)?;
    let mut session = Session::new(&without_verbatim(workspace.root()));
    session.rename(&schedule.name).map_err(text)?;
    let info = session.info();
    runner::start(app, session, Work::Message(schedule.prompt.clone(), Vec::new()))?;
    tell(app, "scheduled", info);
    Ok(())
}

fn tell(app: &AppHandle, event: &str, payload: impl serde::Serialize + Clone) {
    if let Err(error) = app.emit(event, payload) {
        eprintln!("the window could not be told: {error}");
    }
}

/// Opens the voice typing of Windows for the message box.
#[tauri::command]
pub fn dictate() -> Answer<()> {
    #[cfg(windows)]
    {
        use windows::Win32::UI::Input::KeyboardAndMouse as keyboard;
        let key = |key: keyboard::VIRTUAL_KEY, is_up: bool| {
            let flags = if is_up { keyboard::KEYEVENTF_KEYUP } else { Default::default() };
            let input = keyboard::KEYBDINPUT { wVk: key, dwFlags: flags, ..Default::default() };
            keyboard::INPUT { r#type: keyboard::INPUT_KEYBOARD, Anonymous: keyboard::INPUT_0 { ki: input } }
        };
        let (windows, h) = (keyboard::VK_LWIN, keyboard::VK_H);
        let keys = [key(windows, false), key(h, false), key(h, true), key(windows, true)];
        // SAFETY: the list is complete and lives until the call returns.
        let sent = unsafe { keyboard::SendInput(&keys, size_of::<keyboard::INPUT>() as i32) };
        if sent as usize == keys.len() { Ok(()) } else { Err("Voice typing could not be opened. Press Windows+H instead.".into()) }
    }
    #[cfg(not(windows))]
    Err("Voice typing works on Windows only.".into())
}

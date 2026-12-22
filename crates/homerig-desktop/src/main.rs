#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod commands;
mod keys;
mod monitor;
mod projects;
mod render;
mod runner;
mod state;
mod view;

use std::path::PathBuf;

use homerig_core::settings::Settings;
use tauri::Manager;

use state::AppState;

fn main() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .setup(|app| {
            let home = match std::env::var_os("HOMERIG_HOME") {
                Some(folder) => PathBuf::from(folder),
                None => app.path().app_data_dir()?,
            };
            let settings = Settings::load(&home)?;
            app.manage(AppState::new(home, settings));
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::boot,
            commands::sessions,
            commands::detect_servers,
            commands::save_connection,
            commands::delete_connection,
            commands::list_models,
            commands::choose_model,
            commands::set_mode,
            commands::save_mcp_servers,
            projects::pick_folder,
            projects::use_project,
            projects::remove_project,
            projects::show_project,
            projects::project,
            projects::suggest,
            monitor::hardware,
            monitor::engine,
            commands::compact,
            commands::rename_session,
            commands::open_session,
            commands::delete_session,
            commands::send,
            commands::stop,
            commands::decide,
            commands::undo,
            commands::open_link,
        ])
        .run(tauri::generate_context!())
        .expect("failed to start HomeRig");
}

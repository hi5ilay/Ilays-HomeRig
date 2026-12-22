#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod accounts;
mod automation;
mod commands;
mod monitor;
mod polystrata;
mod projects;
mod recorder;
mod render;
mod runner;
mod state;
mod terminal;
mod view;
mod voice;
mod whisper;

use homerig_core::settings::{home_folder, Settings};
use tauri::{Manager, RunEvent};

use state::AppState;

fn main() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .setup(|app| {
            let home = home_folder().ok_or("The folder for HomeRig's data was not found.")?;
            let settings = Settings::load(&home)?;
            app.manage(AppState::new(home, settings));
            polystrata::start_with_homerig(app.handle().clone());
            tauri::async_runtime::spawn(automation::watch_schedules(app.handle().clone()));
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
            automation::save_web,
            automation::save_hooks,
            automation::set_sandbox,
            automation::save_schedules,
            automation::run_schedule,
            voice::voice_models,
            voice::use_voice_model,
            voice::delete_voice_model,
            voice::set_voice_language,
            voice::start_listening,
            voice::stop_listening,
            voice::cancel_listening,
            accounts::codex_account,
            accounts::codex_sign_in,
            accounts::usage,
            accounts::set_options,
            accounts::save_image,
            polystrata::polystrata,
            polystrata::polystrata_runs,
            polystrata::pick_polystrata,
            polystrata::start_polystrata,
            polystrata::stop_polystrata,
            polystrata::set_polystrata_start,
            polystrata::open_polystrata_log,
            terminal::open_terminal,
            terminal::write_terminal,
            terminal::resize_terminal,
            terminal::close_terminal,
            commands::compact,
            commands::rename_session,
            commands::open_session,
            commands::delete_session,
            commands::send,
            commands::resume,
            commands::stop,
            commands::decide,
            commands::undo,
            commands::open_link,
        ])
        .build(tauri::generate_context!())
        .expect("failed to start HomeRig")
        .run(|app, event| {
            if matches!(event, RunEvent::Exit) {
                let state = app.state::<AppState>();
                state.terminals.close_all();
                state.polystrata.stop();
                tauri::async_runtime::block_on(state.close_external());
            }
        });
}

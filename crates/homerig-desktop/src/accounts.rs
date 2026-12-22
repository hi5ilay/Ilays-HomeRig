//! The user's Codex app, and what has been used so far.

use std::path::PathBuf;
use std::sync::Arc;

use base64::prelude::{Engine as _, BASE64_STANDARD};
use homerig_core::codex::{Account, Codex};
use homerig_core::settings::Settings;
use homerig_core::types::ModelOptions;
use homerig_core::usage::{self, UsageReport};
use tauri::{AppHandle, State};
use tauri_plugin_opener::OpenerExt;

use crate::state::AppState;

type Answer<T> = Result<T, String>;
const MAX_IMAGE_BYTES: usize = 15 * 1024 * 1024;

fn text(error: impl std::fmt::Display) -> String {
    error.to_string()
}

/// The running Codex app, started when it is needed.
pub async fn codex(state: &AppState) -> homerig_core::Result<Arc<Codex>> {
    let mut current = state.codex.lock().await;
    if let Some(codex) = current.as_ref().filter(|c| c.is_running()) {
        return Ok(codex.clone());
    }
    let started = Arc::new(Codex::start().await?);
    *current = Some(started.clone());
    Ok(started)
}

#[tauri::command]
pub async fn codex_account(state: State<'_, AppState>) -> Answer<Account> {
    codex(&state).await.map_err(text)?.account().await.map_err(text)
}

#[tauri::command]
pub async fn codex_sign_in(app: AppHandle, state: State<'_, AppState>) -> Answer<()> {
    let page = codex(&state).await.map_err(text)?.sign_in().await.map_err(text)?;
    if !page.starts_with("https://auth.openai.com/") {
        return Err("Codex gave an unexpected sign-in page, so it was not opened.".into());
    }
    app.opener().open_url(page, None::<&str>).map_err(text)
}

#[tauri::command]
pub fn usage(state: State<'_, AppState>, since_ms: u64) -> Answer<UsageReport> {
    usage::report(&state.home, since_ms).map_err(text)
}

#[tauri::command]
pub fn set_options(state: State<'_, AppState>, options: ModelOptions) -> Answer<Settings> {
    let fits = |value: Option<f64>, top: f64| value.is_none_or(|v| (0.0..=top).contains(&v));
    if !fits(options.temperature, 2.0) || !fits(options.top_p, 1.0) {
        return Err("Temperature goes from 0 to 2, and top P from 0 to 1.".into());
    }
    state.update_settings(|s| Settings { options, ..s }).map_err(text)
}

/// Keeps a picture for a message and returns its name.
#[tauri::command]
pub fn save_image(state: State<'_, AppState>, kind: String, data: String) -> Answer<String> {
    let ending = match kind.as_str() {
        "image/png" => "png",
        "image/jpeg" => "jpg",
        "image/webp" => "webp",
        "image/gif" => "gif",
        _ => return Err("Only PNG, JPEG, WebP and GIF pictures can be added.".into()),
    };
    let bytes = BASE64_STANDARD.decode(data).map_err(text)?;
    if bytes.len() > MAX_IMAGE_BYTES {
        return Err("That picture is larger than 15 MB.".into());
    }
    let folder = state.home.join("images");
    std::fs::create_dir_all(&folder).map_err(text)?;
    let name = format!("{}.{ending}", uuid::Uuid::new_v4());
    std::fs::write(folder.join(&name), bytes).map_err(text)?;
    Ok(name)
}

/// Turns names from `save_image` into files. Anything else is refused.
pub fn image_files(state: &AppState, names: &[String]) -> Answer<Vec<PathBuf>> {
    names.iter().map(|name| {
        let is_plain = name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.'));
        let path = state.home.join("images").join(name);
        if is_plain && path.is_file() { Ok(path) } else { Err("A picture is missing. Add it again.".to_string()) }
    }).collect()
}

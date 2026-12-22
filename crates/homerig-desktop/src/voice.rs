//! Typing with the voice: records while the user speaks, and has Whisper
//! write it down on this computer.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError};

use homerig_core::settings::{Settings, VoiceSettings};
use serde::Serialize;
use tauri::async_runtime::{spawn_blocking, JoinHandle};
use tauri::{AppHandle, Emitter, State};
use whisper_rs::WhisperContext;

use crate::recorder::Recorder;
use crate::state::AppState;
use crate::whisper::{load, model, transcribe, Model, MODELS};

type Answer<T> = Result<T, String>;

/// Names that Whisper does not know and would spell some other way.
const WORDS: &str = "HomeRig, PolyStrata, Codex, Claude, Git, GitHub, README, Rust, Cargo, Clippy, JavaScript, Python, API, MCP";

#[derive(Default)]
pub struct Voice {
    listening: Mutex<Option<Listening>>,
    is_downloading: AtomicBool,
}

struct Listening {
    recorder: Recorder,
    /// Loads while the user speaks, so that there is less to wait for.
    model: JoinHandle<Answer<WhisperContext>>,
}

impl Voice {
    fn take(&self) -> Option<Listening> {
        self.listening.lock().unwrap_or_else(PoisonError::into_inner).take()
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VoiceModel {
    id: &'static str,
    name: &'static str,
    about: &'static str,
    bytes: u64,
    is_installed: bool,
    is_chosen: bool,
}

/// The model that was picked or, without a pick, the only one there is.
fn chosen(voice: &VoiceSettings, home: &Path) -> Option<&'static Model> {
    let is_installed = |m: &&Model| m.file(voice.detect_language).is_installed(home);
    if let Some(id) = &voice.model {
        return model(id).filter(is_installed);
    }
    let mut installed = MODELS.iter().filter(is_installed);
    installed.next().filter(|_| installed.next().is_none())
}

#[tauri::command]
pub fn voice_models(state: State<'_, AppState>) -> Vec<VoiceModel> {
    let voice = state.settings().voice;
    let chosen = chosen(&voice, &state.home).map(|m| m.id);
    let shown = |m: &'static Model| {
        let file = m.file(voice.detect_language);
        VoiceModel { id: m.id, name: m.name, about: m.about, bytes: file.bytes, is_installed: file.is_installed(&state.home), is_chosen: chosen == Some(m.id) }
    };
    MODELS.iter().map(shown).collect()
}

/// Downloads the model if it is not here yet, and uses it from now on.
#[tauri::command]
pub async fn use_voice_model(app: AppHandle, state: State<'_, AppState>, id: String) -> Answer<Settings> {
    let file = model(&id).ok_or("That voice model is not known.")?.file(state.settings().voice.detect_language);
    if !file.is_installed(&state.home) {
        if state.voice.is_downloading.swap(true, Ordering::AcqRel) {
            return Err("Another voice model is being downloaded.".into());
        }
        let progress = |done: u64| {
            if let Err(error) = app.emit("voice-download", (&id, done * 100 / file.bytes)) {
                eprintln!("the window could not be told: {error}");
            }
        };
        let result = file.download(&state.home, progress).await;
        state.voice.is_downloading.store(false, Ordering::Release);
        result?;
    }
    state.update_settings(|s| Settings { voice: VoiceSettings { model: Some(id), ..s.voice }, ..s }).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn delete_voice_model(state: State<'_, AppState>, id: String) -> Answer<()> {
    let file = model(&id).ok_or("That voice model is not known.")?.file(state.settings().voice.detect_language);
    std::fs::remove_file(file.path(&state.home)).map_err(|e| format!("The model could not be deleted: {e}"))
}

#[tauri::command]
pub fn set_voice_language(state: State<'_, AppState>, detect: bool) -> Answer<Settings> {
    state.update_settings(|s| Settings { voice: VoiceSettings { detect_language: detect, ..s.voice }, ..s }).map_err(|e| e.to_string())
}

/// Returns `false` when there is no voice model to use yet.
#[tauri::command]
pub async fn start_listening(app: AppHandle, state: State<'_, AppState>) -> Answer<bool> {
    let voice = state.settings().voice;
    let Some(model) = chosen(&voice, &state.home) else { return Ok(false) };
    let path: PathBuf = model.file(voice.detect_language).path(&state.home);
    let mut listening = state.voice.listening.lock().unwrap_or_else(PoisonError::into_inner);
    if listening.is_none() {
        // Said before the user speaks, not after.
        model.check_memory()?;
        // A lost loudness reading does not matter; the next one follows.
        let recorder = Recorder::start(move |level| drop(app.emit("voice-level", level)))?;
        *listening = Some(Listening { recorder, model: spawn_blocking(move || model.check_memory().and_then(|()| load(&path))) });
    }
    Ok(true)
}

#[tauri::command]
pub async fn stop_listening(state: State<'_, AppState>) -> Answer<String> {
    let Listening { recorder, model } = state.voice.take().ok_or("Nothing is being recorded.")?;
    let settings = state.settings();
    let project = settings.last_folder.as_ref().and_then(|f| f.file_name()).map(|n| format!(", {}", n.to_string_lossy())).unwrap_or_default();
    let model = model.await.map_err(|e| e.to_string())??;
    // The model is dropped at the end, which frees its memory.
    let write = move || transcribe(&model, &recorder.finish(), settings.voice.detect_language, &format!("{WORDS}{project}."));
    spawn_blocking(write).await.map_err(|e| e.to_string())?
}

/// Throws the recording away.
#[tauri::command]
pub fn cancel_listening(state: State<'_, AppState>) {
    drop(state.voice.take());
}

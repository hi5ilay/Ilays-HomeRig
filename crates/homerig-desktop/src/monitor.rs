//! Live numbers for the dashboard.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use homerig_core::engine::EngineStats;
use homerig_core::connect;
use homerig_core::hardware::{read_sensors, Hardware, HardwareMonitor, Sensors};
use homerig_core::settings::ConnectionKind;
use tauri::{AppHandle, Manager, State};

use crate::state::AppState;

/// How long to wait before looking for a missing sensor program again.
const SENSOR_RETRY: Duration = Duration::from_secs(20);

#[derive(Default)]
pub struct Monitor {
    /// Started the first time it is needed.
    hardware: Arc<Mutex<Option<HardwareMonitor>>>,
    client: reqwest::Client,
    sensors_missing_since: Mutex<Option<Instant>>,
}

impl Monitor {
    async fn sensors(&self) -> Option<Sensors> {
        let missing = *self.sensors_missing_since.lock().unwrap_or_else(PoisonError::into_inner);
        if missing.is_some_and(|since| since.elapsed() < SENSOR_RETRY) {
            return None;
        }
        let sensors = read_sensors(&self.client).await;
        *self.sensors_missing_since.lock().unwrap_or_else(PoisonError::into_inner) = sensors.is_none().then(Instant::now);
        sensors
    }
}

#[tauri::command]
pub async fn hardware(app: AppHandle) -> Result<Hardware, String> {
    let state = app.state::<AppState>();
    let shared = state.monitor.hardware.clone();
    let sample = tauri::async_runtime::spawn_blocking(move || {
        let mut monitor = shared.lock().unwrap_or_else(PoisonError::into_inner);
        let mut started = match monitor.take() {
            Some(running) => running,
            None => HardwareMonitor::start().map_err(|e| e.to_string())?,
        };
        let sample = started.sample();
        *monitor = Some(started);
        Ok::<_, String>(sample)
    });
    let (sample, sensors) = tokio::join!(sample, state.monitor.sensors());
    let hardware = sample.map_err(|e| format!("The hardware could not be read: {e}"))??;
    Ok(Hardware { sensors: sensors.unwrap_or_default(), ..hardware })
}

/// `None` when no model is picked, or its server reports nothing.
#[tauri::command]
pub async fn engine(state: State<'_, AppState>) -> Result<Option<EngineStats>, String> {
    let settings = state.settings();
    let Some(connection) = settings.model.as_ref().and_then(|m| settings.connection(&m.connection_id)) else { return Ok(None) };
    if connection.kind != ConnectionKind::Local {
        return Ok(None);
    }
    connect::server(connection).map_err(|e| e.to_string())?.engine_stats().await.map_err(|e| e.to_string())
}

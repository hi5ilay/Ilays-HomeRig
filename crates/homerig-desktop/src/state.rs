//! Everything the app keeps while it is open.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use homerig_core::agent::{ApprovalRequest, Decision};
use homerig_core::codex::Codex;
use homerig_core::mcp::ExternalTools;
use homerig_core::session::SessionStore;
use homerig_core::settings::Settings;
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

use crate::monitor::Monitor;
use crate::polystrata::Background;
use crate::terminal::Terminals;
use crate::voice::Voice;

pub struct Pending {
    pub request: ApprovalRequest,
    pub answer: oneshot::Sender<Decision>,
}

/// A chat the agent is working on right now.
pub struct Running {
    pub cancel: CancellationToken,
    pub pending: Option<Pending>,
}

pub struct AppState {
    pub home: PathBuf,
    pub store: SessionStore,
    pub monitor: Monitor,
    pub terminals: Terminals,
    pub polystrata: Background,
    pub voice: Voice,
    /// Started the first time it is needed.
    pub codex: tokio::sync::Mutex<Option<Arc<Codex>>>,
    settings: Mutex<Settings>,
    running: Mutex<HashMap<String, Running>>,
    /// Started the first time they are needed.
    pub external: tokio::sync::Mutex<Option<Vec<Arc<dyn ExternalTools>>>>,
}

impl AppState {
    pub fn new(home: PathBuf, settings: Settings) -> Self {
        Self {
            store: SessionStore::new(&home),
            home,
            monitor: Monitor::default(),
            terminals: Terminals::default(),
            polystrata: Background::default(),
            voice: Voice::default(),
            codex: tokio::sync::Mutex::default(),
            settings: Mutex::new(settings),
            running: Mutex::default(),
            external: tokio::sync::Mutex::default(),
        }
    }

    pub fn settings(&self) -> Settings {
        lock(&self.settings).clone()
    }

    /// Saves changed settings. They only take effect if saving worked.
    pub fn update_settings(&self, change: impl FnOnce(Settings) -> Settings) -> homerig_core::Result<Settings> {
        let mut current = lock(&self.settings);
        let next = change(current.clone());
        next.save(&self.home)?;
        *current = next.clone();
        Ok(next)
    }

    /// Ends the browser and the MCP servers. The next message starts them
    /// again.
    pub async fn close_external(&self) {
        for tools in self.external.lock().await.take().unwrap_or_default() {
            tools.close().await;
        }
    }

    pub fn running(&self) -> MutexGuard<'_, HashMap<String, Running>> {
        lock(&self.running)
    }

    pub fn is_running(&self, id: &str) -> bool {
        self.running().contains_key(id)
    }
}

/// A panic elsewhere must not make the whole app unusable.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

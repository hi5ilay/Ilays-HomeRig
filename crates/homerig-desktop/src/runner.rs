//! Runs the agent for a chat and passes what happens on to the window.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use homerig_core::agent::{Agent, ApprovalRequest, Decision, Event, Observer, TurnOptions};
use homerig_core::context::DEFAULT_CONTEXT_TOKENS;
use homerig_core::mcp::{ExternalTools, McpClient};
use homerig_core::provider::HttpProvider;
use homerig_core::session::Session;
use homerig_core::settings::{Connection, ModelChoice, Settings};
use homerig_core::Error;
use tauri::{AppHandle, Emitter, Manager};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

use crate::keys;
use crate::render::markdown;
use crate::state::{AppState, Pending, Running};
use crate::view::{Envelope, Update};

const REDRAW: Duration = Duration::from_millis(60);

struct WindowObserver {
    app: AppHandle,
    session_id: String,
    last_draw: Mutex<Option<Instant>>,
}

impl WindowObserver {
    fn send(&self, update: Update) {
        let envelope = Envelope { session_id: self.session_id.clone(), update };
        if let Err(error) = self.app.emit("update", envelope) {
            eprintln!("could not update the window: {error}");
        }
    }

    fn draw_is_due(&self) -> bool {
        let mut last = self.last_draw.lock().unwrap_or_else(PoisonError::into_inner);
        let due = last.is_none_or(|at| at.elapsed() >= REDRAW);
        if due {
            *last = Some(Instant::now());
        }
        due
    }
}

#[async_trait]
impl Observer for WindowObserver {
    fn event(&self, event: Event) {
        match event {
            Event::Reply { content, reasoning } => {
                if self.draw_is_due() {
                    self.send(Update::Reply { html: markdown(&content, false), reasoning, done: false });
                }
            }
            Event::ReplyDone { content, reasoning } => {
                self.send(Update::Reply { html: markdown(&content, true), reasoning, done: true });
            }
            event => self.send(Update::Agent { event }),
        }
    }

    async fn approve(&self, request: ApprovalRequest) -> Decision {
        let (answer, wait) = oneshot::channel();
        {
            let state = self.app.state::<AppState>();
            let mut running = state.running();
            let Some(run) = running.get_mut(&self.session_id) else { return Decision::No };
            run.pending = Some(Pending { request: request.clone(), answer });
        }
        self.send(Update::Approval { request });
        // The sender only disappears when the chat is stopped.
        wait.await.unwrap_or(Decision::No)
    }
}

pub fn provider(connection: &Connection) -> Result<HttpProvider, String> {
    HttpProvider::new(&connection.base_url, keys::read(&connection.id)?).map_err(|e| e.to_string())
}

/// What a chat is started for.
pub enum Work {
    Message(String),
    Compact,
}

/// Starts the work and returns at once. The window hears the rest as updates.
pub fn start(app: &AppHandle, session: Session, work: Work) -> Result<(), String> {
    let state = app.state::<AppState>();
    let settings = state.settings();
    let choice = settings.model.clone().ok_or("Pick a model first.")?;
    let connection = settings.connection(&choice.connection_id).cloned().ok_or("Pick a model first.")?;
    let cancel = CancellationToken::new();
    {
        let mut running = state.running();
        if running.contains_key(&session.id) {
            return Err("This chat is still working.".into());
        }
        running.insert(session.id.clone(), Running { cancel: cancel.clone(), pending: None });
    }
    let observer = Arc::new(WindowObserver { app: app.clone(), session_id: session.id.clone(), last_draw: Mutex::default() });
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let id = session.id.clone();
        let work = run(app.clone(), observer.clone(), session, work, settings, connection, choice, cancel);
        // Its own task, so that a crash still ends the run in the window.
        let result = tauri::async_runtime::spawn(work).await;
        app.state::<AppState>().running().remove(&id);
        let error = match result {
            Ok(Ok(()) | Err(Error::Cancelled)) => None,
            Ok(Err(error)) => Some(error.to_string()),
            Err(crash) => Some(format!("Something went wrong inside HomeRig: {crash}")),
        };
        observer.send(Update::Finished { error });
    });
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn run(
    app: AppHandle,
    observer: Arc<WindowObserver>,
    mut session: Session,
    work: Work,
    settings: Settings,
    connection: Connection,
    choice: ModelChoice,
    cancel: CancellationToken,
) -> homerig_core::Result<()> {
    let state = app.state::<AppState>();
    let provider = provider(&connection).map_err(Error::Tool)?;
    let prepare = async {
        provider.ensure_loaded(&choice.model).await?;
        let reported = provider.context_tokens(&choice.model).await;
        let external = external_tools(&state, &settings, &observer).await;
        Ok::<_, Error>((connection.context_tokens.or(reported).unwrap_or(DEFAULT_CONTEXT_TOKENS), external))
    };
    let prepared = tokio::select! {
        biased;
        _ = cancel.cancelled() => Err(Error::Cancelled),
        prepared = prepare => prepared,
    };
    let (context_tokens, external) = match prepared {
        Ok(prepared) => prepared,
        Err(error) => {
            // Keep what the user wrote, so nothing has to be typed again.
            if let Work::Message(text) = &work {
                session.begin_turn(text);
                state.store.save(&session)?;
            }
            return Err(error);
        }
    };
    let agent = Agent {
        provider: Arc::new(provider),
        observer,
        external,
        store: state.store.clone(),
        home: Some(state.home.clone()),
    };
    let options = TurnOptions { model: choice.model, mode: settings.mode, context_tokens };
    match work {
        Work::Message(text) => agent.run_turn(&mut session, &text, &options, &cancel).await,
        Work::Compact => agent.compact(&mut session, &options, &cancel).await,
    }
}

async fn external_tools(state: &AppState, settings: &Settings, observer: &WindowObserver) -> Vec<Arc<dyn ExternalTools>> {
    let mut started = state.external.lock().await;
    if let Some(tools) = &*started {
        return tools.clone();
    }
    let mut tools: Vec<Arc<dyn ExternalTools>> = Vec::new();
    for server in &settings.mcp_servers {
        match McpClient::start(server).await {
            Ok(client) => tools.push(Arc::new(client)),
            Err(error) => observer.event(Event::Notice { text: error.to_string() }),
        }
    }
    *started = Some(tools.clone());
    tools
}

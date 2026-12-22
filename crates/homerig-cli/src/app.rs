//! Picks the model, runs single tasks and holds the chat.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use homerig_core::agent::{Agent, TurnOptions};
use homerig_core::codex::Codex;
use homerig_core::codex_turn::CodexTurn;
use homerig_core::connect::{extra_tools, models, open_model};
use homerig_core::prompts;
use homerig_core::provider::ModelInfo;
use homerig_core::session::{Session, SessionStore};
use homerig_core::settings::{home_folder, Connection, ConnectionKind, ModelChoice, Settings};
use homerig_core::workspace::{without_verbatim, Workspace};
use homerig_core::{Error, Result};
use tokio_util::sync::CancellationToken;

use crate::screen::{read_line, Screen};
use crate::Args;

struct App {
    home: PathBuf,
    settings: Settings,
    store: SessionStore,
    codex: Option<Codex>,
    screen: Arc<Screen>,
}

pub async fn run(args: Args) -> Result<()> {
    let home = home_folder().ok_or_else(|| Error::tool("The folder for HomeRig's data was not found."))?;
    let settings = Settings::load(&home)?;
    let mut app = App { store: SessionStore::new(&home), home, settings, codex: None, screen: Arc::new(Screen::new()) };
    if args.models {
        return app.list_models().await;
    }
    if let Some(name) = &args.model {
        app.pick(name).await?;
    }
    if app.settings.model.is_none() {
        return Err(Error::tool("No model is picked. See them with: homerig --models\nThen use one with: homerig --model <name>"));
    }
    if let Some(mode) = args.mode {
        app.settings.mode = mode.into();
    }
    let folder = without_verbatim(Workspace::open(&args.folder)?.root());
    let mut session = if args.r#continue { app.latest(&folder)? } else { Session::new(&folder) };
    let task = args.task.join(" ");
    if task.trim().is_empty() { app.chat(&mut session).await } else { app.turn(&mut session, &task).await }
}

impl App {
    fn latest(&self, folder: &Path) -> Result<Session> {
        let latest = self.store.list().into_iter().find(|info| info.workspace == folder);
        self.store.load(&latest.ok_or_else(|| Error::tool("There is no chat in this folder yet."))?.id)
    }

    async fn codex(&mut self) -> Result<&Codex> {
        if self.codex.as_ref().is_none_or(|c| !c.is_running()) {
            self.codex = Some(Codex::start().await?);
        }
        self.codex.as_ref().ok_or_else(|| Error::tool("Codex did not start."))
    }

    async fn models_of(&mut self, connection: &Connection) -> Result<Vec<ModelInfo>> {
        if connection.kind == ConnectionKind::Codex { self.codex().await?.models().await } else { models(connection).await }
    }

    async fn list_models(&mut self) -> Result<()> {
        if self.settings.connections.is_empty() {
            println!("Nothing is connected yet. Connect a model in the HomeRig app first.");
        }
        for connection in self.settings.connections.clone() {
            println!("{}", connection.name);
            match self.models_of(&connection).await {
                Ok(list) => list.iter().for_each(|m| println!("  {}{}", m.id, if m.label == m.id { String::new() } else { format!("  ({})", m.label) })),
                Err(error) => println!("  {error}"),
            }
        }
        Ok(())
    }

    /// Picks by id or name, for this run only. The app keeps its choice.
    async fn pick(&mut self, wanted: &str) -> Result<()> {
        let mut found = Vec::new();
        for connection in self.settings.connections.clone() {
            // A server that is off must not stop the others from being used.
            let list = self.models_of(&connection).await.unwrap_or_default();
            found.extend(list.into_iter().map(|m| ModelChoice { connection_id: connection.id.clone(), model: m.id, label: m.label }));
        }
        let is_wanted = |m: &ModelChoice| m.model.eq_ignore_ascii_case(wanted) || m.label.eq_ignore_ascii_case(wanted);
        let choice = found.into_iter().find(is_wanted);
        let choice = choice.ok_or_else(|| Error::tool(format!("There is no model called {wanted}. See them with: homerig --models")))?;
        self.settings.model = Some(choice);
        Ok(())
    }

    async fn chat(&mut self, session: &mut Session) -> Result<()> {
        let model = self.settings.model.as_ref().map(|m| if m.label.is_empty() { m.model.as_str() } else { m.label.as_str() });
        println!("Ilay's HomeRig, {} in {}", model.unwrap_or_default(), session.workspace.display());
        println!("Write a message. /undo takes back the last changes, /new starts over, /exit leaves.");
        loop {
            let Some(line) = read_line("\n>").await? else { return Ok(()) };
            let result = match line.as_str() {
                "" => Ok(()),
                "/exit" | "/quit" => return Ok(()),
                "/new" => {
                    *session = Session::new(&session.workspace);
                    println!("New chat.");
                    Ok(())
                }
                "/undo" => self.undo(session),
                message => self.turn(session, message).await,
            };
            if let Err(error) = result {
                eprintln!("{error}");
            }
        }
    }

    fn undo(&self, session: &mut Session) -> Result<()> {
        let paths = session.undo_last_changes(&Workspace::open(&session.workspace)?)?;
        self.store.save(session)?;
        println!("Undone: {}", paths.join(", "));
        Ok(())
    }

    /// Ctrl+C stops the turn and not the program.
    async fn turn(&mut self, session: &mut Session, message: &str) -> Result<()> {
        if let Some(instructions) = prompts::expand(&Workspace::open(&session.workspace)?, &self.home, message)? {
            session.add_note(&instructions);
        }
        let cancel = CancellationToken::new();
        let stop = cancel.clone();
        let watcher = tokio::spawn(async move {
            // Without a working Ctrl+C the turn simply runs to its end.
            if tokio::signal::ctrl_c().await.is_ok() {
                stop.cancel();
            }
        });
        let result = self.work(session, message, &cancel).await;
        watcher.abort();
        self.screen.end();
        match result {
            Err(Error::Cancelled) => {
                println!("Stopped.");
                Ok(())
            }
            result => result,
        }
    }

    async fn work(&mut self, session: &mut Session, message: &str, cancel: &CancellationToken) -> Result<()> {
        let settings = self.settings.clone();
        let choice = settings.model.clone().ok_or_else(|| Error::tool("No model is picked."))?;
        let connection = settings.connection(&choice.connection_id).cloned();
        let connection = connection.ok_or_else(|| Error::tool("The connection of that model is gone."))?;
        let (observer, store, home) = (self.screen.clone(), self.store.clone(), self.home.clone());
        if connection.kind == ConnectionKind::Codex {
            let codex = self.codex().await?;
            let turn = CodexTurn { codex, observer, store: &store, home: &home, model: &choice.model, mode: settings.mode, options: &settings.options };
            return turn.run(session, message, Vec::new(), cancel).await;
        }
        let (provider, context_tokens) = open_model(&connection, &choice.model).await?;
        let (external, problems) = extra_tools(&settings, &home).await;
        problems.iter().for_each(|problem| eprintln!("{problem}"));
        let agent = Agent { provider, observer, external, store, home: Some(home) };
        let options = TurnOptions {
            model: choice.model,
            mode: settings.mode,
            context_tokens,
            options: settings.options,
            hooks: settings.hooks,
            sandbox: settings.sandbox,
        };
        let result = agent.run_turn(session, message, Vec::new(), &options, cancel).await;
        for tools in &agent.external {
            tools.close().await;
        }
        result
    }
}

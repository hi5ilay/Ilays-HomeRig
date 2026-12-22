//! The user's settings. API keys are never stored here.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};
use crate::permission::Mode;
use crate::schedule::Schedule;
use crate::tools::files::write_atomically;
use crate::types::ModelOptions;

/// What answers at a connection.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ConnectionKind {
    /// A server on this computer or network.
    #[default]
    Local,
    /// An online service with an OpenAI-style API.
    Api,
    /// Anthropic's own API, for Claude models.
    Anthropic,
    /// The user's Codex app, with their ChatGPT plan.
    Codex,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Connection {
    pub id: String,
    #[serde(default)]
    pub kind: ConnectionKind,
    pub name: String,
    pub base_url: String,
    /// Overrides what the server reports.
    #[serde(default)]
    pub context_tokens: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpServer {
    pub name: String,
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SearchService {
    Brave,
    Tavily,
    /// A search engine that people run themselves.
    Searxng,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct WebSettings {
    pub read: bool,
    pub browser: bool,
    pub search: Option<SearchService>,
    /// The address of the user's own SearXNG.
    pub search_url: String,
}

impl Default for WebSettings {
    fn default() -> Self {
        Self { read: true, browser: true, search: None, search_url: String::new() }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct VoiceSettings {
    /// The Whisper model the user picked.
    pub model: Option<String>,
    /// Otherwise it always listens for English.
    pub detect_language: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum HookEvent {
    /// Can stop the command by failing.
    BeforeCommand,
    /// The model is told when it fails, for example about a lint error.
    AfterEdit,
    AfterTurn,
}

/// A command of the user's that runs along with the agent's work.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Hook {
    pub event: HookEvent,
    pub command: String,
}

/// The model the user picked. There is no default: until the user picks
/// one, there is none.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelChoice {
    pub connection_id: String,
    pub model: String,
    /// The readable name, as the server gave it.
    #[serde(default)]
    pub label: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    pub connections: Vec<Connection>,
    pub model: Option<ModelChoice>,
    pub mode: Mode,
    pub options: ModelOptions,
    /// Where PolyStrata is installed, so HomeRig can start it.
    pub polystrata_folder: Option<PathBuf>,
    /// The start script to run when HomeRig opens. `None` starts nothing.
    pub polystrata_start: Option<String>,
    pub mcp_servers: Vec<McpServer>,
    pub web: WebSettings,
    pub voice: VoiceSettings,
    pub hooks: Vec<Hook>,
    /// Keeps commands inside the project, except with full access.
    pub sandbox: bool,
    pub schedules: Vec<Schedule>,
    pub last_folder: Option<PathBuf>,
    /// The folders in the sidebar. `None` until the first start fills it.
    pub projects: Option<Vec<PathBuf>>,
}

/// Where settings, chats and usage are kept. The app and the command line
/// use the same folder. `HOMERIG_HOME` puts it somewhere else.
pub fn home_folder() -> Option<PathBuf> {
    std::env::var_os("HOMERIG_HOME").map(PathBuf::from).or_else(|| Some(dirs::data_dir()?.join("io.github.hi5ilay.homerig")))
}

impl Settings {
    pub fn load(home: &Path) -> Result<Self> {
        let text = match std::fs::read_to_string(home.join("settings.json")) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(Error::io("Could not read the settings", e)),
        };
        serde_json::from_str(&text).map_err(|e| Error::json("settings.json is not valid", e))
    }

    pub fn save(&self, home: &Path) -> Result<()> {
        let text = serde_json::to_string_pretty(self).map_err(|e| Error::json("Could not save the settings", e))?;
        write_atomically(&home.join("settings.json"), &text)
    }

    /// Makes `folder` the current project and lists it.
    pub fn with_project(self, folder: PathBuf) -> Self {
        let projects = self.projects.unwrap_or_default();
        let known = projects.contains(&folder);
        let projects = projects.into_iter().chain((!known).then(|| folder.clone())).collect();
        Self { projects: Some(projects), last_folder: Some(folder), ..self }
    }

    /// Takes `folder` off the list. The folder and its chats stay.
    pub fn without_project(self, folder: &Path) -> Self {
        let projects = self.projects.unwrap_or_default().into_iter().filter(|p| p != folder).collect();
        Self { projects: Some(projects), last_folder: self.last_folder.filter(|f| f != folder), ..self }
    }

    pub fn connection(&self, id: &str) -> Option<&Connection> {
        self.connections.iter().find(|c| c.id == id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn starts_without_a_model_and_round_trips() {
        let dir = tempfile::tempdir().unwrap();
        let settings = Settings::load(dir.path()).unwrap();
        assert_eq!(settings.model, None);
        let changed = Settings { model: Some(ModelChoice { connection_id: "a".into(), model: "m".into(), label: "M".into() }), ..settings };
        changed.save(dir.path()).unwrap();
        assert_eq!(Settings::load(dir.path()).unwrap(), changed);
    }

    #[test]
    fn projects_are_listed_once_and_can_be_removed() {
        let (a, b) = (PathBuf::from("a"), PathBuf::from("b"));
        let settings = Settings::default().with_project(a.clone()).with_project(b.clone()).with_project(a.clone());
        assert_eq!((settings.projects.clone(), settings.last_folder.clone()), (Some(vec![a.clone(), b.clone()]), Some(a.clone())));
        let settings = settings.without_project(&a);
        assert_eq!((settings.projects, settings.last_folder), (Some(vec![b]), None));
    }

    #[test]
    fn damaged_settings_are_reported_not_replaced() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("settings.json"), "{oops").unwrap();
        assert!(Settings::load(dir.path()).is_err());
    }
}

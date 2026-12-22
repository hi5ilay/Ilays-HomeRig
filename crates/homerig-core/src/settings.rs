//! The user's settings. API keys are never stored here.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};
use crate::permission::Mode;
use crate::tools::files::write_atomically;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Connection {
    pub id: String,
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

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    pub connections: Vec<Connection>,
    pub model: Option<ModelChoice>,
    pub mode: Mode,
    pub mcp_servers: Vec<McpServer>,
    pub last_folder: Option<PathBuf>,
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
    fn damaged_settings_are_reported_not_replaced() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("settings.json"), "{oops").unwrap();
        assert!(Settings::load(dir.path()).is_err());
    }
}

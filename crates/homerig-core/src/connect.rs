//! Turns the user's settings into a model that can be asked and tools that
//! can be used. The desktop app and the command line share this.

use std::path::Path;
use std::sync::Arc;

use crate::anthropic::AnthropicProvider;
use crate::browser::BrowserTools;
use crate::context::DEFAULT_CONTEXT_TOKENS;
use crate::error::Result;
use crate::keys;
use crate::mcp::{ExternalTools, McpClient};
use crate::provider::{HttpProvider, ModelInfo, Provider};
use crate::settings::{Connection, ConnectionKind, Settings};
use crate::web::{WebTools, SEARCH_KEY};

/// Used when an online service does not say how much fits.
const ONLINE_CONTEXT_TOKENS: u64 = 128_000;

pub fn server(connection: &Connection) -> Result<HttpProvider> {
    let server = HttpProvider::new(&connection.base_url, keys::read(&connection.id)?)?;
    Ok(if connection.kind == ConnectionKind::Local { server } else { server.online() })
}

pub fn claude(connection: &Connection) -> Result<AnthropicProvider> {
    AnthropicProvider::new(&connection.base_url, keys::read(&connection.id)?)
}

/// The models of a connection. Codex answers for itself.
pub async fn models(connection: &Connection) -> Result<Vec<ModelInfo>> {
    if connection.kind == ConnectionKind::Anthropic { claude(connection)?.models().await } else { server(connection)?.models().await }
}

/// Gets a model ready. Returns it with how many tokens fit.
pub async fn open_model(connection: &Connection, model: &str) -> Result<(Arc<dyn Provider>, u64)> {
    let (provider, reported): (Arc<dyn Provider>, _) = if connection.kind == ConnectionKind::Anthropic {
        let provider = claude(connection)?;
        let known = provider.models().await?.into_iter().find(|m| m.id == model);
        (Arc::new(provider), known.and_then(|m| m.context_tokens))
    } else {
        let provider = server(connection)?;
        provider.ensure_loaded(model).await?;
        let reported = provider.context_tokens(model).await;
        (Arc::new(provider), reported)
    };
    let usual = if connection.kind == ConnectionKind::Local { DEFAULT_CONTEXT_TOKENS } else { ONLINE_CONTEXT_TOKENS };
    Ok((provider, connection.context_tokens.or(reported).unwrap_or(usual)))
}

/// The web, the browser and the MCP servers. Also returns what went wrong;
/// the rest works without the parts that failed.
pub async fn extra_tools(settings: &Settings, home: &Path) -> (Vec<Arc<dyn ExternalTools>>, Vec<String>) {
    let (mut tools, mut problems): (Vec<Arc<dyn ExternalTools>>, Vec<String>) = (Vec::new(), Vec::new());
    match keys::read(SEARCH_KEY).and_then(|key| WebTools::new(&settings.web, key)) {
        Ok(web) => tools.push(Arc::new(web)),
        Err(error) => problems.push(error.to_string()),
    }
    if settings.web.browser {
        tools.push(Arc::new(BrowserTools::new(home)));
    }
    for server in &settings.mcp_servers {
        match McpClient::start(server).await {
            Ok(client) => tools.push(Arc::new(client)),
            Err(error) => problems.push(error.to_string()),
        }
    }
    (tools, problems)
}

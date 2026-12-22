//! API keys, kept in the system's own credential store.

use crate::error::{Error, Result};

const SERVICE: &str = "io.github.hi5ilay.homerig";

/// A second copy with its own folder, such as in a test, has its own keys.
fn service() -> String {
    std::env::var("HOMERIG_HOME").map_or_else(|_| SERVICE.to_string(), |home| format!("{SERVICE}:{home}"))
}

fn entry(connection_id: &str) -> Result<keyring::Entry> {
    keyring::Entry::new(&service(), connection_id).map_err(explain)
}

pub fn read(connection_id: &str) -> Result<Option<String>> {
    match entry(connection_id)?.get_password() {
        Ok(key) => Ok(Some(key)),
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(error) => Err(explain(error)),
    }
}

/// An empty key removes the saved one.
pub fn write(connection_id: &str, key: &str) -> Result<()> {
    if key.is_empty() {
        return match entry(connection_id)?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(error) => Err(explain(error)),
        };
    }
    entry(connection_id)?.set_password(key).map_err(explain)
}

fn explain(error: keyring::Error) -> Error {
    Error::tool(format!("The system's credential store could not be used: {error}"))
}

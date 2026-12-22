use thiserror::Error;

#[derive(Debug, Error)]
pub enum Error {
    #[error("Could not reach the model server at {url}: {reason}")]
    Unreachable { url: String, reason: String },
    #[error("The model server answered with an error ({status}): {message}")]
    Server { status: u16, message: String },
    #[error("The model server sent a reply HomeRig could not read: {0}")]
    BadReply(String),
    #[error("Stopped")]
    Cancelled,
    #[error("{0}")]
    Tool(String),
    #[error("{context}: {source}")]
    Io {
        context: String,
        #[source]
        source: std::io::Error,
    },
    #[error("{context}: {source}")]
    Json {
        context: String,
        #[source]
        source: serde_json::Error,
    },
}

pub type Result<T> = std::result::Result<T, Error>;

impl Error {
    pub fn io(context: impl Into<String>, source: std::io::Error) -> Self {
        Self::Io { context: context.into(), source }
    }

    pub fn json(context: impl Into<String>, source: serde_json::Error) -> Self {
        Self::Json { context: context.into(), source }
    }

    pub fn tool(message: impl Into<String>) -> Self {
        Self::Tool(message.into())
    }
}

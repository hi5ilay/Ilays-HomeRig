use thiserror::Error;

#[derive(Debug, Error)]
pub enum Error {
    #[error("Could not reach the model server at {url}: {reason}")]
    Unreachable { url: String, reason: String },
    #[error("{}", server_text(*status, message))]
    Server { status: u16, message: String },
    /// The card itself can still have room: PolyStrata sets a limit when it
    /// loads. What the server has read so far is kept, so trying again is cheap.
    #[error("The model ran out of graphics memory.{} Try again, and if it keeps happening, restart the model: it may have set its own limit when it loaded.", needed.map(|mib| format!(" It needs {mib} MiB more.")).unwrap_or_default())]
    GraphicsFull { needed: Option<u64> },
    #[error("This chat is too long for the model, even after shortening it. Start a new chat, or load the model with room for a longer one. The server said: {0}")]
    ChatTooLong(String),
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

/// With status 200 the server failed after it had begun to answer.
fn server_text(status: u16, message: &str) -> String {
    let code = if status == 200 { String::new() } else { format!(" ({status})") };
    format!("The model server answered with an error{code}: {message}")
}

/// Reads "(110 MiB more" from PolyStrata's message.
fn needed_mib(message: &str) -> Option<u64> {
    message.split_once(" MiB more")?.0.rsplit('(').next()?.trim().parse().ok()
}

/// How different servers say that a chat does not fit.
const TOO_LONG: [&str; 6] = ["exceeds the context window", "context_length_exceeded", "maximum context length", "exceeds the available context", "greater than the context length", "prompt is too long"];

impl Error {
    pub fn server(status: u16, message: String) -> Self {
        if message.contains("not enough VRAM") {
            return Self::GraphicsFull { needed: needed_mib(&message) };
        }
        if TOO_LONG.iter().any(|text| message.contains(text)) {
            return Self::ChatTooLong(message);
        }
        Self::Server { status, message }
    }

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_a_chat_that_does_not_fit() {
        let long = Error::server(400, "request exceeds the context window: prompt (34519 tokens) leaves no room to answer in the context (32768)".into());
        assert!(matches!(long, Error::ChatTooLong(_)));
    }

    #[test]
    fn explains_a_full_graphics_card() {
        let full = Error::server(200, "not enough VRAM to grow the attention cache to 20480 rows (110 MiB more; the pool holds 0 MiB)".into());
        assert!(matches!(full, Error::GraphicsFull { needed: Some(110) }));
        assert!(full.to_string().contains("It needs 110 MiB more."));
        assert!(matches!(Error::server(500, "not enough VRAM".into()), Error::GraphicsFull { needed: None }));
        assert_eq!(Error::server(200, "oops".into()).to_string(), "The model server answered with an error: oops");
        assert_eq!(Error::server(500, "oops".into()).to_string(), "The model server answered with an error (500): oops");
    }
}

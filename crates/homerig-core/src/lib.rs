//! Core of Ilay's HomeRig: the agent loop, its tools, permissions, saved
//! chats and the connection to a model server. It has no user interface, so
//! the desktop app and a later CLI can share it.

pub mod agent;
pub mod anthropic;
pub mod codex;
pub mod codex_turn;
pub mod context;
pub mod engine;
pub mod error;
pub mod hardware;
pub mod instructions;
pub mod mcp;
pub mod permission;
pub mod prompts;
pub mod provider;
pub mod reply;
pub mod session;
pub mod settings;
pub mod tools;
pub mod types;
pub mod usage;
pub mod workspace;

pub use error::{Error, Result};

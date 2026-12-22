//! Core of Ilay's HomeRig: the agent loop, its tools, permissions, saved
//! chats and the connection to a model server. It has no user interface, so
//! the desktop app and the command line share it.

pub mod agent;
pub mod anthropic;
pub mod browser;
pub mod codex;
pub mod codex_turn;
pub mod connect;
pub mod context;
pub mod engine;
pub mod error;
#[cfg(windows)]
mod gpu_counters;
pub mod hardware;
pub mod instructions;
pub mod keys;
pub mod mcp;
pub mod permission;
pub mod prompts;
pub mod provider;
pub mod reply;
pub mod schedule;
pub mod session;
pub mod settings;
pub mod tools;
pub mod types;
pub mod usage;
pub mod web;
pub mod workspace;
pub mod worktree;

pub use error::{Error, Result};

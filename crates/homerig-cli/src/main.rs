//! HomeRig in the terminal. It shares its settings, keys and chats with the
//! desktop app.

mod app;
mod screen;

use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, ValueEnum};
use homerig_core::permission::Mode;

#[derive(Clone, Copy, ValueEnum)]
enum ModeName {
    /// Look, but change nothing
    Plan,
    /// Ask before every edit and command
    Ask,
    /// Edit files freely, ask before commands
    Edit,
    /// Never ask
    Full,
}

impl From<ModeName> for Mode {
    fn from(name: ModeName) -> Self {
        match name {
            ModeName::Plan => Self::Plan,
            ModeName::Ask => Self::Ask,
            ModeName::Edit => Self::AutoEdit,
            ModeName::Full => Self::Full,
        }
    }
}

#[derive(Parser)]
#[command(name = "homerig", version, about = "Ilay's HomeRig in the terminal")]
struct Args {
    /// What to do. Leave it out to chat.
    task: Vec<String>,
    /// Use this model instead of the one picked in the app
    #[arg(short, long)]
    model: Option<String>,
    /// What the agent may do on its own
    #[arg(long, value_enum)]
    mode: Option<ModeName>,
    /// Go on with the latest chat of this folder
    #[arg(short, long)]
    r#continue: bool,
    /// Work in this folder
    #[arg(short = 'C', long, default_value = ".")]
    folder: PathBuf,
    /// List the models that can be used
    #[arg(long)]
    models: bool,
}

#[tokio::main]
async fn main() -> ExitCode {
    match app::run(Args::parse()).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

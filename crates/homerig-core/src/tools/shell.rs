//! Runs shell commands, and stops everything they started when asked to.

use std::path::Path;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[cfg(windows)]
use base64::prelude::{Engine as _, BASE64_STANDARD};
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::{Child, Command};
use tokio_util::sync::CancellationToken;

use crate::codex::find_program;
use crate::error::{Error, Result};
use crate::workspace::without_verbatim;

pub const DEFAULT_TIMEOUT_SECS: u64 = 120;
pub const MAX_TIMEOUT_SECS: u64 = 600;
const KEEP_BYTES: usize = 256 * 1024;
/// A program left running in the background can hold the output open.
const DRAIN: Duration = Duration::from_secs(1);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandOutput {
    pub text: String,
    pub succeeded: bool,
}

pub fn shell_name() -> &'static str {
    if cfg!(windows) { "Windows PowerShell 5.1" } else { "sh" }
}

/// What a command is given besides its folder.
#[derive(Debug, Clone, Copy, Default)]
pub struct Surroundings<'a> {
    pub env: &'a [(&'a str, &'a str)],
    /// It can then only write to the project and the temporary folder, and
    /// has no network.
    pub sandboxed: bool,
}

pub async fn run(command: &str, folder: &Path, timeout: Duration, cancel: &CancellationToken) -> Result<CommandOutput> {
    run_in(command, folder, Surroundings::default(), timeout, cancel).await
}

pub async fn run_in(command: &str, folder: &Path, around: Surroundings<'_>, timeout: Duration, cancel: &CancellationToken) -> Result<CommandOutput> {
    let mut command = if around.sandboxed { sandboxed(command)? } else { shell(command) };
    let mut child = command
        .envs(around.env.iter().copied())
        .current_dir(without_verbatim(folder))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| Error::io("Could not start the command", e))?;
    let output = Arc::new(Mutex::new(Vec::new()));
    let readers = [
        tokio::spawn(collect(child.stdout.take(), output.clone())),
        tokio::spawn(collect(child.stderr.take(), output.clone())),
    ];
    let ended = tokio::select! {
        biased;
        _ = cancel.cancelled() => { kill_tree(&mut child).await; return Err(Error::Cancelled) }
        status = child.wait() => Some(status.map_err(|e| Error::io("Could not wait for the command", e))?),
        _ = tokio::time::sleep(timeout) => { kill_tree(&mut child).await; None }
    };
    for reader in readers {
        // Whatever arrived before the time ran out is still used.
        let _ = tokio::time::timeout(DRAIN, reader).await;
    }
    let bytes = output.lock().map(|b| b.clone()).unwrap_or_default();
    let text = String::from_utf8_lossy(&bytes).replace("\r\n", "\n").trim_end().to_string();
    let note = match ended {
        Some(status) if status.success() => None,
        Some(status) => Some(format!("(exit code {})", status.code().map_or("unknown".into(), |c| c.to_string()))),
        None => Some(format!("(stopped after {} seconds)", timeout.as_secs())),
    };
    let succeeded = note.is_none();
    let parts: Vec<String> = [Some(text).filter(|t| !t.is_empty()), note].into_iter().flatten().collect();
    let text = if parts.is_empty() { "(no output)".into() } else { parts.join("\n") };
    Ok(CommandOutput { text, succeeded })
}

async fn collect(stream: Option<impl AsyncRead + Unpin>, output: Arc<Mutex<Vec<u8>>>) {
    let Some(mut stream) = stream else { return };
    let mut chunk = [0u8; 8192];
    while let Ok(read @ 1..) = stream.read(&mut chunk).await {
        let Ok(mut kept) = output.lock() else { return };
        kept.extend_from_slice(&chunk[..read]);
        if kept.len() > KEEP_BYTES {
            let extra = kept.len() - KEEP_BYTES;
            kept.drain(..extra);
        }
    }
}

/// Codex brings a sandbox that works on its own, without an account.
fn sandboxed(command: &str) -> Result<Command> {
    let codex = find_program("codex").ok_or_else(|| Error::tool("The sandbox comes with Codex, which is not installed. The user can turn the sandbox off in Settings, or run: npm install -g @openai/codex"))?;
    let mut sandbox = Command::new(codex);
    sandbox.args(["sandbox", "-c", "sandbox_mode=workspace-write", "--"]);
    #[cfg(windows)]
    {
        // Encoded, because the text passes through a batch file on its way.
        let bytes: Vec<u8> = script(command).encode_utf16().flat_map(u16::to_le_bytes).collect();
        let decoded = format!("Invoke-Expression ([Text.Encoding]::Unicode.GetString([Convert]::FromBase64String('{}')))", BASE64_STANDARD.encode(bytes));
        sandbox.args(["powershell.exe", "-NoLogo", "-NoProfile", "-NonInteractive", "-Command", &decoded]);
        sandbox.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(unix)]
    sandbox.args(["sh", "-c", command]).process_group(0);
    Ok(sandbox)
}

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[cfg(windows)]
fn script(command: &str) -> String {
    format!("$ProgressPreference='SilentlyContinue'; [Console]::OutputEncoding=[Text.Encoding]::UTF8\n{command}\nif ($null -ne $LASTEXITCODE) {{ exit $LASTEXITCODE }}")
}

#[cfg(windows)]
fn shell(command: &str) -> Command {
    let mut shell = Command::new("powershell.exe");
    shell.args(["-NoLogo", "-NoProfile", "-NonInteractive", "-Command", &script(command)]).creation_flags(CREATE_NO_WINDOW);
    shell
}

#[cfg(unix)]
fn shell(command: &str) -> Command {
    let mut shell = Command::new("sh");
    shell.args(["-c", command]).process_group(0);
    shell
}

async fn kill_tree(child: &mut Child) {
    if let Some(id) = child.id() {
        #[cfg(windows)]
        let killer = Command::new("taskkill")
            .args(["/T", "/F", "/PID", &id.to_string()])
            .creation_flags(0x0800_0000)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        #[cfg(unix)]
        let killer = Command::new("kill").args(["-KILL", &format!("-{id}")]).stderr(Stdio::null()).status();
        // If this fails, the direct kill below still stops the shell itself.
        let _ = killer.await;
    }
    let _ = child.kill().await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    async fn run_here(command: &str, seconds: u64) -> CommandOutput {
        let dir = tempfile::tempdir().unwrap();
        run(command, dir.path(), Duration::from_secs(seconds), &CancellationToken::new()).await.unwrap()
    }

    #[tokio::test]
    async fn returns_output_and_exit_code() {
        let ok = run_here("echo héllo", 30).await;
        assert_eq!((ok.text.as_str(), ok.succeeded), ("héllo", true));
        let failed = run_here("echo oops; exit 3", 30).await;
        assert_eq!((failed.text.as_str(), failed.succeeded), ("oops\n(exit code 3)", false));
    }

    #[tokio::test]
    async fn stops_after_the_time_limit() {
        let slow = run_here("sleep 30", 2).await;
        assert!(!slow.succeeded && slow.text.contains("stopped after 2 seconds"));
    }

    #[tokio::test]
    async fn stops_when_cancelled() {
        let cancel = CancellationToken::new();
        let stopper = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(500)).await;
            stopper.cancel();
        });
        let started = Instant::now();
        let dir = tempfile::tempdir().unwrap();
        let result = run("sleep 30", dir.path(), Duration::from_secs(60), &cancel).await;
        assert!(matches!(result, Err(Error::Cancelled)));
        assert!(started.elapsed() < Duration::from_secs(15));
    }

    #[cfg(windows)]
    #[tokio::test]
    #[ignore = "needs Codex to be installed"]
    async fn the_sandbox_keeps_commands_in_the_project() {
        let (inside, outside) = (project_folder(), project_folder());
        let around = Surroundings { sandboxed: true, ..Surroundings::default() };
        let target = outside.path().join("b.txt");
        let command = format!("Set-Content a.txt 'one \"two\"'; Get-Content a.txt; Set-Content '{}' x; exit 4", target.display());
        let result = run_in(&command, inside.path(), around, Duration::from_secs(40), &CancellationToken::new()).await.unwrap();
        println!("{}", result.text);
        assert!(result.text.contains("one \"two\"") && result.text.contains("denied") && !result.text.contains("CLIXML") && result.text.contains("(exit code 4)"));
        assert!(!target.exists());
    }

    /// Next to the code, since the temporary folder is open to all.
    #[cfg(windows)]
    fn project_folder() -> tempfile::TempDir {
        let home = std::env::var("USERPROFILE").unwrap();
        tempfile::Builder::new().prefix("homerig-test-").tempdir_in(home).unwrap()
    }
}

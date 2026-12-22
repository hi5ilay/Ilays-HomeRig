//! Shows the agent's work as plain lines and asks for permission.

use std::io::{BufRead, IsTerminal, Write};
use std::sync::{Mutex, PoisonError};

use async_trait::async_trait;
use homerig_core::agent::{ApprovalRequest, Decision, Event, Observer};
use homerig_core::tools::PlanStatus;
use homerig_core::{Error, Result};

pub struct Screen {
    /// How much of the current answer is on the screen already.
    shown: Mutex<usize>,
    has_colors: bool,
}

impl Screen {
    pub fn new() -> Self {
        Self { shown: Mutex::default(), has_colors: std::io::stdout().is_terminal() }
    }

    fn quietly(&self, text: &str) {
        if self.has_colors { println!("\x1b[2m{text}\x1b[0m") } else { println!("{text}") }
    }

    fn print_new(&self, content: &str, is_done: bool) {
        let mut shown = self.shown.lock().unwrap_or_else(PoisonError::into_inner);
        print!("{}", content.get(*shown..).unwrap_or_default());
        *shown = if is_done { 0 } else { content.len().max(*shown) };
        if is_done && !content.trim().is_empty() {
            println!();
        }
        // If the terminal is gone there is nobody left to tell.
        let _ = std::io::stdout().flush();
    }

    /// Finishes a line that was left open because the turn was stopped.
    pub fn end(&self) {
        let mut shown = self.shown.lock().unwrap_or_else(PoisonError::into_inner);
        if std::mem::take(&mut *shown) > 0 {
            println!();
        }
    }
}

#[async_trait]
impl Observer for Screen {
    fn event(&self, event: Event) {
        match event {
            Event::Reply { content, .. } => self.print_new(&content, false),
            Event::ReplyDone { content, .. } => self.print_new(&content, true),
            Event::ToolStart { name, summary, .. } => self.quietly(&format!("  {} {}", name.replace('_', " "), first_line(&summary))),
            Event::ToolEnd { output, is_error: true, .. } => self.quietly(&format!("    {}", first_line(&output))),
            Event::ToolEnd { diff: Some(diff), .. } => self.quietly(&indent(&diff)),
            Event::ToolEnd { .. } => {}
            Event::Plan { steps } => steps.iter().for_each(|step| {
                let mark = match step.status {
                    PlanStatus::Done => "x",
                    PlanStatus::InProgress => ">",
                    PlanStatus::Pending => " ",
                };
                println!("  [{mark}] {}", step.step);
            }),
            Event::Context { used, limit, tokens_per_second: Some(speed), .. } => self.quietly(&format!("  {speed:.1} tok/s, {}% context", used * 100 / limit.max(1))),
            Event::Context { .. } => {}
            Event::Notice { text } => self.quietly(&text),
        }
    }

    async fn approve(&self, request: ApprovalRequest) -> Decision {
        // Someone has to be there to answer, or a script would wait for ever.
        if !std::io::stdin().is_terminal() {
            println!("Nobody is here to answer, so the answer is no: {}", first_line(&request.subject));
            return Decision::No;
        }
        if request.kind == "question" { question(&request).await } else { permission(&request).await }
    }
}

async fn permission(request: &ApprovalRequest) -> Decision {
    println!("\n{}", match request.kind {
        "edit" => format!("Allow this edit to {}?", request.subject),
        "command" => format!("Run this command?\n  {}", request.subject),
        "secret" => format!("Let the model read {}?", request.subject),
        _ => format!("Use {}?", request.subject),
    });
    request.detail.iter().for_each(|detail| println!("{}", indent(detail)));
    request.warning.iter().for_each(|warning| println!("Careful: {warning}"));
    let can_remember = request.warning.is_none();
    let answer = ask(if can_remember { "[y]es, [a]lways in this chat, [n]o:" } else { "[y]es, [n]o:" }).await;
    match answer.to_lowercase().as_str() {
        "y" | "yes" => Decision::Once,
        "a" | "always" if can_remember => Decision::ForThisChat,
        _ => Decision::No,
    }
}

async fn question(request: &ApprovalRequest) -> Decision {
    println!("\n{}", request.subject);
    for (index, option) in request.options.iter().enumerate() {
        println!("  {}. {option}", index + 1);
    }
    let answer = ask("A number or your own answer, empty to skip:").await;
    if answer.is_empty() {
        return Decision::No;
    }
    let picked = answer.parse::<usize>().ok().and_then(|number| request.options.get(number.checked_sub(1)?));
    Decision::Answer(picked.cloned().unwrap_or(answer))
}

/// An answer that cannot be read counts as none.
async fn ask(prompt: &str) -> String {
    read_line(prompt).await.ok().flatten().unwrap_or_default()
}

/// `None` at the end of the input.
pub async fn read_line(prompt: &str) -> Result<Option<String>> {
    print!("{prompt} ");
    std::io::stdout().flush().map_err(|e| Error::io("The terminal could not be written to", e))?;
    let read = tokio::task::spawn_blocking(|| {
        let mut line = String::new();
        std::io::stdin().lock().read_line(&mut line).map(|bytes| (bytes > 0).then(|| line.trim().to_string()))
    });
    read.await.map_err(|e| Error::tool(e.to_string()))?.map_err(|e| Error::io("The terminal could not be read", e))
}

fn first_line(text: &str) -> &str {
    text.lines().next().unwrap_or_default()
}

fn indent(text: &str) -> String {
    text.lines().map(|line| format!("    {line}")).collect::<Vec<_>>().join("\n")
}

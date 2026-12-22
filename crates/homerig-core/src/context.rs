//! Keeps a chat within what the model can take in at once. The saved chat
//! always stays complete; only what is sent to the model gets shorter.

use crate::session::Session;
use crate::types::{Message, Role, ToolSpec};

/// Used when neither the server nor the user says how much fits.
pub const DEFAULT_CONTEXT_TOKENS: u64 = 16_384;
const CHARS_PER_TOKEN: usize = 3;
/// What a picture takes up, roughly, counted as text.
const IMAGE_CHARS: usize = 3_600;
const MESSAGE_OVERHEAD: usize = 12;
const TRIMMED_OUTPUT_CHARS: usize = 300;
/// The latest messages always stay as they are.
pub const KEEP_RECENT: usize = 6;

pub fn estimate_tokens(messages: &[Message], tools: &[ToolSpec]) -> u64 {
    let text = |m: &Message| m.content.len() + m.images.len() * IMAGE_CHARS + m.tool_calls.iter().map(|c| c.name.len() + c.arguments.len()).sum::<usize>();
    let messages: usize = messages.iter().map(|m| text(m) + MESSAGE_OVERHEAD).sum();
    let tools: usize = tools.iter().map(|t| t.name.len() + t.description.len() + t.parameters.to_string().len()).sum();
    ((messages + tools) / CHARS_PER_TOKEN) as u64
}

/// How much of the context the next request takes up. What the server counted
/// goes first: PolyStrata, for one, puts earlier thinking back into the chat,
/// which HomeRig does not see in what it sends.
pub fn size(session: &Session, system: &str, tools: &[ToolSpec]) -> u64 {
    let estimate = estimate_tokens(&view(session, system), tools);
    match session.messages.get(session.counted_upto..) {
        Some(newer) if session.counted_upto > 0 => estimate.max(session.counted_tokens + estimate_tokens(newer, &[])),
        _ => estimate,
    }
}

/// Cuts older tool output, and takes that off what the server counted.
pub fn trim(session: &mut Session) {
    let Some(upto) = next_trim(session) else { return };
    let before = estimate_tokens(&view(session, ""), &[]);
    session.trimmed_upto = upto;
    let saved = before.saturating_sub(estimate_tokens(&view(session, ""), &[]));
    session.counted_tokens = session.counted_tokens.saturating_sub(saved);
}

/// The messages to send to the model.
pub fn view(session: &Session, system: &str) -> Vec<Message> {
    let kept = session.messages.iter().enumerate().skip(session.summarized_upto).map(|(index, message)| {
        if message.role == Role::Tool && index < session.trimmed_upto && message.content.chars().count() > TRIMMED_OUTPUT_CHARS {
            let start: String = message.content.chars().take(TRIMMED_OUTPUT_CHARS).collect();
            return Message { content: format!("{start}\n[older output removed; run the tool again if needed]"), ..message.clone() };
        }
        match &message.note {
            Some(note) => Message { content: format!("[{note}]\n\n{}", message.content), note: None, ..message.clone() },
            None => message.clone(),
        }
    });
    let mut messages: Vec<Message> = std::iter::once(Message::system(system)).chain(kept).collect();
    if let Some(summary) = &session.summary {
        let summary = format!("[Summary of the chat so far]\n{summary}");
        match messages.get_mut(1).filter(|m| m.role == Role::User) {
            Some(first) => first.content = format!("{summary}\n\n[Next message]\n{}", first.content),
            None => messages.insert(1, Message::user(summary)),
        }
    }
    messages
}

/// Where older tool output may be cut, if that is further than now.
fn next_trim(session: &Session) -> Option<usize> {
    let upto = session.messages.len().saturating_sub(KEEP_RECENT);
    (upto > session.trimmed_upto).then_some(upto)
}

/// Where a summary may end, if at least `keep` messages stay as they are:
/// never between a tool call and its result.
pub fn next_summary(session: &Session, keep: usize) -> Option<usize> {
    let latest = session.messages.len().saturating_sub(keep);
    let start = session.summarized_upto + 1;
    (start..=latest).rev().find(|index| session.messages[*index].role != Role::Tool)
}

/// The chat as plain text, for the model to summarize.
pub fn transcript(session: &Session, upto: usize, max_chars: usize) -> String {
    let lines = session.messages[session.summarized_upto..upto].iter().map(|m| {
        let calls: String = m.tool_calls.iter().map(|c| format!("\n  called {} {}", c.name, clip(&c.arguments, 300))).collect();
        format!("{:?}: {}{calls}", m.role, clip(&m.content, if m.role == Role::User { 2000 } else { 700 }))
    });
    let earlier = session.summary.iter().map(|s| format!("Earlier summary: {s}"));
    let text = earlier.chain(lines).collect::<Vec<_>>().join("\n\n");
    let extra = text.chars().count().saturating_sub(max_chars);
    text.chars().skip(extra).collect()
}

fn clip(text: &str, max: usize) -> String {
    let short: String = text.chars().take(max).collect();
    if short.len() < text.len() { short + "…" } else { short }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::ToolCall;
    use std::path::Path;

    fn long_session() -> Session {
        let mut session = Session::new(Path::new("."));
        session.begin_turn("fix it", Vec::new());
        for index in 0..8 {
            let call = ToolCall { id: index.to_string(), name: "read_file".into(), arguments: "{}".into() };
            session.messages.push(Message { tool_calls: vec![call], ..Message::assistant("") });
            session.messages.push(Message::tool_result(&index.to_string(), "x".repeat(3000), false));
        }
        session
    }

    #[test]
    fn trimming_shortens_old_output_only() {
        let mut session = long_session();
        let before = estimate_tokens(&view(&session, "sys"), &[]);
        session.trimmed_upto = next_trim(&session).unwrap();
        let messages = view(&session, "sys");
        assert!(estimate_tokens(&messages, &[]) < before / 2);
        assert_eq!(messages.last().unwrap().content.len(), 3000);
        assert_eq!(session.messages[2].content.len(), 3000, "the saved chat is untouched");
        assert_eq!(next_trim(&session), None);
    }

    #[test]
    fn summary_replaces_old_messages_and_starts_with_a_user_message() {
        let mut session = long_session();
        let upto = next_summary(&session, KEEP_RECENT).unwrap();
        assert_ne!(session.messages[upto].role, Role::Tool);
        session.summary = Some("did things".into());
        session.summarized_upto = upto;
        let messages = view(&session, "sys");
        assert_eq!(messages[1].role, Role::User);
        assert!(messages[1].content.contains("did things"));
        assert_eq!(messages.len(), 2 + session.messages.len() - upto);
    }

    #[test]
    fn what_the_server_counted_goes_before_the_estimate() {
        let mut session = long_session();
        let estimate = size(&session, "sys", &[]);
        session.counted_tokens = 20_000;
        session.counted_upto = session.messages.len() - 1;
        assert!(size(&session, "sys", &[]) > 20_900, "the newest result is added");
        trim(&mut session);
        assert!(size(&session, "sys", &[]) < 21_000 - estimate / 2, "trimming counts");
        session.counted_upto = 99;
        assert!(size(&session, "sys", &[]) <= estimate, "a count for messages that are gone is ignored");
    }

    #[test]
    fn transcript_respects_its_limit() {
        let session = long_session();
        assert_eq!(transcript(&session, 10, 500).chars().count(), 500);
    }
}

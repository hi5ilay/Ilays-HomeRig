//! What the window is sent.

use std::collections::BTreeMap;

use homerig_core::agent::{ApprovalRequest, Event};
use homerig_core::session::{Session, SessionInfo};
use homerig_core::tools::files::FileChange;
use homerig_core::tools::{summary, PlanItem};
use homerig_core::provider::data_url;
use homerig_core::types::Role;
use serde::Serialize;

use crate::render::markdown;

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum Item {
    User { text: String, images: Vec<String> },
    Reply { html: String, reasoning: String },
    Tool { id: String, name: String, summary: String, output: Option<String>, is_error: bool, path: Option<String>, diff: Option<String> },
}

#[derive(Debug, Clone, Serialize)]
pub struct FileDiff {
    pub path: String,
    pub diff: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionView {
    pub info: SessionInfo,
    pub items: Vec<Item>,
    pub plan: Vec<PlanItem>,
    pub changes: Vec<FileDiff>,
    pub used_tokens: u64,
    pub running: bool,
    pub can_resume: bool,
    pub approval: Option<ApprovalRequest>,
}

/// Something that happened in a chat, sent to the window as it happens.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum Update {
    Agent { event: Event },
    Reply { html: String, reasoning: String, done: bool },
    Approval { request: ApprovalRequest },
    Finished { error: Option<String> },
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Envelope {
    pub session_id: String,
    pub update: Update,
}

pub fn session_view(session: &Session, running: bool, approval: Option<ApprovalRequest>) -> SessionView {
    SessionView {
        info: session.info(),
        items: items(session),
        plan: session.plan.clone(),
        changes: merged_changes(session),
        used_tokens: session.usage.prompt_tokens + session.usage.completion_tokens,
        running,
        can_resume: !running && session.can_resume(),
        approval,
    }
}

fn items(session: &Session) -> Vec<Item> {
    let changes: BTreeMap<&str, &FileChange> = session.changes.iter().map(|c| (c.call_id.as_str(), &c.change)).collect();
    let results: BTreeMap<&str, _> = session.messages.iter().filter_map(|m| Some((m.tool_call_id.as_deref()?, m))).collect();
    let mut items = Vec::new();
    for message in &session.messages {
        match message.role {
            Role::User => items.push(Item::User { text: message.content.clone(), images: message.images.iter().filter_map(|p| data_url(p)).collect() }),
            Role::Assistant => {
                if !message.content.trim().is_empty() || !message.reasoning.trim().is_empty() {
                    items.push(Item::Reply { html: markdown(&message.content, true), reasoning: message.reasoning.clone() });
                }
                items.extend(message.tool_calls.iter().map(|call| {
                    let (result, change) = (results.get(call.id.as_str()), changes.get(call.id.as_str()));
                    Item::Tool {
                        id: call.id.clone(),
                        name: call.name.clone(),
                        summary: summary(call),
                        output: result.map(|r| r.content.clone()),
                        is_error: result.is_some_and(|r| r.is_error),
                        path: change.map(|c| c.path.clone()),
                        diff: change.map(|c| c.diff()),
                    }
                }));
            }
            Role::Tool | Role::System => {}
        }
    }
    items
}

/// One diff per file, from before the chat's first change to its last.
fn merged_changes(session: &Session) -> Vec<FileDiff> {
    let mut merged: BTreeMap<&str, FileChange> = BTreeMap::new();
    for recorded in &session.changes {
        let change = &recorded.change;
        merged.entry(&change.path).and_modify(|m| m.after = change.after.clone()).or_insert_with(|| change.clone());
    }
    let changed = merged.into_values().filter(|c| c.before != c.after);
    changed.map(|c| FileDiff { diff: c.diff(), path: c.path }).collect()
}

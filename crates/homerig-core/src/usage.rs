//! A record of every model request, for the statistics on the dashboard.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct UsageEntry {
    pub at_ms: u64,
    pub model: String,
    pub prompt_tokens: u64,
    pub cached_tokens: u64,
    pub output_tokens: u64,
    pub tokens_per_second: Option<f64>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelUsage {
    pub model: String,
    pub requests: u64,
    pub prompt_tokens: u64,
    pub cached_tokens: u64,
    pub output_tokens: u64,
    pub tokens_per_second: Option<f64>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageReport {
    pub entries: Vec<UsageEntry>,
    pub models: Vec<ModelUsage>,
}

fn file(home: &Path) -> PathBuf {
    home.join("usage.jsonl")
}

pub fn record(home: &Path, entry: &UsageEntry) -> Result<()> {
    let failed = |e| Error::io("The usage could not be recorded", e);
    let line = serde_json::to_string(entry).map_err(|e| Error::json("The usage could not be recorded", e))? + "\n";
    std::fs::create_dir_all(home).map_err(failed)?;
    let mut log = std::fs::OpenOptions::new().create(true).append(true).open(file(home)).map_err(failed)?;
    log.write_all(line.as_bytes()).map_err(failed)
}

/// Everything recorded since `since_ms`, oldest first. Damaged lines, such
/// as one cut off by a crash, are left out.
pub fn report(home: &Path, since_ms: u64) -> Result<UsageReport> {
    let text = match std::fs::read_to_string(file(home)) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(UsageReport::default()),
        Err(e) => return Err(Error::io("The usage could not be read", e)),
    };
    let entries: Vec<UsageEntry> = text.lines().filter_map(|l| serde_json::from_str(l).ok()).filter(|e: &UsageEntry| e.at_ms >= since_ms).collect();
    let mut groups: BTreeMap<&str, Vec<&UsageEntry>> = BTreeMap::new();
    for entry in &entries {
        groups.entry(&entry.model).or_default().push(entry);
    }
    let mut models: Vec<ModelUsage> = groups.into_iter().map(|(model, all)| {
        let speeds: Vec<f64> = all.iter().filter_map(|e| e.tokens_per_second).collect();
        ModelUsage {
            model: model.into(),
            requests: all.len() as u64,
            prompt_tokens: all.iter().map(|e| e.prompt_tokens).sum(),
            cached_tokens: all.iter().map(|e| e.cached_tokens).sum(),
            output_tokens: all.iter().map(|e| e.output_tokens).sum(),
            tokens_per_second: (!speeds.is_empty()).then(|| speeds.iter().sum::<f64>() / speeds.len() as f64),
        }
    }).collect();
    models.sort_by_key(|m| std::cmp::Reverse(m.requests));
    Ok(UsageReport { entries, models })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adds_up_by_model_and_skips_damaged_lines() {
        let home = tempfile::tempdir().unwrap();
        assert_eq!(report(home.path(), 0).unwrap(), UsageReport::default());
        for (at_ms, model, speed) in [(1, "a", Some(10.0)), (5, "a", Some(20.0)), (6, "a", None), (7, "b", None)] {
            record(home.path(), &UsageEntry { at_ms, model: model.into(), prompt_tokens: 100, cached_tokens: 40, output_tokens: 5, tokens_per_second: speed }).unwrap();
        }
        std::fs::OpenOptions::new().append(true).open(file(home.path())).unwrap().write_all(b"{\"atMs\":8,").unwrap();
        let report = report(home.path(), 5).unwrap();
        assert_eq!(report.entries.len(), 3);
        assert_eq!((report.models[0].model.as_str(), report.models[0].requests, report.models[0].tokens_per_second), ("a", 2, Some(20.0)));
    }
}

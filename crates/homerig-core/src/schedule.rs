//! Tasks that start by themselves while HomeRig is open.

use std::path::PathBuf;

use chrono::{DateTime, Local, NaiveTime, TimeZone};
use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Schedule {
    #[serde(default)]
    pub id: String,
    pub name: String,
    pub prompt: String,
    pub folder: PathBuf,
    pub repeat: Repeat,
    /// When it last started, or when it was made.
    #[serde(default)]
    pub last_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum Repeat {
    Every { minutes: u32 },
    /// Each day at a local time, such as `09:30`.
    Daily { at: String },
}

impl Schedule {
    pub fn check(&self) -> Result<()> {
        if self.name.trim().is_empty() || self.prompt.trim().is_empty() {
            return Err(Error::tool("A schedule needs a name and a task."));
        }
        match &self.repeat {
            Repeat::Every { minutes: 0 } => Err(Error::tool("The time between runs must be at least a minute.")),
            Repeat::Daily { at } if time(at).is_none() => Err(Error::tool("Write the time like 09:30.")),
            _ => Ok(()),
        }
    }

    /// A daily run that was missed because HomeRig was closed is caught up
    /// on once.
    pub fn is_due(&self, now: DateTime<Local>) -> bool {
        let now_ms = now.timestamp_millis() as u64;
        match &self.repeat {
            Repeat::Every { minutes } => now_ms.saturating_sub(self.last_ms) >= u64::from(*minutes) * 60_000,
            Repeat::Daily { at } => {
                let today = time(at).and_then(|at| Local.from_local_datetime(&now.date_naive().and_time(at)).earliest());
                today.is_some_and(|today| now >= today && self.last_ms < today.timestamp_millis() as u64)
            }
        }
    }
}

fn time(text: &str) -> Option<NaiveTime> {
    NaiveTime::parse_from_str(text.trim(), "%H:%M").ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(day: u32, hour: u32, minute: u32) -> DateTime<Local> {
        Local.with_ymd_and_hms(2026, 6, day, hour, minute, 0).unwrap()
    }

    fn schedule(repeat: Repeat, last: DateTime<Local>) -> Schedule {
        Schedule { id: "1".into(), name: "n".into(), prompt: "p".into(), folder: "f".into(), repeat, last_ms: last.timestamp_millis() as u64 }
    }

    #[test]
    fn daily_runs_once_a_day_and_not_before_its_first_time() {
        let daily = || Repeat::Daily { at: "09:30".into() };
        assert!(!schedule(daily(), at(1, 12, 0)).is_due(at(1, 13, 0)), "made after today's time");
        assert!(!schedule(daily(), at(1, 12, 0)).is_due(at(2, 9, 29)));
        assert!(schedule(daily(), at(1, 12, 0)).is_due(at(2, 9, 30)));
        assert!(schedule(daily(), at(1, 12, 0)).is_due(at(4, 20, 0)), "caught up on");
        assert!(!schedule(daily(), at(2, 9, 30)).is_due(at(2, 9, 31)));
    }

    #[test]
    fn repeats_after_some_minutes_and_refuses_nonsense() {
        assert!(!schedule(Repeat::Every { minutes: 30 }, at(1, 12, 0)).is_due(at(1, 12, 29)));
        assert!(schedule(Repeat::Every { minutes: 30 }, at(1, 12, 0)).is_due(at(1, 12, 30)));
        assert!(schedule(Repeat::Every { minutes: 0 }, at(1, 12, 0)).check().is_err());
        assert!(schedule(Repeat::Daily { at: "25:00".into() }, at(1, 12, 0)).check().is_err());
    }
}

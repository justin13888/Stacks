//! The library's side of a plan: what it holds for a row's title, and the
//! snapshot of it a plan was worked out from.

use std::collections::BTreeSet;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use super::Values;
use crate::entity::enums::EntryStatus;
use crate::library::RunDate;

/// A run the library holds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HeldRun {
    pub number: i32,
    pub started: Option<RunDate>,
    pub completed: Option<RunDate>,
}

/// Everything the library holds for a title that a plan depends on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Held {
    pub trashed: bool,
    pub status: EntryStatus,
    pub score: Option<i16>,
    pub favourite: bool,
    pub notes: Option<String>,
    /// In order; the last is the current one.
    pub runs: Vec<HeldRun>,
    /// The `(season, episode)`s with a live play in the current run.
    pub watched: BTreeSet<(i32, i32)>,
    /// Whether the current run has a live play.
    pub played: bool,
    /// Whether any run has one.
    pub ever_played: bool,
    pub tags: BTreeSet<String>,
}

/// What the library held for a row's title when its plan was worked out, as
/// `import_items.snapshot` stores it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Snapshot {
    pub taken_at: DateTime<Utc>,
    /// Whether it replaced one the library had moved on from, which stopped
    /// an adoption.
    #[serde(default)]
    pub refreshed: bool,
    /// `None` when the title was not in the library, nor in its trash.
    pub held: Option<Held>,
    /// Whether the title was on the user's blocklist.
    #[serde(default)]
    pub blocked: bool,
}

impl Held {
    pub(super) fn values(&self) -> Values {
        let first = self.runs.first();
        Values {
            status: Some(self.status),
            score: self.score,
            favourite: Some(self.favourite),
            notes: self.notes.clone(),
            started: first.and_then(|r| r.started),
            completed: first.and_then(|r| r.completed),
            runs: Some(self.run_count()),
            episodes: Some(self.episodes()),
            tags: self.tags.clone(),
        }
    }

    /// Runs are numbered from 1 and never removed.
    fn run_count(&self) -> i32 {
        self.runs.last().map_or(0, |r| r.number)
    }

    fn episodes(&self) -> i32 {
        if self.watched.is_empty() {
            i32::from(self.played)
        } else {
            i32::try_from(self.watched.len()).unwrap_or(i32::MAX)
        }
    }
}

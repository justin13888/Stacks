//! How much is in the tables a restore writes.

use super::common;

/// Every table a restore can write, for "nothing changed" checks.
const TABLES: &[&str] = &[
    "media",
    "media_refs",
    "seasons",
    "episodes",
    "library_entries",
    "watch_runs",
    "plays",
    "entry_events",
    "lists",
    "list_items",
    "tags",
    "entry_tags",
    "blocklist",
    "notification_preferences",
    "anime_choices",
    "resume_positions",
];

pub async fn counts(db: &sea_orm::DatabaseConnection) -> Vec<i64> {
    let mut out = Vec::new();
    for t in TABLES {
        out.push(common::count(db, t).await);
    }
    out
}

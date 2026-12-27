//! How an unfinished import is getting on: what it waits for, how fast it
//! goes, and about how long is left.

use chrono::{DateTime, Duration, Utc};
use kynos::prelude::*;
use serde::{Deserialize, Serialize};
use stacks_core::entity::enums::{ImportOutcome, ImportSource, ImportStatus};
use stacks_core::entity::{import, import_item};
use stacks_core::media::{MetadataProvider, Provider};

use crate::catalog::MetadataSource;

/// The pace is measured over this long, so it follows a limit that changes.
const PACE_OVER: Duration = Duration::minutes(10);

/// Less than this says nothing about the pace yet.
const PACE_AFTER: Duration = Duration::seconds(10);

/// How an unfinished import is getting on.
#[derive(Clone, Debug, PartialEq, Schema, Serialize, Deserialize)]
pub struct ImportProgress {
    /// The rate limit the import waits for now; `null` when it is not held
    /// back.
    pub waiting: Option<ImportWait>,
    /// Rows settled a minute lately; `null` until that can be told.
    pub rows_per_minute: Option<f64>,
    /// About how long the rows left take at that pace.
    pub seconds_left: Option<i64>,
}

/// A metadata provider's rate limit an import waits for.
#[derive(Clone, Debug, PartialEq, Schema, Serialize, Deserialize)]
pub struct ImportWait {
    pub provider: MetadataSource,
    /// When the import goes on.
    pub until: jiff::Timestamp,
}

/// The provider an import's rows are matched on.
fn provider(source: ImportSource) -> Provider {
    match source {
        ImportSource::MalXml | ImportSource::MalJson => Provider::AniList,
        ImportSource::TmdbJson | ImportSource::MdlPaste => Provider::Tmdb,
    }
}

impl ImportProgress {
    /// `None` for an import that is done.
    pub(super) fn of<'a>(
        import: &import::Model,
        items: impl Iterator<Item = &'a import_item::Model>,
        metadata: &dyn MetadataProvider,
        now: DateTime<Utc>,
    ) -> Option<Self> {
        if !matches!(import.status, ImportStatus::Pending | ImportStatus::Running) {
            return None;
        }
        let provider = provider(import.source);
        // One not started yet waits for the worker, not for the provider.
        let started = import.started_at.map(|t| t.to_utc());
        let waiting = started
            .and_then(|_| metadata.waiting_until(provider))
            .map(|until| ImportWait {
                provider: provider.into(),
                until: crate::temporal::timestamp(until),
            });

        let since = started.map_or(now, |t| t.max(now - PACE_OVER));
        let (mut left, mut settled) = (0_u32, 0_u32);
        for item in items {
            match item.outcome {
                ImportOutcome::Pending | ImportOutcome::PendingRetry => left += 1,
                _ if item.updated_at.to_utc() >= since => settled += 1,
                _ => {}
            }
        }
        let over = now - since;
        let rows_per_minute = (settled > 0 && over >= PACE_AFTER)
            .then(|| f64::from(settled) * 60_000.0 / over.num_milliseconds() as f64);
        Some(Self {
            waiting,
            rows_per_minute,
            seconds_left: rows_per_minute.map(|pace| (f64::from(left) * 60.0 / pace).ceil() as i64),
        })
    }
}

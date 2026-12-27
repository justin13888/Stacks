//! Import runs: an uploaded file becomes an `imports` row (keeping the
//! original file) and each parsed row an `import_items` row, which the
//! `import` job matches to a title. That is all an upload does. The result
//! is a plan ([`super::plan`]) its owner looks over, decides ([`decide`],
//! [`match_by_hand`](ImportPipeline::match_by_hand), [`acknowledge`]) and
//! then adopts ([`adopt`]) or discards ([`discard`]). Adopting it is the only
//! thing here that writes to the library.
//!
//! No row is ever dropped. A row the job has read is `matched`, `unmatched`
//! (with its candidates, to match by hand), `failed` (with the reason), or,
//! while the metadata provider is unavailable, `pending_retry`, which the job
//! comes back to. Its owner can set it aside, and adopting makes a matched
//! row `applied`. An import's `total` is always the sum of them all.

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use sea_orm::ActiveValue::{NotSet, Set};
use sea_orm::{ActiveModelTrait, DatabaseConnection, EntityTrait, TransactionTrait};
use uuid::Uuid;

mod adoption;
mod decisions;
mod lists;
mod outcome;
mod stored;

pub use adoption::{AdoptError, Readiness, adopt, plan_of};
pub use decisions::{DecideError, Decision, acknowledge, decide, discard};
pub use lists::{EpisodeNote, ListChoices, episode_note, list_choices, list_of};
pub use outcome::give_up;
use outcome::{Outcome, lock_if, move_on, tally, write_outcome};
use stored::Findings;
pub use stored::{
    find_for_user, find_item, findings, items, items_with_matches, list_for_user, row_of,
};

use crate::entity::enums::{ChannelType, ImportOutcome, ImportSource, ImportStatus, JobType};
use crate::entity::{import, import_item};
use crate::import_export::error::ImportExportError;
use crate::import_export::import::matching::{Matcher, Resolution};
use crate::import_export::import::report::Parsed;
use crate::import_export::import::{mal, mdl, tmdb};
use crate::import_export::models::ImportReport;
use crate::jobs::repo as jobs_repo;
use crate::media::MetadataProvider;
use crate::notifications::{NotificationEvent, outbox};

/// How many runs in a row an `import` job may settle nothing in because the
/// metadata provider is down before it gives up. Each backs off (30 s
/// doubling, capped at an hour), so this keeps trying for about a day.
pub const IMPORT_JOB_ATTEMPTS: i32 = 30;

/// How long one run goes on before it lets other jobs have a turn. The job
/// runner takes one job at a time, and a long list takes hours at a
/// provider's rate.
pub const TURN: Duration = Duration::from_secs(300);

pub struct ImportPipeline {
    db: DatabaseConnection,
    metadata: Arc<dyn MetadataProvider>,
    turn: Duration,
    notify: Vec<ChannelType>,
}

/// Parse an uploaded file into its rows, accounting for every part of it.
pub fn parse(source: ImportSource, bytes: &[u8]) -> Result<Parsed, ImportExportError> {
    match source {
        ImportSource::MalXml => mal::parse_mal_xml(bytes),
        ImportSource::MalJson => mal::parse_mal_json(bytes),
        ImportSource::TmdbJson => tmdb::parse_tmdb_json(bytes),
        ImportSource::MdlPaste => mdl::parse_mdl_paste(bytes),
    }
}

/// Record an upload and queue it for processing, in one transaction.
///
/// The original file is kept (bounded by `max_bytes`, the configured cap) so
/// the import can be inspected or re-run later, and so are the parts of it
/// Stacks does not keep ([`findings`]), for the uploader to see. A file its
/// source's parser rejects is refused here, with the parser's
/// [`ImportExportError::ParseError`], rather than queued to fail later: the
/// uploader is still there to be told.
pub async fn submit(
    db: &DatabaseConnection,
    user_id: Uuid,
    source: ImportSource,
    filename: Option<String>,
    bytes: Vec<u8>,
    max_bytes: u64,
) -> Result<import::Model, ImportExportError> {
    if bytes.len() as u64 > max_bytes {
        return Err(ImportExportError::TooLarge {
            size: bytes.len() as u64,
            max: max_bytes,
        });
    }
    let findings = Findings::of(&parse(source, &bytes)?)?;
    let txn = db.begin().await?;
    let row = import::ActiveModel {
        id: Set(Uuid::now_v7()),
        user_id: Set(user_id),
        source: Set(source),
        status: Set(ImportStatus::Pending),
        original_filename: Set(filename),
        original_size: Set(bytes.len() as i64),
        original_file: Set(Some(bytes)),
        total_count: Set(0),
        matched_count: Set(0),
        applied_count: Set(0),
        set_aside_count: Set(0),
        unmatched_count: Set(0),
        failed_count: Set(0),
        findings: Set(Some(findings.stored)),
        no_place_count: Set(Some(findings.no_place)),
        unexpected_count: Set(Some(findings.unexpected)),
        acknowledged: Set(Vec::new()),
        list_choices: Set(serde_json::json!({})),
        error: Set(None),
        started_at: Set(None),
        completed_at: Set(None),
        created_at: NotSet,
        updated_at: NotSet,
    }
    .insert(&txn)
    .await?;
    jobs_repo::enqueue_job(
        &txn,
        jobs_repo::build_job(
            JobType::Import,
            Some(serde_json::json!({ "import_id": row.id })),
            IMPORT_JOB_ATTEMPTS,
        ),
    )
    .await
    .map_err(|e| ImportExportError::Internal(e.to_string()))?;
    txn.commit().await?;
    Ok(row)
}

impl ImportPipeline {
    pub fn new(db: DatabaseConnection, metadata: Arc<dyn MetadataProvider>) -> Self {
        Self {
            db,
            metadata,
            turn: TURN,
            notify: Vec::new(),
        }
    }

    /// Queue the notification of an import that is ready on these channels.
    pub fn notifying(mut self, channels: Vec<ChannelType>) -> Self {
        self.notify = channels;
        self
    }

    /// Stop a run after `turn` instead of [`TURN`].
    pub fn with_turn(mut self, turn: Duration) -> Self {
        self.turn = turn;
        self
    }

    /// Process a submitted import: read the file into rows (once), then
    /// match every row not read yet, or waiting for a retry. Once none is
    /// left, the plans are worked out against the library as it is then, and
    /// the import is `planned`. The library is not written to. Safe to re-run
    /// after a crash; an import that is planned, adopted or discarded is left
    /// as it is.
    ///
    /// When the metadata provider cannot answer a row (it is down, or its
    /// rate limit is too long to wait out), that row and every row after it
    /// wait as `pending_retry` without another call, the import goes back to
    /// `pending`, and the report says why, how many are waiting and how many
    /// this run settled: the job reschedules itself. A run also stops after
    /// [`TURN`], so other jobs get one.
    ///
    /// The import's counts follow every row, so its progress can be watched.
    ///
    /// A stored file that no longer parses fails the import for good: the
    /// report's status is then [`ImportStatus::Failed`].
    pub async fn run(&self, import_id: Uuid) -> Result<RunReport, ImportExportError> {
        let imp = import::Entity::find_by_id(import_id)
            .one(&self.db)
            .await?
            .ok_or_else(|| ImportExportError::Internal(format!("import {import_id} not found")))?;
        if !move_on(&self.db, imp.id, ImportStatus::Running, None).await? {
            return Ok(RunReport {
                counts: tally(&self.db, imp.id).await?,
                settled: 0,
                status: imp.status,
                paused: None,
            });
        }

        // The rows are recorded once, together: an import that comes back
        // goes on with the ones it has.
        if !stored::has_items(&self.db, imp.id).await? {
            let bytes = imp.original_file.clone().unwrap_or_default();
            match parse(imp.source, &bytes) {
                Ok(parsed) => stored::record(&self.db, imp.id, &parsed).await?,
                Err(e) => {
                    // A file that does not parse will never parse: fail the
                    // import for good rather than retrying.
                    let why = Some(e.to_string());
                    move_on(&self.db, imp.id, ImportStatus::Failed, why).await?;
                    return Ok(RunReport {
                        counts: tally(&self.db, imp.id).await?,
                        settled: 0,
                        status: ImportStatus::Failed,
                        paused: None,
                    });
                }
            }
        }
        tally(&self.db, imp.id).await?;

        let began = tokio::time::Instant::now();
        let matcher = Matcher::new(self.db.clone(), self.metadata.clone(), imp.user_id);
        let mut settled = 0;
        // Why the provider could not answer, once it has said so: the rest
        // of the rows wait for the next run rather than ask it again.
        let mut halted: Option<String> = None;
        let mut paused = None;
        let mut counted = settled;
        for item in items(&self.db, imp.id).await? {
            if !WAITING.contains(&item.outcome) {
                continue;
            }
            if settled > counted {
                counted = settled;
                tally(&self.db, imp.id).await?;
            }
            if halted.is_none() && settled > 0 && began.elapsed() >= self.turn {
                paused = Some(Pause::TurnOver);
                break;
            }
            if !outcome::is_running(&self.db, imp.id).await? {
                break;
            }
            // A row matched by hand meanwhile keeps the outcome it has now,
            // here and below: `settle` only writes a row still waiting.
            if let Some(why) = &halted {
                // A row already waiting keeps its reason; only a row not yet
                // read is written.
                if item.outcome == ImportOutcome::PendingRetry {
                    continue;
                }
                let _ = self
                    .settle(&item, WAITING, Outcome::retry(why.clone()))
                    .await?;
                continue;
            }
            // A row with something Stacks could only guess at is not matched:
            // it would not be adopted for any title.
            let entry = row_of(&item).and_then(|e| e.refusal().map_or(Ok(e), Err));
            let entry = match entry {
                Ok(e) => e,
                Err(e) => {
                    if self
                        .settle(&item, WAITING, Outcome::failed(e))
                        .await?
                        .is_ok()
                    {
                        settled += 1;
                    }
                    continue;
                }
            };
            let outcome = match matcher.resolve(&entry).await {
                Resolution::Matched {
                    media,
                    confidence,
                    by,
                    candidates,
                } => {
                    let candidates = (!candidates.is_empty())
                        .then(|| serde_json::to_value(&candidates))
                        .transpose()
                        .map_err(|e| ImportExportError::Serialization(e.to_string()))?;
                    Outcome {
                        candidates,
                        ..Outcome::matched(&entry, &media, confidence, by)
                    }
                }
                Resolution::Unmatched(candidates) => Outcome {
                    candidates: Some(
                        serde_json::to_value(candidates)
                            .map_err(|e| ImportExportError::Serialization(e.to_string()))?,
                    ),
                    ..Outcome::new(ImportOutcome::Unmatched)
                },
                Resolution::Retry { why, limited } => {
                    paused = Some(limited.map_or(Pause::Outage, Pause::RateLimit));
                    halted = Some(why.clone());
                    let _ = self.settle(&item, WAITING, Outcome::retry(why)).await?;
                    continue;
                }
                Resolution::Failed(why) => Outcome::failed(why),
            };
            if self.settle(&item, WAITING, outcome).await?.is_ok() {
                settled += 1;
            }
        }

        let (counts, status) = self.finish(&imp, paused).await?;
        Ok(RunReport {
            counts,
            settled,
            status,
            paused,
        })
    }

    /// Record a row's outcome, if the one it has is still one of `expected`;
    /// otherwise `Err` with the outcome it has now.
    async fn settle(
        &self,
        item: &import_item::Model,
        expected: &[ImportOutcome],
        o: Outcome,
    ) -> Result<Result<import_item::Model, ImportOutcome>, ImportExportError> {
        let txn = self.db.begin().await?;
        let locked = match lock_if(&txn, item.id, expected).await? {
            Ok(locked) => locked,
            Err(now) => {
                txn.rollback().await?;
                return Ok(Err(now));
            }
        };
        let row = write_outcome(&txn, &locked, o).await?;
        txn.commit().await?;
        Ok(Ok(row))
    }

    /// Count the outcomes, and mark the import planned, its plans worked out
    /// from the library as it is now, or, with rows still waiting for the
    /// metadata provider, pending again. Being planned queues its
    /// notification in the same transaction. An import discarded meanwhile
    /// stays so.
    async fn finish(
        &self,
        imp: &import::Model,
        paused: Option<Pause>,
    ) -> Result<(ImportReport, ImportStatus), ImportExportError> {
        let txn = self.db.begin().await?;
        let now = stored::lock(&txn, imp.id).await?;
        let report = tally(&txn, imp.id).await?;
        if now.status != ImportStatus::Running {
            txn.commit().await?;
            return Ok((report, now.status));
        }
        if report.pending_retry > 0 {
            let why = format!(
                "{} rows are waiting: {}",
                report.pending_retry,
                paused.unwrap_or(Pause::Outage)
            );
            move_on(&txn, imp.id, ImportStatus::Pending, Some(why)).await?;
            txn.commit().await?;
            return Ok((report, ImportStatus::Pending));
        }
        adoption::take_snapshots(&txn, &now).await?;
        move_on(&txn, imp.id, ImportStatus::Planned, None).await?;
        let event = NotificationEvent::ImportCompleted {
            import_id: imp.id,
            total: report.total,
            matched: report.matched,
            undecided: report.failed + report.unmatched,
        };
        outbox::enqueue(&txn, &self.notify, &[imp.user_id], &event).await?;
        txn.commit().await?;
        Ok((report, ImportStatus::Planned))
    }
}

/// What one [`ImportPipeline::run`] came to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunReport {
    /// The import's counts after the run.
    pub counts: ImportReport,
    /// Rows this run read (matched, unmatched or failed). A deferred run that
    /// settled some has made progress.
    pub settled: u32,
    /// Where the run left the import: planned, pending (rows wait for the
    /// metadata provider), failed (the stored file no longer parses), or
    /// discarded meanwhile.
    pub status: ImportStatus,
    /// Why the run stopped with rows still waiting.
    pub paused: Option<Pause>,
}

/// Why a run stopped before the import was done.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pause {
    /// Its turn was over; the import goes on after the other queued jobs.
    TurnOver,
    /// The provider's rate limit lasts this long.
    RateLimit(Duration),
    /// The provider is down.
    Outage,
}

impl Pause {
    /// When to go on, for a pause that is not a failure.
    pub fn resume_in(self) -> Option<Duration> {
        match self {
            Pause::TurnOver => Some(Duration::ZERO),
            Pause::RateLimit(wait) => Some(wait),
            Pause::Outage => None,
        }
    }
}

impl fmt::Display for Pause {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Pause::TurnOver => "the import goes on after the other queued jobs",
            Pause::RateLimit(_) => "the metadata provider's rate limit has to pass first",
            Pause::Outage => "the metadata provider is unavailable, and the import retries them",
        })
    }
}

/// Rows the import job works on.
const WAITING: &[ImportOutcome] = &[ImportOutcome::Pending, ImportOutcome::PendingRetry];

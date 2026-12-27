//! Storing what became of an import: each row's outcome, their counts, and
//! the import's own status.

use sea_orm::ActiveValue::{Set, Unchanged};
use sea_orm::sea_query::Expr;
use sea_orm::{
    ActiveModelTrait, ColumnTrait, ConnectionTrait, DatabaseConnection, DatabaseTransaction,
    EntityTrait, QueryFilter, QuerySelect,
};
use uuid::Uuid;

use crate::entity::enums::{ImportOutcome, ImportStatus, MatchMethod};
use crate::entity::{import, import_item, media};
use crate::import_export::error::ImportExportError;
use crate::import_export::import::matching::{Known, is_later_season};
use crate::import_export::models::{ImportEntry, ImportReport};

/// Count the rows' outcomes onto the import.
pub(super) async fn tally<C: ConnectionTrait>(
    db: &C,
    import_id: Uuid,
) -> Result<ImportReport, ImportExportError> {
    let rows: Vec<(ImportOutcome, i64)> = import_item::Entity::find()
        .select_only()
        .column(import_item::Column::Outcome)
        .column_as(import_item::Column::Id.count(), "rows")
        .filter(import_item::Column::ImportId.eq(import_id))
        .group_by(import_item::Column::Outcome)
        .into_tuple()
        .all(db)
        .await?;
    let count = |o: ImportOutcome| {
        rows.iter()
            .filter(|(outcome, _)| *outcome == o)
            .map(|(_, n)| u32::try_from(*n).unwrap_or(u32::MAX))
            .sum::<u32>()
    };
    let mut report = ImportReport {
        total: 0,
        matched: count(ImportOutcome::Matched),
        applied: count(ImportOutcome::Applied),
        set_aside: count(ImportOutcome::SetAside),
        unmatched: count(ImportOutcome::Unmatched),
        failed: count(ImportOutcome::Failed),
        pending_retry: count(ImportOutcome::PendingRetry) + count(ImportOutcome::Pending),
    };
    report.total = report.matched
        + report.applied
        + report.set_aside
        + report.unmatched
        + report.failed
        + report.pending_retry;
    import::ActiveModel {
        id: Unchanged(import_id),
        total_count: Set(report.total as i32),
        matched_count: Set(report.matched as i32),
        applied_count: Set(report.applied as i32),
        set_aside_count: Set(report.set_aside as i32),
        unmatched_count: Set(report.unmatched as i32),
        failed_count: Set(report.failed as i32),
        ..Default::default()
    }
    .update(db)
    .await?;
    Ok(report)
}

/// Lock an import row for the rest of `txn`, if its outcome is one of
/// `expected`; otherwise `Err` with the outcome it has now.
pub(super) async fn lock_if(
    txn: &DatabaseTransaction,
    item_id: Uuid,
    expected: &[ImportOutcome],
) -> Result<Result<import_item::Model, ImportOutcome>, ImportExportError> {
    let locked = import_item::Entity::find_by_id(item_id)
        .lock_exclusive()
        .one(txn)
        .await?
        .ok_or_else(|| ImportExportError::Internal(format!("import row {item_id} vanished")))?;
    Ok(if expected.contains(&locked.outcome) {
        Ok(locked)
    } else {
        Err(locked.outcome)
    })
}

/// Store a row's outcome.
pub(super) async fn write_outcome(
    txn: &DatabaseTransaction,
    item: &import_item::Model,
    o: Outcome,
) -> Result<import_item::Model, ImportExportError> {
    Ok(import_item::ActiveModel {
        id: Unchanged(item.id),
        outcome: Set(o.outcome),
        matched_media_id: Set(o.media_id),
        confidence: Set(o.confidence),
        matched_by: Set(o.by),
        error: Set(o.error),
        candidates: Set(o.candidates),
        later_season: Set(o.later_season),
        ..Default::default()
    }
    .update(txn)
    .await?)
}

/// What one row came to, as it is stored.
#[derive(Debug)]
pub(super) struct Outcome {
    pub outcome: ImportOutcome,
    pub media_id: Option<Uuid>,
    pub confidence: Option<f32>,
    pub by: Option<MatchMethod>,
    pub candidates: Option<serde_json::Value>,
    pub error: Option<String>,
    /// See [`import_item::Model::later_season`].
    pub later_season: bool,
}

impl Outcome {
    pub fn new(outcome: ImportOutcome) -> Self {
        Self {
            outcome,
            media_id: None,
            confidence: None,
            by: None,
            candidates: None,
            error: None,
            later_season: false,
        }
    }

    pub fn failed(why: String) -> Self {
        Self {
            error: Some(why),
            ..Self::new(ImportOutcome::Failed)
        }
    }

    pub fn retry(why: String) -> Self {
        Self {
            error: Some(why),
            ..Self::new(ImportOutcome::PendingRetry)
        }
    }

    pub fn matched(
        entry: &ImportEntry,
        media: &media::Model,
        confidence: f32,
        by: MatchMethod,
    ) -> Self {
        Self {
            media_id: Some(media.id),
            later_season: is_later_season(entry, &Known::catalog(media)),
            confidence: Some(confidence),
            by: Some(by),
            ..Self::new(ImportOutcome::Matched)
        }
    }
}

/// Whether the import is still being matched, rather than discarded
/// meanwhile.
pub(super) async fn is_running(
    db: &DatabaseConnection,
    import_id: Uuid,
) -> Result<bool, ImportExportError> {
    let status: Option<ImportStatus> = import::Entity::find_by_id(import_id)
        .select_only()
        .column(import::Column::Status)
        .into_tuple()
        .one(db)
        .await?;
    Ok(status == Some(ImportStatus::Running))
}

/// Move an import on to `status`, if it is in one that leads there; whether
/// it was. One that is planned, adopted or discarded is never matched again.
pub(super) async fn move_on<C: ConnectionTrait>(
    db: &C,
    import_id: Uuid,
    status: ImportStatus,
    error: Option<String>,
) -> Result<bool, ImportExportError> {
    use ImportStatus::{Adopted, Discarded, Failed, Pending, Planned, Running};
    let from: &[ImportStatus] = match status {
        // A failed one runs again when its job is retried.
        Running => &[Pending, Running, Failed],
        Pending | Planned => &[Running],
        Failed => &[Pending, Running],
        Adopted => &[Planned],
        Discarded => &[Pending, Running, Planned, Failed],
    };
    let mut update = import::Entity::update_many()
        .set(import::ActiveModel {
            status: Set(status),
            error: Set(error),
            ..Default::default()
        })
        .filter(import::Column::Id.eq(import_id))
        .filter(import::Column::Status.is_in(from.iter().copied()));
    update = match status {
        // Kept from the first run: an import that comes back is still the one
        // that began then. One that had failed is no longer settled, and this
        // is the only way back from there.
        Running => update
            .col_expr(
                import::Column::StartedAt,
                Expr::cust("coalesce(started_at, now())"),
            )
            .col_expr(import::Column::CompletedAt, Expr::cust("NULL")),
        Adopted | Discarded | Failed => {
            update.col_expr(import::Column::CompletedAt, Expr::current_timestamp())
        }
        Pending | Planned => update,
    };
    Ok(update.exec(db).await?.rows_affected > 0)
}

/// Mark an import failed because its job gave up on it (its attempts are
/// spent), unless it is done with. Its waiting rows keep their outcome, so
/// retrying the job resumes it.
pub async fn give_up(
    db: &DatabaseConnection,
    import_id: Uuid,
    why: &str,
) -> Result<(), ImportExportError> {
    let why = format!("the import job gave up ({why}); retry the job to resume the waiting rows");
    move_on(db, import_id, ImportStatus::Failed, Some(why)).await?;
    Ok(())
}
